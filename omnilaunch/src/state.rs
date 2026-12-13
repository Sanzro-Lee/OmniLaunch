//! 应用全局状态。
//!
//! 每个字段用最小粒度锁:
//! - 索引自带 `RwLock`(核心库里),搜索读锁、写入写锁。
//! - 配置用 `RwLock<Config>`,只在保存时写。
//! - `panel_mode` 用 `AtomicBool`,每次弹出/隐藏都读写,必须无锁。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use omnilaunch_core::index::{FileIndex, IndexStats};
use omnilaunch_core::search::{SearchConfig, SearchEngine};

use omnilaunch_core::index::cache as index_cache;

use crate::config::Config;

/// 当前 Unix 毫秒。仅用于判断"窗口是不是刚显示"。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
use crate::platform;

pub struct AppState {
    pub clipboard_history: RwLock<std::collections::VecDeque<String>>,
    pub config: Arc<RwLock<Config>>,
    pub index: Arc<FileIndex>,
    pub apps: Arc<FileIndex>,
    pub engine: SearchEngine,
    /// Serializes initial builds, watcher reconciliations, and timer refreshes.
    index_refresh_lock: Arc<Mutex<()>>,
    /// Shared throttle for native watcher callbacks, including callbacks left
    /// alive while configured roots are rebuilt.
    last_index_reconcile: Arc<Mutex<std::time::Instant>>,
    /// true = 当前是「弹出式启动器」;false = 用户主动打开了设置页
    panel_mode: AtomicBool,
    /// 最近一次 `show_launcher` 的时刻(Unix 毫秒)。
    ///
    /// 用来抑制"窗口刚显示就失焦"的假事件。
    /// 首次呼出时窗口从未显示过,Windows 会在 `ShowWindow` 之后
    /// 投递一个 `Focused(false)`;若此时 `panel_mode` 已为 true,
    /// 就会立刻把窗口藏起来 —— 用户看到的就是"闪现一下就消失"。
    shown_at_ms: std::sync::atomic::AtomicI64,
    /// 最近一次隐藏的时刻(Unix 毫秒)。用于隐藏后冷却。
    hidden_at_ms: std::sync::atomic::AtomicI64,
    caps_paused: AtomicBool,
    /// 被禁用的插件 ID。用"禁用列表"而不是"启用列表",
    /// 这样新装的插件默认可用,不用先手动启用。
    disabled_plugins: parking_lot::Mutex<std::collections::HashSet<String>>,
    /// 索引后端名称,给 UI 显示「数据来自 Spotlight / Everything / 遍历」
    backend: RwLock<String>,
    /// CapsLock 层的运行时句柄。
    ///
    /// 必须在这里保活:句柄的 `Drop` 会摘掉键盘钩子/释放 CGEventTap。
    /// 如果只作为 `setup` 里的局部变量,闭包一返回钩子就被摘掉,
    /// 表现为「日志说已安装,但功能完全没反应」。
    caps_runtime: Mutex<Option<Box<dyn std::any::Any + Send>>>,
}

impl AppState {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        let index_cfg = config.to_index_config();
        let index = Arc::new(FileIndex::new(index_cfg));
        // The Start Menu itself lives under AppData or ProgramData, both
        // excluded by the default file index. App discovery has its own roots.
        let apps = Arc::new(FileIndex::new(omnilaunch_core::index::IndexConfig {
            exclude_dirs: Vec::new(),
            ..Default::default()
        }));
        apps.rebuild(platform::scan_applications());
        let engine = SearchEngine::new(SearchConfig {
            pinyin_initials: config.general.pinyin_search,
            ..Default::default()
        });
        Ok(Self {
            clipboard_history: RwLock::new(std::collections::VecDeque::new()),
            config: Arc::new(RwLock::new(config)),
            index,
            apps,
            engine,
            index_refresh_lock: Arc::new(Mutex::new(())),
            last_index_reconcile: Arc::new(Mutex::new(
                std::time::Instant::now() - std::time::Duration::from_secs(10),
            )),
            // 初始为 false:窗口启动时不可见,谈不上作为启动器弹出。
            // show_launcher 拿到焦点后才置 true。
            panel_mode: AtomicBool::new(false),
            shown_at_ms: std::sync::atomic::AtomicI64::new(0),
            hidden_at_ms: std::sync::atomic::AtomicI64::new(0),
            caps_paused: AtomicBool::new(false),
            disabled_plugins: parking_lot::Mutex::new(std::collections::HashSet::new()),
            backend: RwLock::new(String::from("unknown")),
            caps_runtime: Mutex::new(None),
        })
    }

    /// 接管 CapsLock 运行时句柄的生命周期。
    ///
    /// 存进来之后句柄随 AppState 存活到进程退出(或显式 replace)。
    /// 返回值无意义,只为在调用点显式表达「这里交出了所有权」。
    pub fn keep_caps_alive(&self, handle: Box<dyn std::any::Any + Send>) {
        // 替换旧的会让旧的 Drop → 摘钩子,所以先取出再替换
        let old = self.caps_runtime.lock().replace(handle);
        drop(old);
    }

    /// CapsLock 层是否已经装上了。
    pub fn caps_installed(&self) -> bool {
        self.caps_runtime.lock().is_some()
    }

    /// 用当前配置重建索引。阻塞,应在后台线程调用。
    /// 建索引。`progress` 会在关键阶段被调用,用于把进度推给 UI。
    ///
    /// 为什么需要:全盘遍历在 HDD 或大分区上要 10~60 秒。
    /// 这期间如果界面只有一句不动的「正在建立索引…」,用户会以为软件卡死。
    pub fn build_index_with_progress(
        &self,
        progress: &dyn Fn(&str),
    ) -> anyhow::Result<()> {
        let _refresh_guard = self.index_refresh_lock.lock();
        self.build_index_locked(progress)
    }

    fn build_index_locked(&self, progress: &dyn Fn(&str)) -> anyhow::Result<()> {
        let cfg = self.config.read().to_index_config();
        let backend = platform::best_backend();
        *self.backend.write() = backend.name().to_string();
        log::info!("使用索引后端: {} (可用: {})", backend.name(), backend.is_available());

        // Begin watching before cache restore or a full scan. Events that arrive
        // while the index lock is held are reconciled immediately afterward.
        let sink_index = self.index.clone();
        let reconcile_backend = platform::best_backend();
        let reconcile_config = self.config.clone();
        let reconcile_lock = self.index_refresh_lock.clone();
        let last_reconcile = self.last_index_reconcile.clone();
        if let Err(e) = backend.watch(
            &cfg,
            Box::new(move |delta| {
                let _refresh_guard = reconcile_lock.lock();
                match delta {
                    omnilaunch_core::index::IndexDelta::Reconcile => {
                        {
                            let mut last = last_reconcile.lock();
                            if last.elapsed() < std::time::Duration::from_secs(5) { return; }
                            *last = std::time::Instant::now();
                        }
                        std::thread::sleep(std::time::Duration::from_millis(750));
                        let reconcile_cfg = reconcile_config.read().to_index_config();
                        match reconcile_backend.full_scan(&reconcile_cfg) {
                            Ok(raw) if !raw.is_empty() => {
                                sink_index.rebuild(raw.clone());
                                let fp = index_cache::fingerprint(
                                    &reconcile_cfg.roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                                    &reconcile_cfg.exclude_dirs,
                                    reconcile_cfg.include_hidden,
                                );
                                if let Err(e) = index_cache::save(&index_cache::cache_path(), &raw, fp) {
                                    log::warn!("USN 触发的索引缓存更新失败: {e}");
                                }
                            }
                            Ok(_) => log::warn!("USN 触发扫描返回空结果，保留当前索引"),
                            Err(e) => log::warn!("USN 触发索引扫描失败: {e}"),
                        }
                    }
                    delta => { sink_index.apply_delta(delta); }
                }
            }),
        ) {
            log::warn!("增量监听启动失败(搜索仍可用): {e}");
        }

        let fp = index_cache::fingerprint(
            &cfg.roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            &cfg.exclude_dirs,
            cfg.include_hidden,
        );
        let cache_file = index_cache::cache_path();

        // ---- 阶段 1:尝试读缓存 ----
        //
        // 这是启动速度的决定性一步。没有缓存时每次开机都要全盘扫 10~30 秒;
        // 有缓存时约 200ms 就能开始搜索。缓存失效条件(配置变更/文件损坏/
        // 版本不符)全部在 cache::load 内部消化,失败就静默落到全量扫描。
        progress("正在加载索引缓存…");
        let t_cache = std::time::Instant::now();
        let mut used_cache = false;

        if let Some((raw, meta)) = index_cache::load(&cache_file, fp) {
            let n = raw.len();
            self.index.rebuild(raw);
            used_cache = true;
            log::info!(
                "从缓存恢复 {n} 条索引,耗时 {}ms(缓存建于 {} )",
                t_cache.elapsed().as_millis(),
                meta.created_at
            );
            progress(&format!("已恢复 {} 条索引", n));
        }

        // ---- 阶段 2:缓存未命中则全量扫描 ----
        if !used_cache {
            progress("正在扫描磁盘…");
            let t0 = std::time::Instant::now();
            let raw = backend.full_scan(&cfg)?;
            log::info!(
                "后端返回 {} 条原始条目,耗时 {}ms",
                raw.len(),
                t0.elapsed().as_millis()
            );

            // 空结果绝不能当成功处理。
            //
            // 曾经的 bug:`mdfind "kMDItemFSName == '*'"` 在某些 macOS
            // 版本上恒返回空,后端"成功"返回 0 条 → 索引为空 → 落一份
            // count=0 的缓存 → 下次启动又从缓存恢复 0 条 → UI 永远停在
            // 「正在建立索引…」。用户看到的是"卡住",完全不知道是后端坏了。
            //
            // 现在:0 条就直接报错,让 UI 显示「索引失败」并保留可用的
            // 兜底路径(换后端 / 提示用户),而不是静默产出空索引。
            if raw.is_empty() {
                let msg = format!(
                    "索引后端 {} 返回 0 条结果。可能是 Spotlight 索引未就绪或权限不足。",
                    backend.name()
                );
                log::error!("{msg}");
                progress("索引失败:后端返回 0 条");
                return Err(omnilaunch_core::Error::BackendUnavailable(msg).into());
            }

            progress(&format!("正在建立索引({} 条)…", raw.len()));
            let t1 = std::time::Instant::now();
            self.index.rebuild(raw.clone());
            log::info!("索引构建完成,耗时 {}ms", t1.elapsed().as_millis());

            // 落盘。失败不影响本次使用,只是下次还要重扫。
            progress("正在保存索引缓存…");
            match index_cache::save(&cache_file, &raw, fp) {
                Ok(bytes) => log::info!(
                    "索引缓存已保存:{} ({:.1} MB)",
                    cache_file.display(),
                    bytes as f64 / 1048576.0
                ),
                Err(e) => log::warn!("保存索引缓存失败(不影响使用): {e}"),
            }
        }

        progress("完成");

        Ok(())
    }

    /// 强制全量重建,并刷新磁盘缓存。设置页「重建索引」走这里。
    pub fn force_rebuild_with_progress(
        &self,
        progress: &dyn Fn(&str),
    ) -> anyhow::Result<()> {
        let _refresh_guard = self.index_refresh_lock.lock();
        // 先删缓存,保证 build 一定走全量扫描分支
        let _ = index_cache::invalidate(&index_cache::cache_path());
        self.build_index_locked(progress)
    }

    pub fn build_index(&self) -> anyhow::Result<()> {
        self.build_index_with_progress(&|_| {})
    }

    pub fn rebuild_index(&self) -> anyhow::Result<()> {
        self.build_index()
    }

    /// Re-scan configured roots and replace the in-memory index and cache.
    pub fn refresh_index(&self) -> anyhow::Result<()> {
        let _refresh_guard = self.index_refresh_lock.lock();
        let cfg = self.config.read().to_index_config();
        let backend = platform::best_backend();
        let raw = backend.full_scan(&cfg)?;
        if raw.is_empty() {
            anyhow::bail!("索引刷新返回空结果，保留现有索引");
        }
        self.index.rebuild(raw.clone());
        let fp = index_cache::fingerprint(
            &cfg.roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            &cfg.exclude_dirs,
            cfg.include_hidden,
        );
        index_cache::save(&index_cache::cache_path(), &raw, fp)?;
        self.apps.rebuild(platform::scan_applications());
        Ok(())
    }

    /// 索引统计。
    ///
    /// 直接委托 FileIndex。注意 `FileIndex::stats()` 会扫一遍 flags 得到
    /// files/dirs 的准确值(约 1ms/100 万条),适合设置页这种低频调用,
    /// 不适合在搜索热路径上调用。
    pub fn stats(&self) -> IndexStats {
        self.index.stats()
    }

    pub fn backend_name(&self) -> String {
        self.backend.read().clone()
    }

    pub fn panel_mode(&self) -> bool {
        self.panel_mode.load(Ordering::Relaxed)
    }

    pub fn set_panel_mode(&self, on: bool) {
        self.panel_mode.store(on, Ordering::Relaxed);
    }

    /// 记录窗口刚被显示。`show_launcher` 里调用。
    pub fn mark_shown(&self) {
        self.shown_at_ms
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    /// 记录窗口刚被隐藏。
    pub fn mark_hidden(&self) {
        self.hidden_at_ms
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    /// 距上次隐藏过了多久(毫秒)。从未隐藏过时返回 `u64::MAX`。
    pub fn since_hidden_ms(&self) -> u64 {
        let t = self.hidden_at_ms.load(std::sync::atomic::Ordering::Relaxed);
        if t == 0 {
            return u64::MAX;
        }
        now_ms().saturating_sub(t) as u64
    }

    /// 距上次显示过了多久(毫秒)。窗口从未显示过时返回 `u64::MAX`。
    pub fn since_shown_ms(&self) -> u64 {
        let t = self.shown_at_ms.load(std::sync::atomic::Ordering::Relaxed);
        if t == 0 {
            return u64::MAX;
        }
        now_ms().saturating_sub(t) as u64
    }

    /// 检查插件是否启用。
    pub fn is_plugin_enabled(&self, id: &str) -> bool {
        !self.disabled_plugins.lock().contains(id)
    }

    pub fn set_plugin_enabled(&self, id: &str, enabled: bool) {
        let mut set = self.disabled_plugins.lock();
        if enabled {
            set.remove(id);
        } else {
            set.insert(id.to_string());
        }
    }

    pub fn caps_paused(&self) -> bool {
        self.caps_paused.load(Ordering::Relaxed)
    }

    pub fn set_caps_paused(&self, on: bool) {
        self.caps_paused.store(on, Ordering::Relaxed);
    }
}

//! 平台后端调度。
//!
//! 核心库只定义 [`IndexBackend`] 契约,这里按平台选实现并做能力探测:
//!
//! - Windows:优先 Everything SDK(若已安装,拿到的是 Everything 已建好的索引,
//!   零遍历成本),否则退化到原生 MFT / 目录遍历 + USN Journal 增量。
//! - macOS:优先 Spotlight(`mdfind` 批量取全量),否则退化为目录遍历 + FSEvents。
//! - Linux:优先 `locate` 数据库(mlocate/plocate),否则退化为目录遍历 + inotify。
//!
//! 降级顺序是刻意设计的:**用系统已有的索引,而不是自己再建一份**。
//! 这是让首次启动从「几分钟」变成「两秒」的关键。

/// PNG 编码。平台无关 —— Windows 与 macOS 的图标提取共用。
pub mod png;

use omnilaunch_core::index::{
    IndexBackend, IndexConfig, IndexDelta, RawEntry,
};
use omnilaunch_core::Result;

#[cfg(target_os = "windows")]
pub mod windows_icons;

#[cfg(target_os = "macos")]
pub mod macos_icons;
// Windows 后端必须在 cfg 下声明,否则 macOS/Linux 上会把
// `windows::` 当成外部 crate 去找,整包编译失败。
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;

/// 便捷后端的通用实现:纯目录遍历。
///
/// 所有平台都可用的兜底。基于 `ignore::WalkBuilder`——
/// 它自带 gitignore 支持、并行遍历、符号链接环检测,比手写 walkdir 稳。
#[derive(Debug)]
pub struct WalkBackend {
    /// 并行线程数;0 = 按 CPU 核数
    pub threads: usize,
}

impl Default for WalkBackend {
    fn default() -> Self {
        Self { threads: 0 }
    }
}

impl IndexBackend for WalkBackend {
    fn name(&self) -> &'static str {
        "walk"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn full_scan(&self, cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        use ignore::WalkBuilder;
        use std::sync::Mutex;

        let roots: Vec<_> = cfg
            .roots
            .iter()
            .filter(|r| r.exists())
            .cloned()
            .collect();

        // 并行收集:每个根目录一个 bucket,最后汇总。
        // 串行遍历 C:\ + D:\ 实测 65 秒,并行后受限于最慢的那个盘。
        let buckets: Vec<Mutex<Vec<RawEntry>>> =
            roots.iter().map(|_| Mutex::new(Vec::new())).collect();

        let t0 = std::time::Instant::now();

        std::thread::scope(|scope| {
            for (root, bucket) in roots.iter().zip(buckets.iter()) {
                scope.spawn(move || {
                    let t_root = std::time::Instant::now();
                    let mut local: Vec<RawEntry> = Vec::with_capacity(250_000);
                    log::info!("开始扫描根目录: {}", root.display());

                    let mut builder = WalkBuilder::new(root);
                    builder
                        .hidden(!cfg.include_hidden)
                        .follow_links(cfg.follow_links)
                        .git_ignore(false)
                        .git_global(false)
                        .git_exclude(false)
                        .ignore(false)
                        .parents(false)
                        .require_git(false)
                        // 0 = 按 CPU 核数
                        .threads(if self.threads == 0 { 0 } else { self.threads });

                    if cfg.max_depth > 0 {
                        builder.max_depth(Some(cfg.max_depth));
                    }

                    // filter_entry 只在进入目录前调用,是剪枝的关键:
                    // 直接跳过 node_modules / .git,不进去也不 stat,
                    // 比遍历完再过滤快一个数量级。
                    let excludes = cfg.exclude_dirs.clone();
                    builder.filter_entry(move |e| {
                        let is_root = e.depth() == 0;
                        if is_root {
                            return true;
                        }
                        let Some(name) = e.file_name().to_str() else {
                            return true;
                        };
                        // 单段排除名直接比对;多段规则交给核心库的 Excludes
                        !excludes.iter().any(|x| {
                            !x.contains('\\') && !x.contains('/') && x == name
                        })
                    });

                    for entry in builder.build().flatten() {
                        let path = entry.path();
                        let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned())
                        else {
                            continue;
                        };
                        if name.is_empty() {
                            continue;
                        }
                        let parent = path
                            .parent()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        // 用 entry 自带的 file_type,避免多一次 stat。
                        // metadata 只在需要 size/mtime 时取。
                        let ft = match entry.file_type() {
                            Some(ft) => ft,
                            None => continue,
                        };
                        let is_dir = ft.is_dir();
                        // 性能关键:不做额外的 metadata 往返。
                        //
                        // `ignore::DirEntry::metadata()` 在 Windows 上是**新的**
                        // GetFileAttributesEx 调用,100 万次要几十秒。
                        // 但它内部已经缓存了 `file_size`(来自 FindNextFile 的
                        // WIN32_FIND_DATA),`metadata().len()` 会走缓存,
                        // 而 `modified()` 不会。
                        //
                        // 所以:size 取缓存(便宜),mtime 置 0(不值得)。
                        // mtime 当前只影响将来「按时间排序」,不影响搜索与排序质量。
                        let size = if is_dir { 0 } else { entry.metadata().map(|m| m.len()).unwrap_or(0) };
                        let mtime = 0i64;

                        local.push(RawEntry {
                            name,
                            parent,
                            path: path.display().to_string(),
                            size,
                            is_dir,
                            mtime,
                        });
                    }

                    log::info!(
                        "根目录扫描完成: {} → {} 条,耗时 {}ms",
                        root.display(),
                        local.len(),
                        t_root.elapsed().as_millis()
                    );
                    *bucket.lock().expect("bucket 锁中毒") = local;
                });
            }
        });

        let mut out: Vec<RawEntry> = Vec::with_capacity(1_500_000);
        for b in buckets {
            out.extend(b.into_inner().unwrap_or_default());
        }

        log::info!(
            "walk 后端扫描完成,共 {} 条,总耗时 {}ms",
            out.len(),
            t0.elapsed().as_millis()
        );
        Ok(out)
    }

    fn watch(
        &self,
        _cfg: &IndexConfig,
        _sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        // 通用遍历后端不做实时监听——各平台的原生监听在各自模块里。
        // Windows 上由 USN Journal 承担,macOS 由 FSEvents 承担,Linux 由 inotify 承担。
        Ok(())
    }
}

/// 选择当前机器上最合适的后端。
///
/// ## 为什么 Everything 不做主力后端
///
/// 能探测到 Everything 正在运行,不代表能借到它的索引:完整查询需要在
/// Everything 进程里分配一块共享内存并回放 `EVERYTHING_IPC_LIST2`,
/// 这需要 `EVERYTHING_IPC_QUERY2` 配合 `reply_hwnd`(我们要注册一个回放窗口)。
/// 这套握手在里程碑 2 才完整实现。
///
/// 更重要的是:**依赖一个外部进程做核心能力是脆弱的**——
/// 用户关了 Everything、升级版本改了协议、被杀软拦了消息,搜索就直接不可用。
/// 所以主力后端永远是自建的遍历 + 原生增量;Everything 只作为
/// 「查询加速」的可选增强。这样卸载 Everything 也不会让功能消失。
pub fn best_backend() -> Box<dyn IndexBackend> {
    #[cfg(windows)]
    {
        // 只做一次探测,用于日志与「关于」页展示。
        //
        // 注意措辞:**不要写"可用作查询加速"**。
        // 查询路径完全走自建索引,从不调用 Everything 的 IPC,
        // 写"加速"会让维护者误以为两者有联动,进而去找不存在的代码。
        if crate::platform::windows::EverythingBackend::detect().is_some() {
            log::info!(
                "环境中有 Everything 在运行;OmniLaunch 不使用它(索引与查询均自建)"
            );
        }
        log::info!("索引后端: Windows 原生遍历 + USN Journal 增量");
        return Box::new(windows::NativeWindowsBackend::default());
    }

    #[cfg(target_os = "macos")]
    {
        if macos::SpotlightBackend::available() {
            log::info!("使用 Spotlight 后端(mdfind)");
            return Box::new(macos::SpotlightBackend::default());
        }
        log::info!("Spotlight 不可用,回退到遍历后端");
        return Box::new(WalkBackend::default());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if linux::LocateBackend::available() {
            log::info!("使用 locate 后端");
            return Box::new(linux::LocateBackend::default());
        }
        log::info!("locate 数据库不可用,回退到遍历后端");
        return Box::new(linux::InotifyWalkBackend::default());
    }

    #[allow(unreachable_code)]
    Box::new(WalkBackend::default())
}

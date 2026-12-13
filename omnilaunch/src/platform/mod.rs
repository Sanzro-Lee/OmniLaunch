//! 平台后端调度。
//!
//! 核心库只定义 [`IndexBackend`] 契约,这里按平台选实现并做能力探测:
//!
//! - Windows:原生目录遍历 + USN Journal 增量,Everything IPC 仅用于未命中回退。
//! - macOS:优先 Spotlight(`mdfind` 批量取全量),否则退化为目录遍历 + FSEvents。
//! - Linux:优先 `locate` 数据库(mlocate/plocate),否则退化为目录遍历 + inotify。
//!
//! 自建索引提供跨平台一致行为,平台原生变更日志负责持续刷新。

/// PNG 编码。平台无关 —— Windows 与 macOS 的图标提取共用。
pub mod png;

use omnilaunch_core::index::{
    IndexBackend, IndexConfig, IndexDelta, RawEntry,
};
use omnilaunch_core::Result;

/// Collect launchable applications independently from the configured file roots.
pub fn scan_applications() -> Vec<RawEntry> {
    #[cfg(windows)]
    let roots = {
        let mut v = Vec::new();
        if let Some(p) = dirs::data_dir() { v.push(p.join("Microsoft/Windows/Start Menu/Programs")); }
        if let Some(p) = dirs::data_local_dir() { v.push(p.join("Microsoft/Windows/Start Menu/Programs")); }
        v
    };
    #[cfg(target_os = "macos")]
    let roots = {
        let mut v = vec![std::path::PathBuf::from("/Applications"), std::path::PathBuf::from("/System/Applications")];
        if let Some(home) = dirs::home_dir() { v.push(home.join("Applications")); }
        v
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let roots = {
        let mut v = vec![std::path::PathBuf::from("/usr/share/applications"), std::path::PathBuf::from("/usr/local/share/applications")];
        if let Some(home) = dirs::home_dir() { v.push(home.join(".local/share/applications")); }
        v
    };

    scan_application_roots(&roots)
}

fn scan_application_roots(roots: &[std::path::PathBuf]) -> Vec<RawEntry> {
    let mut entries = Vec::new();
    for root in roots.iter().filter(|p| p.is_dir()) {
        for entry in ignore::WalkBuilder::new(&root).hidden(false).max_depth(Some(5)).build().flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            #[cfg(windows)]
            let accepted = matches!(ext.as_str(), "lnk" | "url");
            #[cfg(target_os = "macos")]
            let accepted = path.is_dir() && path.file_name().and_then(|x| x.to_str()).is_some_and(|x| x.ends_with(".app"));
            #[cfg(all(unix, not(target_os = "macos")))]
            let accepted = ext == "desktop";
            if !accepted { continue; }

            #[cfg(all(unix, not(target_os = "macos")))]
            let name = desktop_name(path).unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();

            let parent = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
            entries.push(RawEntry { name, parent, path: path.display().to_string(), size: 0, is_dir: path.is_dir(), mtime: 0 });
        }
    }
    entries
}

#[cfg(test)]
mod application_scan_tests {
    use super::*;

    #[test]
    fn application_scan_finds_platform_launchers() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("omnilaunch-app-scan-{nonce}"));
        std::fs::create_dir_all(&root).unwrap();
        #[cfg(windows)]
        let launcher = root.join("Sample.lnk");
        #[cfg(target_os = "macos")]
        let launcher = root.join("Sample.app");
        #[cfg(all(unix, not(target_os = "macos")))]
        let launcher = root.join("sample.desktop");

        #[cfg(target_os = "macos")]
        std::fs::create_dir_all(&launcher).unwrap();
        #[cfg(not(target_os = "macos"))]
        std::fs::write(&launcher, "[Desktop Entry]\nName=Sample\nType=Application\n").unwrap();

        let entries = scan_application_roots(std::slice::from_ref(&root));
        assert!(entries.iter().any(|entry| entry.path == launcher.display().to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_name(path: &std::path::Path) -> Option<String> {
    let contents = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = None;
    let mut hidden = false;
    for line in contents.lines() {
        if line.starts_with('[') { in_entry = line == "[Desktop Entry]"; continue; }
        if !in_entry { continue; }
        if let Some(v) = line.strip_prefix("Name=") { name = Some(v.to_string()); }
        if line == "NoDisplay=true" || line == "Hidden=true" { hidden = true; }
        if line == "Type=Link" { return None; }
    }
    if hidden { None } else { name.filter(|n| !n.trim().is_empty()) }
}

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
/// Everything 仅作为自建索引未命中时的可选搜索后备。查询通过
/// `EVERYTHING_IPC_QUERY2` 注册回放窗口并解析 `EVERYTHING_IPC_LIST2`。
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
        if crate::platform::windows::EverythingBackend::detect().is_some() {
            log::info!("检测到 Everything，索引未命中时可通过 IPC 查询");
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

/// Query Everything over IPC when its process is available. This is an optional
/// fallback for misses in OmniLaunch's own index.
#[cfg(target_os = "windows")]
pub fn everything_query(query: &str, limit: u32) -> Result<Vec<RawEntry>> {
    use omnilaunch_core::Error;
    let backend = windows::EverythingBackend::detect()
        .ok_or_else(|| Error::BackendUnavailable("Everything 未运行".into()))?;
    let paths = backend.query_paths(query, limit)?;
    Ok(paths.into_iter().filter_map(|path| {
        let p = std::path::PathBuf::from(&path);
        let metadata = std::fs::metadata(&p).ok();
        let name = p.file_name()?.to_string_lossy().into_owned();
        let parent = p.parent().map(|v| v.display().to_string()).unwrap_or_default();
        Some(RawEntry {
            name, parent, path,
            size: metadata.as_ref().map(|m| m.len()).unwrap_or(0),
            is_dir: metadata.as_ref().is_some_and(|m| m.is_dir()),
            mtime: metadata.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0),
        })
    }).collect())
}

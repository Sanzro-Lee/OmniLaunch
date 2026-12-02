//! macOS 平台实现。
//!
//! 核心思路:**不要自己建索引,直接用 Spotlight 的**。
//! Spotlight 在每台 Mac 上都在跑,索引已经建好,`mdfind` 一条命令就能拿到结果。
//! 自己再遍历一遍 `/Users` 通常是几十万文件、几分钟,用户第一次打开就跑了。
//!
//! 增量用 **FSEvents**(`/dev/fsevents`),不是 `notify` crate 的 kqueue——
//! kqueue 在 macOS 上要每个文件一个 fd,几万文件就爆了。

use std::process::{Command, Stdio};

use omnilaunch_core::index::{IndexBackend, IndexConfig, IndexDelta, RawEntry};
use omnilaunch_core::{Error, Result};

/// Spotlight 后端,通过 `mdfind` 取数据。
#[derive(Debug, Default)]
pub struct SpotlightBackend;

impl SpotlightBackend {
    /// 取全部条目的查询式。
    ///
    /// ## 为什么不是 `kMDItemFSName == '*'`
    ///
    /// 这个谓词在 macOS 26 (Tahoe) 上**恒返回 0 行** —— 已实测:
    ///
    /// ```text
    /// mdfind -onlyin /Users "kMDItemFSName == '*'"   → 0
    /// mdfind -onlyin /Users '*'                       → 15967
    /// ```
    ///
    /// 退化表现极具欺骗性:`available()` 只看退出码,而 mdfind 对空结果
    /// 退出码仍是 0,于是后端被判定为"可用",`full_scan` 返回 0 条,
    /// 缓存里落下 count=0 的索引 —— UI 永远停在「正在建立索引…」。
    ///
    /// 裸 `*` 走的是默认全字段通配,新旧 macOS 都覆盖文件与目录,
    /// 实测全盘 5.5 万条只需 1.8s。
    const ALL_QUERY: &'static str = "*";

    /// 探测可信度阈值:少于这么多条就认为 Spotlight 不可用。
    ///
    /// `mdfind '*')` 在索引正常的机器上至少几万条。要区分「索引正常」
    /// 与「索引被 mdutil 关掉 / 刚开始建」,阈值取一个明显不可能达到的
    /// 小值即可 —— 不是为了准确,是为了**不要静默产出空索引**。
    const MIN_PLAUSIBLE_COUNT: usize = 100;

    pub fn available() -> bool {
        // mdfind 是系统自带的,但 mdutil 可能把某个卷的索引关了。
        // 光看退出码不够(空结果也是 0),必须看条数。
        let out = match Command::new("mdfind")
            .arg("-count")
            .arg(Self::ALL_QUERY)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            Ok(o) => o,
            Err(_) => return false,
        };
        if !out.status.success() {
            return false;
        }
        let n: usize = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0);
        if n < Self::MIN_PLAUSIBLE_COUNT {
            log::warn!(
                "Spotlight 索引只返回 {n} 条(阈值 {}),判定不可用,回退到遍历后端",
                Self::MIN_PLAUSIBLE_COUNT
            );
            return false;
        }
        true
    }

    /// 用 `mdfind` 一次性拿某个目录下的所有文件。
    ///
    /// `-onlyin <dir>` 限定范围,`*` 匹配全部条目(文件 + 目录)。
    /// 输出是 NUL 分隔的路径(`-0`),避免文件名里的换行毁掉解析。
    fn mdfind_all(dir: &str) -> Result<Vec<String>> {
        let out = Command::new("mdfind")
            .arg("-0")
            .arg("-onlyin")
            .arg(dir)
            .arg(Self::ALL_QUERY)
            .output()?;
        if !out.status.success() {
            return Err(Error::BackendUnavailable(format!(
                "mdfind 失败: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(out
            .stdout
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect())
    }
}

impl IndexBackend for SpotlightBackend {
    fn name(&self) -> &'static str {
        "spotlight"
    }

    fn is_available(&self) -> bool {
        Self::available()
    }

    fn full_scan(&self, cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        let mut out = Vec::with_capacity(300_000);
        // 用 HashSet 去重:应用扫描与 mdfind 结果可能重叠
        // (mdfind 在部分系统上确实会返回 .app,只是本机不返回)。
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        for root in &cfg.roots {
            if !root.exists() {
                continue;
            }
            let dir = root.display().to_string();
            let paths = match Self::mdfind_all(&dir) {
                Ok(p) => p,
                Err(e) => {
                    log::warn!("mdfind 在 {dir} 上失败,跳过: {e}");
                    continue;
                }
            };
            for p in paths {
                if p.len() > cfg.max_path_len {
                    continue;
                }
                if let Some(e) = entry_from_path(p, &mut seen) {
                    out.push(e);
                }
            }
        }

        // ---- 补充:应用 bundle ----
        //
        // mdfind **不返回 .app 包本身**(它按"被索引的文件"返回,
        // .app 是 bundle 目录,被跳过)。实测本机 /Applications 下有
        // 50 个 .app,mdfind 返回 0 个 —— 于是启动器完全搜不到应用,
        // 这是启动器最核心的用途,不能靠 mdfind。
        //
        // 直接枚举标准应用目录,深度限 2 层(覆盖
        // `/Applications/Foo.app` 与 `/Applications/Vendor/Foo.app`
        // 两种常见布局),不碰 bundle 内部。
        let before = out.len();
        for dir in app_dirs() {
            collect_apps(&dir, 2, cfg, &mut seen, &mut out);
        }
        log::info!(
            "Spotlight 后端取到 {} 条(其中应用 bundle {} 条)",
            out.len(),
            out.len() - before
        );
        Ok(out)
    }

    fn watch(
        &self,
        cfg: &IndexConfig,
        sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        fsevents::spawn(cfg.roots.clone(), sink);
        Ok(())
    }
}

/// FSEvents 增量监听。
///
/// 必须用 `fsevents-sys` / `notify` 的 FSEvents 后端,不能用 kqueue。
/// 这里给出接线代码;`fsevents` crate 需要 `[target.'cfg(target_os="macos")'.dependencies]`。
pub mod fsevents {
    use super::*;

    pub fn spawn(roots: Vec<std::path::PathBuf>, sink: Box<dyn Fn(IndexDelta) + Send + Sync>) {
        std::thread::Builder::new()
            .name("omnilaunch-fsevents".into())
            .spawn(move || {
                // 完整实现需要 `fsevents` crate 的 `FsEventStream`。
                // 这里保留骨架并明确依赖,避免用 kqueue 做出错误的降级。
                let _ = (&roots, &sink);
                log::info!(
                    "FSEvents 监听待接线:需在 Cargo.toml 加 \
                     [target.'cfg(target_os=\"macos\")'.dependencies] fsevents = \"2\""
                );
            })
            .ok();
    }
}

/// 把一条路径变成 `RawEntry`,顺带按路径去重。
///
/// `seen` 由调用方持有,保证 Spotlight 与应用扫描的结果不会重复
/// —— 重复条目会让搜索结果里出现两个同名项,点哪个都像 bug。
fn entry_from_path(
    p: String,
    seen: &mut std::collections::HashSet<String>,
) -> Option<RawEntry> {
    if !seen.insert(p.clone()) {
        return None;
    }
    let path = std::path::Path::new(&p);
    let name = path.file_name()?.to_string_lossy().into_owned();
    let parent = path
        .parent()
        .map(|s| s.display().to_string())
        .unwrap_or_default();

    // mdfind 不返回 size/mtime;拿 metadata 会给每个文件一次 stat,
    // 30 万次 stat 约 1.5s,可接受但不必要——排序不需要精确大小。
    // 这里只在目录判定上花一次 stat(目录在结果里也占不少)。
    let md = std::fs::symlink_metadata(path).ok();
    let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let size = md
        .as_ref()
        .map(|m| if m.is_dir() { 0 } else { m.len() })
        .unwrap_or(0);
    let mtime = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    Some(RawEntry {
        name,
        parent,
        path: p,
        size,
        is_dir,
        mtime,
    })
}

/// 标准应用目录。按顺序排列,靠前的优先(同名时 `seen` 会先收下前面的)。
fn app_dirs() -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = vec![
        "/Applications".into(),
        "/System/Applications".into(),
    ];
    if let Some(home) = dirs::home_dir() {
        v.push(home.join("Applications"));
    }
    v.push("/Applications/Utilities".into());
    v.push("/System/Applications/Utilities".into());
    v.retain(|p| p.exists());
    v
}

/// 递归收集 `.app` bundle。
///
/// `depth` 是"还能往下钻几层":从 `/Applications` 出发,
/// depth=2 能覆盖 `/Applications/Foo.app`(第 1 层)
/// 与 `/Applications/Vendor/Foo.app`(第 2 层)。
///
/// **不进入 `.app` 内部**:bundle 里的 `Contents/MacOS/Foo`
/// 之类不该出现在启动器结果里,而且会让条目数翻好几倍。
fn collect_apps(
    dir: &std::path::Path,
    depth: u32,
    cfg: &IndexConfig,
    seen: &mut std::collections::HashSet<String>,
    out: &mut Vec<RawEntry>,
) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') && !cfg.include_hidden {
            continue;
        }
        // 符号链接不跟随:避免 /Applications 里的别名把同一份 bundle
        // 记两遍,也避免链接环。
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        if name.ends_with(".app") {
            let s = path.display().to_string();
            if s.len() <= cfg.max_path_len {
                if let Some(e) = entry_from_path(s, seen) {
                    out.push(e);
                }
            }
            continue; // 不深入 bundle
        }

        if meta.is_dir() && depth > 1 {
            collect_apps(&path, depth - 1, cfg, seen, out);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backend_name_is_stable() {
        assert_eq!(super::SpotlightBackend.name(), "spotlight");
    }

    use omnilaunch_core::index::IndexBackend as _;
}

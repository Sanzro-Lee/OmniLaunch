//! Linux 平台实现。
//!
//! 优先用 `locate` 数据库(mlocate / plocate)。plocate 在主流发行版上默认安装,
//! 数据库里存着全盘路径,读它比自己遍历快两个数量级。
//!
//! 没有 locate 时退化为遍历 + `inotify`。
//!
//! 注意 Wayland 与 X11 的差异:
//! - **全局热键**:X11 用 `XGrabKey`(global_hotkey 已封装);Wayland 下应用**无法**
//!   抢占全局热键,只能走桌面环境的端口(如 KDE 的自定义快捷键 -> 调用 CLI)。
//! - **键盘钩子**:CAPSLOCK+ 这类「拦截并改写按键」在 Wayland 下**不可能**实现,
//!   这是 Wayland 的安全模型决定的,不是实现问题。UI 里必须明确告知用户。
//!   替代方案:让用户把 CapsLock 映射到 Hyper 键(XKB 层),我们只监听 Hyper 组合键。

use std::process::Command;

use omnilaunch_core::index::{IndexBackend, IndexConfig, IndexDelta, RawEntry};
use omnilaunch_core::{Error, Result};

/// locate 数据库后端。
#[derive(Debug, Default)]
pub struct LocateBackend {
    walk: super::WalkBackend,
}

impl LocateBackend {
    /// 判断 plocate/mlocate 是否可用且数据库存在。
    pub fn available() -> bool {
        // plocate 的数据库路径
        let db_candidates = [
            "/var/lib/plocate/plocate.db",
            "/var/lib/mlocate/mlocate.db",
        ];
        let has_db = db_candidates.iter().any(|p| std::path::Path::new(p).exists());
        if !has_db {
            return false;
        }
        ["plocate", "locate"]
            .iter()
            .any(|bin| which(bin).is_some())
    }

    fn read_paths(&self, patterns: &[String]) -> Result<Vec<String>> {
        let bin = which("plocate").or_else(|| which("locate"));
        let Some(bin) = bin else {
            return Err(Error::BackendUnavailable("未找到 plocate/locate".into()));
        };
        let mut cmd = Command::new(bin);
        cmd.arg("-0"); // NUL 分隔,名字里有换行也不怕
        cmd.arg("--");
        for p in patterns {
            cmd.arg(p);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            // locate 找不到匹配时退出码是 1,这不是错误
            if out.status.code() == Some(1) {
                return Ok(Vec::new());
            }
            return Err(Error::BackendUnavailable(format!(
                "locate 执行失败: {}",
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

fn which(bin: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
}

impl IndexBackend for LocateBackend {
    fn name(&self) -> &'static str {
        "locate"
    }

    fn is_available(&self) -> bool {
        Self::available()
    }

    fn full_scan(&self, cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        // locate 不支持「只读某个根」,只能拉全库再过滤。
        // 对 plocate 来说全库拉 200 万条约 0.3s,可以接受。
        let all = match self.read_paths(&["/"]) {
            Ok(p) => p,
            Err(e) => {
                log::warn!("locate 全量读取失败,回退遍历: {e}");
                return self.walk.full_scan(cfg);
            }
        };

        let roots: Vec<String> = cfg.roots.iter().map(|p| p.display().to_string()).collect();
        let mut out = Vec::with_capacity(all.len());
        for p in all {
            if !roots.is_empty() && !roots.iter().any(|r| p.starts_with(r.as_str())) {
                continue;
            }
            if p.len() > cfg.max_path_len {
                continue;
            }
            let path = std::path::Path::new(&p);
            let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            let parent = path
                .parent()
                .map(|s| s.display().to_string())
                .unwrap_or_default();
            let md = std::fs::symlink_metadata(path).ok();
            let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = md.as_ref().map(|m| if m.is_dir() { 0 } else { m.len() }).unwrap_or(0);
            let mtime = md
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);

            out.push(RawEntry {
                name,
                parent,
                path: p,
                size,
                is_dir,
                mtime,
            });
        }
        log::info!("locate 后端取到 {} 条", out.len());
        Ok(out)
    }

    fn watch(
        &self,
        cfg: &IndexConfig,
        sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        inotify::spawn(cfg.roots.clone(), sink);
        Ok(())
    }
}

/// 遍历 + inotify 增量。
#[derive(Debug, Default)]
pub struct InotifyWalkBackend {
    walk: super::WalkBackend,
}

impl IndexBackend for InotifyWalkBackend {
    fn name(&self) -> &'static str {
        "inotify"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn full_scan(&self, cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        self.walk.full_scan(cfg)
    }

    fn watch(
        &self,
        cfg: &IndexConfig,
        sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        inotify::spawn(cfg.roots.clone(), sink);
        Ok(())
    }
}

/// inotify 监听。
///
/// 注意 `inotify` 的 `max_user_watches` 默认 8192,监控大目录树时会报
/// `ENOSPC`。需要引导用户调高:
/// `echo fs.inotify.max_user_watches=524288 | sudo tee -a /etc/sysctl.conf`
pub mod inotify {
    use super::*;

    pub fn spawn(roots: Vec<std::path::PathBuf>, sink: Box<dyn Fn(IndexDelta) + Send + Sync>) {
        std::thread::Builder::new()
            .name("omnilaunch-inotify".into())
            .spawn(move || {
                // 完整实现用 `notify` crate 的 inotify 后端;这里保留接线点。
                let _ = (&roots, &sink);
                log::info!("inotify 监听待接线(依赖 notify crate 的 RecommendedWatcher)");
            })
            .ok();
    }
}

/// 判断当前会话是 Wayland 还是 X11。UI 要据此提示用户能力差异。
pub fn session_type() -> SessionType {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        SessionType::Wayland
    } else if std::env::var_os("DISPLAY").is_some() {
        SessionType::X11
    } else {
        SessionType::Headless
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    X11,
    Wayland,
    Headless,
}

#[cfg(test)]
mod tests {
    use super::{session_type, SessionType, LocateBackend};
    use omnilaunch_core::index::IndexBackend as _;

    #[test]
    fn backend_name_is_stable() {
        assert_eq!(LocateBackend::default().name(), "locate");
    }

    #[test]
    fn session_type_is_one_of_three() {
        assert!(matches!(
            session_type(),
            SessionType::X11 | SessionType::Wayland | SessionType::Headless
        ));
    }
}

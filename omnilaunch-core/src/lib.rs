//! OmniLaunch 核心库。
//!
//! 这个 crate 不依赖任何 GUI 框架,可以单独测试、单独复用。
//! 三层能力对应三个模块:
//!
//! - [`index`]:文件索引(Everything 的能力)——平台无关的索引结构 + 排序 + 搜索,
//!   加上按平台的体积索引后端(Windows 走 NTFS USN Journal / Everything IPC)。
//! - [`search`]:模糊匹配与排序打分。
//! - [`plugin`]:类 Wox 的插件协议与查询分发。
//!
//! CAPSLOCK+ 的按键层不在这个 crate 里——它必须直接挂系统键盘钩子,
//! 属于 shell 层(见 `omnilaunch/src/hotkey`),核心库只负责「给定按键序列应该做什么」的纯逻辑。

pub mod index;
pub mod pinyin_table;
pub mod plugin;
pub mod search;

pub use index::{Entry, FileIndex, IndexConfig, IndexStats};
pub use search::{MatchSpan, Ranked, SearchEngine};

/// crate 级错误类型。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("后端不可用: {0}")]
    BackendUnavailable(String),
    #[error("权限不足: {0}")]
    Permission(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Windows API 错误的直通转换。
///
/// 放在 core 里而不是 shell 里,是因为 `windows` 是 shell 的可选依赖;
/// 这里用 `#[cfg(windows)]` + 泛型 From 会破坏依赖方向,
/// 所以由 shell 侧用 map_err 转换。


/// 统一的 Entry 来源,用于 UI 上显示来源徽标,也用于排序加权。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// 文件系统索引
    File,
    /// 已安装应用
    App,
    /// 插件查询结果
    Plugin,
    /// 剪贴板历史
    Clipboard,
    /// 计算器 / 即时结果
    Instant,
}



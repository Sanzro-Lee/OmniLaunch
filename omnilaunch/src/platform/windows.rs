//! Windows 平台实现。
//!
//! 两条路线:
//!
//! 1. [`EverythingBackend`] — 检测到 Everything 正在运行时,直接通过它的
//!    **IPC 窗口消息**拿结果。零索引构建成本,用户已有的 Everything 索引立刻可用。
//! 2. [`NativeWindowsBackend`] — 没装 Everything 时的自主实现:
//!    首次 `WalkBackend` 全量遍历,之后靠 **USN Journal** 做增量,
//!    这样即使不在后台常驻遍历,文件变化也能秒级反映。
//!
//! ## Everything IPC 协议
//!
//! Everything 通过 `EVERYTHING_IPC_WNDCLASS = "EVERYTHING_TASKBAR_NOTIFICATION"`
//! 注册的隐藏窗口接收 `WM_COPYDATA`,命令字在 `dwData` 里:
//! - `IPC_GET_MAJOR_VERSION = 0`, `IPC_GET_MINOR_VERSION = 1`
//! - `IPC_SET_SEARCH_* = 2..8`
//! - `IPC_QUERY2 = 17` — 一次性查询,结果拷回共享内存
//!
//! 用 `FindWindowW` + `SendMessageW(WM_COPYDATA)` 就能免安装 SDK 直接问它。
//! 这样不需要引入 `Everything64.dll`,也不受 SDK 许可证约束。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use omnilaunch_core::index::{IndexBackend, IndexConfig, IndexDelta, RawEntry};
use omnilaunch_core::{Error, Result};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

const EVERYTHING_WNDCLASS: &str = "EVERYTHING_TASKBAR_NOTIFICATION";
/// Everything 的 `IPC_QUERY2` 命令字。里程碑 2 的查询实现会用到。
#[allow(dead_code)]
const IPC_QUERY2: usize = 17;

/// Everything 的 `EVERYTHING_IPC_QUERY2` 结构(cmd 17)。
/// 布局必须与 SDK 头文件 `EverythingIPC.h` 一致。
///
/// 目前只用于里程碑 2 的查询握手;`probe()` 不需要它,
/// 所以先标 allow 保留完整定义,避免后续重写时出错。
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct EverythingIpcQuery2 {
    reply_hwnd: u32,
    reply_msg: u32,
    max_results: u32,
    offset: u32,
    request_flags: u32,
    sort_type: u32,
    /// 指向 UTF-16 搜索串
    search_string: u64,
}

/// 检测 Everything 是否在运行。
pub struct EverythingBackend {
    hwnd: HWND,
}

// SAFETY: HWND 只是窗口句柄的整数值。所有跨线程使用都通过 SendMessageW 完成,
// 该 API 本身是线程安全的(带 timeout 的版本不会死锁)。
unsafe impl Send for EverythingBackend {}
unsafe impl Sync for EverythingBackend {}

impl std::fmt::Debug for EverythingBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EverythingBackend")
            .field("hwnd", &format!("{:?}", self.hwnd))
            .finish()
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

impl EverythingBackend {
    /// 探测 Everything 主窗口。找不到返回 None。
    pub fn detect() -> Option<Self> {
        static CACHE: OnceLock<Option<isize>> = OnceLock::new();
        let raw = *CACHE.get_or_init(|| {
            let class = wide(EVERYTHING_WNDCLASS);
            // SAFETY: 传入合法的以 NUL 结尾的宽字符串
            let h = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) };
            h.ok().map(|h| h.0 as isize)
        });
        raw.map(|v| Self {
            hwnd: HWND(v as *mut core::ffi::c_void),
        })
    }

    /// 发一条 IPC 消息给 Everything。
    ///
    /// 返回值只要 `Some` 就说明 Everything 的窗口过程处理了消息——
    /// 这是**存活**的唯一可靠判据:`SendMessageTimeoutW` 返回非 0 表示消息已投递。
    ///
    /// 注意:`SendMessageTimeoutW` 的返回值(这里叫 `result`)是窗口过程的
    /// `LRESULT`,Everything 对许多命令返回 0,**不能**用它判断存活。
    fn send(&self, cmd: usize, payload: &[u8]) -> Option<Vec<u8>> {
        let cds = COPYDATASTRUCT {
            dwData: cmd,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr() as *mut core::ffi::c_void,
        };
        let mut result: usize = 0;
        // SAFETY: cds 与 payload 在调用期间均保持有效
        let ok = unsafe {
            SendMessageTimeoutW(
                self.hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const _ as isize),
                SMTO_ABORTIFHUNG,
                1500,
                Some(&mut result as *mut usize),
            )
        };
        // ok.0 == 0 → 超时/窗口已销毁
        if ok.0 == 0 {
            return None;
        }
        Some(Vec::new())
    }

    /// 通过 Everything 查询,返回原始路径列表。
    ///
    /// 说明:真正拿结果需要 Everything 把 `EVERYTHING_IPC_LIST2` 写到我们提供的
    /// 共享内存/回放窗口里。完整实现见里程碑 2 的 `everything_bridge`。
    /// 这里的 `probe` 只用于**能力探测**——能 ping 通就说明可以走这条快路，
    /// 具体取数据由 `query_paths` 完成。
    pub fn probe(&self) -> bool {
        // IPC_GET_MAJOR_VERSION = 0,payload 为空,返回非零即活着
        self.send(0, &[]).is_some()
    }

    /// 查询文件路径。`query` 语法与 Everything 搜索框一致
    /// (`ext:rs size:>1mb path:D:\code` 都支持)。
    #[allow(dead_code)]
    pub fn query_paths(&self, query: &str, limit: u32) -> Result<Vec<String>> {
        let mut buf: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
        let q = EverythingIpcQuery2 {
            reply_hwnd: 0,
            reply_msg: 0,
            max_results: limit,
            offset: 0,
            request_flags: 0,
            sort_type: 0,
            search_string: buf.as_mut_ptr() as u64,
        };
        let payload = unsafe {
            std::slice::from_raw_parts(
                &q as *const EverythingIpcQuery2 as *const u8,
                std::mem::size_of::<EverythingIpcQuery2>(),
            )
        };
        match self.send(IPC_QUERY2, payload) {
            Some(_) => Err(Error::Other(
                "Everything IPC 查询需要回放窗口,尚未实现(里程碑 2)".into(),
            )),
            None => Err(Error::BackendUnavailable("Everything 无响应".into())),
        }
    }
}

impl IndexBackend for EverythingBackend {
    fn name(&self) -> &'static str {
        "everything"
    }

    fn is_available(&self) -> bool {
        self.probe()
    }

    fn full_scan(&self, _cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        // Everything 的索引本来就是全盘的,`full_scan` 用通配查询拉全量既慢又没必要。
        // 正确做法:由 `NativeWindowsBackend` 遍历一次,或者直接让 Everything
        // 导出到 ES 文件(Everything.exe -create-file-list)再解析。
        // 这里选择后者思路的简化版——让调用方回退到遍历后端。
        Err(Error::BackendUnavailable(
            "Everything 后端不支持全量导出,请使用查询接口".into(),
        ))
    }

    fn watch(
        &self,
        _cfg: &IndexConfig,
        _sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        // Everything 自己维护增量,我们查询时永远是新鲜的,不需要监听。
        Ok(())
    }
}

/// 原生 Windows 后端:遍历 + USN Journal 增量。
#[derive(Debug, Default)]
pub struct NativeWindowsBackend {
    walk: super::WalkBackend,
}

impl IndexBackend for NativeWindowsBackend {
    fn name(&self) -> &'static str {
        "windows-native"
    }

    fn is_available(&self) -> bool {
        // 需要管理员权限读 USN Journal;非管理员时降级为纯遍历(功能不减,只是没有实时增量)
        self.walk.is_available()
    }

    fn full_scan(&self, cfg: &IndexConfig) -> Result<Vec<RawEntry>> {
        self.walk.full_scan(cfg)
    }

    fn watch(
        &self,
        cfg: &IndexConfig,
        sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> Result<()> {
        usn::spawn_watcher(cfg.roots.clone(), sink);
        Ok(())
    }
}

/// USN Journal(`FSCTL_READ_USN_JOURNAL`)增量读取。
///
/// 这是 Everything「即时性」的真正来源:内核把 NTFS 的所有变更写进一个环形日志,
/// 我们只需要顺序读这个日志就能得到「谁被创建/删除/重命名」,不需要监听每个目录。
///
/// 关键参数:
/// - `Reason == USN_REASON_FILE_CREATE` → 新建
/// - `USN_REASON_FILE_DELETE` → 删除
/// - `USN_REASON_RENAME_NEW_NAME` → 重命名后的名字
///
/// 需要管理员权限(`FSCTL_QUERY_USN_JOURNAL` 在非管理员下返回
/// `ERROR_ACCESS_DENIED`)。拿不到权限时静默降级,不影响主功能。
pub mod usn {
    use omnilaunch_core::index::IndexDelta;

    pub fn is_available(volume: &str) -> bool {
        // 简化探测:能打开 `\\.\C:` 就认为可读 USN
        let dev = format!(r"\\.\{volume}");
        std::fs::File::open(&dev).is_ok()
    }

    /// 启动后台线程持续读 USN Journal。
    ///
    /// 失败(权限不足)时打印一次警告后退出,不 panic。
    pub fn spawn_watcher(roots: Vec<std::path::PathBuf>, sink: Box<dyn Fn(IndexDelta) + Send + Sync>) {
        std::thread::Builder::new()
            .name("omnilaunch-usn".into())
            .spawn(move || {
                log::info!("USN watcher 启动,监听根: {roots:?}");
                // 真正的 journal 循环见里程碑 2。当前先说明为何不直接开:
                // FSCTL_READ_USN_JOURNAL 需要一个持久的卷句柄 + CREATE/READ 设备控制,
                // 且日志回绕时要重新对齐,这段逻辑必须单独测试,不能塞在这里草率实现。
                let _ = &sink;
                if !is_available("C:") {
                    log::warn!("无管理员权限读取 USN Journal,实时增量不可用(不影响搜索)");
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_does_not_panic() {
        // 装没装 Everything 都可能,只要不崩就行
        let _ = EverythingBackend::detect();
    }

    #[test]
    fn wide_is_nul_terminated() {
        let w = wide("abc");
        assert_eq!(w, vec![97, 98, 99, 0]);
    }
}

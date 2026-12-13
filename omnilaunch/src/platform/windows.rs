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
const IPC_QUERY2W: usize = 18;
const WM_USER: u32 = 0x0400;
const WM_COPYDATA_RAW: u32 = 0x004a;
const QUERY_REPLY: u32 = WM_USER + 0x221;

/// Everything 的 `EVERYTHING_IPC_QUERY2` 结构(cmd 17)。
/// 布局必须与 SDK 头文件 `EverythingIPC.h` 一致。
///
#[allow(dead_code)]
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct EverythingIpcQuery2 {
    reply_hwnd: u32,
    reply_msg: u32,
    search_flags: u32,
    offset: u32,
    max_results: u32,
    request_flags: u32,
    sort_type: u32,
    /// UTF-16 搜索串的第一个字符,后面紧跟可变长度内容。
    search_string: u16,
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
        let class = wide(EVERYTHING_WNDCLASS);
        let h = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()?;
        Some(Self { hwnd: h })
    }

    /// 发一条 IPC 消息给 Everything。
    ///
    /// 返回值只要 `Some` 就说明 Everything 的窗口过程处理了消息——
    /// 这是**存活**的唯一可靠判据:`SendMessageTimeoutW` 返回非 0 表示消息已投递。
    ///
    /// 注意:`SendMessageTimeoutW` 的返回值(这里叫 `result`)是窗口过程的
    /// `LRESULT`,Everything 对许多命令返回 0,**不能**用它判断存活。
    fn send_to(&self, cmd: usize, payload: &[u8], reply_hwnd: usize) -> Option<Vec<u8>> {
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
                WPARAM(reply_hwnd),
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
    /// 通过一次性隐藏窗口接收 Everything 的 IPC_LIST2 回放。
    pub fn probe(&self) -> bool {
        let mut result = 0usize;
        let ok = unsafe { SendMessageTimeoutW(self.hwnd, WM_USER, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, Some(&mut result)) };
        ok.0 != 0
    }

    /// 查询文件路径。`query` 语法与 Everything 搜索框一致
    /// (`ext:rs size:>1mb path:D:\code` 都支持)。
    pub fn query_paths(&self, query: &str, limit: u32) -> Result<Vec<String>> {
        everything_bridge::query(self, query, limit)
    }
}

mod everything_bridge {
    use super::*;
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    const WM_TIMER_RAW: u32 = 0x0113;
    const PM_REMOVE_RAW: u32 = 1;
    const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

    #[repr(C)] struct CopyData { tag: usize, len: u32, data: *const core::ffi::c_void }
    #[repr(C)] struct Point { x: i32, y: i32 }
    #[repr(C)] struct Msg { hwnd: isize, message: u32, wparam: usize, lparam: isize, time: u32, point: Point, private: u32 }
    #[repr(C)] struct WndClass { style:u32, proc:Option<unsafe extern "system" fn(isize,u32,usize,isize)->isize>, cls_extra:i32, wnd_extra:i32, instance:isize, icon:isize, cursor:isize, background:isize, menu:*const u16, name:*const u16 }

    thread_local! { static REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) }; }
    #[link(name="user32")]
    unsafe extern "system" {
        fn RegisterClassW(c:*const WndClass)->u16;
        fn CreateWindowExW(ex:u32,class:*const u16,title:*const u16,style:u32,x:i32,y:i32,w:i32,h:i32,parent:isize,menu:isize,instance:isize,param:*mut core::ffi::c_void)->isize;
        fn DefWindowProcW(hwnd:isize,msg:u32,w:usize,l:isize)->isize;
        fn PeekMessageW(msg:*mut Msg,hwnd:isize,min:u32,max:u32,remove:u32)->i32;
        fn TranslateMessage(msg:*const Msg)->i32;
        fn DispatchMessageW(msg:*const Msg)->isize;
        fn DestroyWindow(hwnd:isize)->i32;
    }
    #[link(name="kernel32")] unsafe extern "system" { fn GetModuleHandleW(name:*const u16)->isize; }

    unsafe extern "system" fn proc(hwnd:isize,msg:u32,w:usize,l:isize)->isize {
        if msg==WM_COPYDATA_RAW {
            if l==0 { return 0; }
            let cds=unsafe{&*(l as *const CopyData)};
            if cds.tag==QUERY_REPLY as usize {
                // IPC messages come from another process. Reject invalid or
                // unexpectedly large buffers before constructing a slice.
                if cds.len==0 || cds.len>16*1024*1024 || cds.data.is_null() { return 0; }
                let bytes=unsafe{std::slice::from_raw_parts(cds.data.cast::<u8>(),cds.len as usize)};
                REPLY.with(|r|*r.borrow_mut()=Some(bytes.to_vec()));
                return 1;
            }
        }
        unsafe{DefWindowProcW(hwnd,msg,w,l)}
    }

    fn make_window()->Result<isize>{
        let name=wide("OmniLaunchEverythingReply");
        let instance=unsafe{GetModuleHandleW(std::ptr::null())};
        let wc=WndClass{style:0,proc:Some(proc),cls_extra:0,wnd_extra:0,instance,icon:0,cursor:0,background:0,menu:std::ptr::null(),name:name.as_ptr()};
        let atom=unsafe{RegisterClassW(&wc)};
        if atom==0 {
            let err=std::io::Error::last_os_error();
            if err.raw_os_error()!=Some(ERROR_CLASS_ALREADY_EXISTS as i32){return Err(Error::Other(format!("注册 Everything 回放窗口失败: {err}")));}
        }
        let hwnd=unsafe{CreateWindowExW(0,name.as_ptr(),wide("").as_ptr(),0,0,0,0,0,0,0,instance,std::ptr::null_mut())};
        if hwnd==0 { return Err(Error::Other(format!("创建 Everything 回放窗口失败: {}",std::io::Error::last_os_error()))); }
        Ok(hwnd)
    }

    fn build_query_payload(hwnd: u32, query: &str, limit: u32) -> Vec<u8> {
        let mut payload=Vec::with_capacity(28+query.len()*2+2);
        // QUERY2W fields: reply HWND, reply message, search flags, offset,
        // max results, requested fields, and sort order, followed by UTF-16.
        for value in [hwnd,QUERY_REPLY,0,0,limit,4,1] {payload.extend_from_slice(&value.to_le_bytes());}
        payload.extend(query.encode_utf16().flat_map(u16::to_le_bytes));
        payload.extend_from_slice(&[0,0]);
        payload
    }

    fn parse_list(bytes:&[u8])->Result<Vec<String>>{
        if bytes.len()<20 {return Err(Error::Other("Everything 返回了不完整的 LIST2 头部".into()));}
        let num=u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let count=num.min((bytes.len()-20)/8);
        let mut paths=Vec::with_capacity(count);
        for i in 0..count {
            let item=20+i*8;
            let off=u32::from_le_bytes(bytes[item+4..item+8].try_into().unwrap()) as usize;
            if off+4>bytes.len(){continue;}
            let chars=u32::from_le_bytes(bytes[off..off+4].try_into().unwrap()) as usize;
            let end=off+4+chars.saturating_mul(2);
            if end>bytes.len(){continue;}
            let wide:Vec<u16>=bytes[off+4..end].chunks_exact(2).map(|x|u16::from_le_bytes([x[0],x[1]])).collect();
            paths.push(String::from_utf16_lossy(&wide));
        }
        Ok(paths)
    }

    pub fn query(backend:&EverythingBackend,query:&str,limit:u32)->Result<Vec<String>>{
        let hwnd=make_window()?;
        REPLY.with(|r|*r.borrow_mut()=None);
        let payload=build_query_payload(hwnd as u32,query,limit);
        let sent=backend.send_to(IPC_QUERY2W,&payload,hwnd as usize).is_some();
        let started=Instant::now();
        while sent && started.elapsed()<Duration::from_secs(5) {
            if REPLY.with(|r|r.borrow().is_some()){break;}
            let mut msg=Msg{hwnd:0,message:0,wparam:0,lparam:0,time:0,point:Point{x:0,y:0},private:0};
            while unsafe{PeekMessageW(&mut msg,0,0,0,PM_REMOVE_RAW)}!=0 {
                if msg.message==WM_TIMER_RAW {continue;}
                unsafe{TranslateMessage(&msg);DispatchMessageW(&msg);}
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        unsafe{DestroyWindow(hwnd);}
        let bytes=REPLY.with(|r|r.borrow_mut().take());
        if !sent {return Err(Error::BackendUnavailable("Everything IPC_QUERY2 不可用".into()));}
        let Some(bytes)=bytes else {return Err(Error::Other("Everything 查询回放超时".into()));};
        parse_list(&bytes)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn parses_unicode_list2_full_paths() {
            let path="C:\\Apps\\工具.exe";
            let encoded:Vec<u8>=path.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut bytes=vec![0u8;28];
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            bytes[20..24].copy_from_slice(&0u32.to_le_bytes());
            bytes[24..28].copy_from_slice(&28u32.to_le_bytes());
            bytes.extend_from_slice(&(path.encode_utf16().count() as u32).to_le_bytes());
            bytes.extend_from_slice(&encoded);
            bytes.extend_from_slice(&[0,0]);
            assert_eq!(parse_list(&bytes).unwrap(),vec![path]);
        }

        #[test]
        fn query2_payload_uses_documented_field_order_and_utf16() {
            let payload=build_query_payload(0x1234,"工具",25);
            let fields:Vec<u32>=payload[..28].chunks_exact(4)
                .map(|b|u32::from_le_bytes(b.try_into().unwrap())).collect();
            assert_eq!(fields,vec![0x1234,QUERY_REPLY,0,0,25,4,1]);
            let text:Vec<u16>=payload[28..].chunks_exact(2)
                .map(|b|u16::from_le_bytes([b[0],b[1]])).collect();
            assert_eq!(String::from_utf16(&text).unwrap(),"工具\0");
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
    use std::ffi::c_void;
    use std::path::PathBuf;

    const QUERY: u32 = 0x0009_00f4;
    const READ: u32 = 0x0009_00bb;
    const INDEX_RELEVANT_REASONS: u32 = 0x0001_b307;
    const INVALID: isize = -1;
    #[repr(C)] struct Journal { id:i64, first:i64, next:i64, lowest:i64, max:i64, size:i64, delta:i64 }
    #[repr(C)] struct ReadRequest { start:i64, reason:u32, close_only:u32, timeout:u64, wait:u64, id:i64 }
    #[link(name="kernel32")] unsafe extern "system" {
        fn CreateFileW(n:*const u16,a:u32,s:u32,sa:*mut c_void,c:u32,f:u32,t:isize)->isize;
        fn DeviceIoControl(h:isize,code:u32,i:*const c_void,il:u32,o:*mut c_void,ol:u32,r:*mut u32,ov:*mut c_void)->i32;
        fn CloseHandle(h:isize)->i32;
    }
    struct Handle(isize);
    impl Drop for Handle { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }

    fn open(volume:&str)->Option<Handle> {
        use std::os::windows::ffi::OsStrExt;
        let name=format!(r"\\.\{}",volume.trim_end_matches(['\\','/']));
        let wide:Vec<u16>=std::ffi::OsStr::new(&name).encode_wide().chain(Some(0)).collect();
        let h=unsafe{CreateFileW(wide.as_ptr(),0x80000000,3,std::ptr::null_mut(),3,0,0)};
        (h!=INVALID).then_some(Handle(h))
    }
    fn control(h:isize,code:u32,input:*const c_void,input_len:u32,out:&mut[u8])->Option<usize>{
        let mut got=0;
        let ok=unsafe{DeviceIoControl(h,code,input,input_len,out.as_mut_ptr().cast(),out.len() as u32,&mut got,std::ptr::null_mut())};
        (ok!=0).then_some(got as usize)
    }
    /// Decode the output buffer shared by all FSCTL_READ_USN_JOURNAL calls.
    /// Record versions 2 and 3 place `Reason` at different offsets. Version 4
    /// records have no filename, but still carry a reason we can reconcile.
    pub(super) fn decode_read_buffer(buf: &[u8]) -> Option<(i64, bool)> {
        if buf.len() < 8 { return None; }
        let cursor = i64::from_le_bytes(buf[..8].try_into().ok()?);
        let mut off = 8usize;
        let mut changed = false;
        while off.checked_add(8)? <= buf.len() {
            let len = u32::from_le_bytes(buf[off..off+4].try_into().ok()?) as usize;
            if len < 8 || off.checked_add(len)? > buf.len() {
                changed = true;
                break;
            }
            let major = u16::from_le_bytes(buf[off+4..off+6].try_into().ok()?);
            let (reason_offset, minimum) = match major {
                2 => (40, 60),
                3 => (56, 76),
                4 => (48, 64),
                // A newer record version may include file changes we do not
                // understand yet. Reconcile safely instead of missing them.
                _ => { changed = true; off += len; continue; }
            };
            if len >= minimum {
                let reason = u32::from_le_bytes(buf[off+reason_offset..off+reason_offset+4].try_into().ok()?);
                changed |= reason & INDEX_RELEVANT_REASONS != 0;
            }
            off += len;
        }
        Some((cursor, changed))
    }
    fn volumes(roots:&[PathBuf])->Vec<String>{
        let mut set=std::collections::BTreeSet::new();
        for root in roots { let s=root.to_string_lossy(); let b=s.as_bytes(); if b.len()>1&&b[1]==b':' { set.insert(format!("{}:",(b[0] as char).to_ascii_uppercase())); } }
        set.into_iter().collect()
    }
    fn watch_volume(volume:String,sink:&dyn Fn(IndexDelta)) -> bool {
        let Some(h)=open(&volume) else { log::warn!("USN {} 无法打开卷(需管理员权限)",volume);return false; };
        let mut q=[0u8;64];
        let Some(n)=control(h.0,QUERY,std::ptr::null(),0,&mut q) else { log::warn!("USN {} 查询 Journal 失败，将由定时刷新兜底: {}",volume,std::io::Error::last_os_error());return false; };
        if n<std::mem::size_of::<Journal>() { return false; }
        let mut jd=unsafe{std::ptr::read_unaligned(q.as_ptr().cast::<Journal>())}; let mut cursor=jd.next;
        log::info!("USN {} Journal 读取循环运行",volume);
        loop{
            let req=ReadRequest{start:cursor,reason:u32::MAX,close_only:0,timeout:1_000_000,wait:1,id:jd.id};
            let mut buf=vec![0u8;65536];
            let Some(n)=control(h.0,READ,(&req as *const ReadRequest).cast(),std::mem::size_of::<ReadRequest>() as u32,&mut buf) else {
                sink(IndexDelta::Reconcile);
                std::thread::sleep(std::time::Duration::from_secs(1));
                let mut refreshed=[0u8;64];
                if let Some(size)=control(h.0,QUERY,std::ptr::null(),0,&mut refreshed) {
                    if size>=std::mem::size_of::<Journal>() {
                        jd=unsafe{std::ptr::read_unaligned(refreshed.as_ptr().cast::<Journal>())};
                        cursor=jd.next;
                        log::info!("USN {} Journal 游标已重新对齐",volume);
                    }
                }
                continue;
            };
            let Some((next_cursor, changed)) = decode_read_buffer(&buf[..n]) else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            cursor = next_cursor;
            if changed { sink(IndexDelta::Reconcile); }
        }
    }

    pub fn is_available(volume: &str) -> bool {
        open(volume).is_some()
    }

    /// 启动后台线程持续读 USN Journal。
    ///
    /// 失败(权限不足)时打印一次警告后退出,不 panic。
    pub fn spawn_watcher(roots: Vec<std::path::PathBuf>, sink: Box<dyn Fn(IndexDelta) + Send + Sync>) {
        use std::sync::OnceLock;
        static WATCHED_VOLUMES: OnceLock<parking_lot::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
        let registry = WATCHED_VOLUMES.get_or_init(|| parking_lot::Mutex::new(std::collections::HashSet::new()));
        let sink: std::sync::Arc<dyn Fn(IndexDelta) + Send + Sync> = std::sync::Arc::from(sink);
        let spawned = std::thread::Builder::new()
            .name("omnilaunch-usn".into())
            .spawn(move || {
                log::info!("USN watcher 启动,监听根: {roots:?}");
                for volume in volumes(&roots) {
                    let is_new = WATCHED_VOLUMES
                        .get_or_init(|| parking_lot::Mutex::new(std::collections::HashSet::new()))
                        .lock()
                        .insert(volume.clone());
                    if !is_new { continue; }
                    let volume_for_thread = volume.clone();
                    let volume_sink = sink.clone();
                    if let Err(error) = std::thread::Builder::new()
                        .name(format!("omnilaunch-usn-{volume}"))
                        .spawn(move || {
                            if !watch_volume(volume_for_thread.clone(), volume_sink.as_ref()) {
                                WATCHED_VOLUMES
                                    .get_or_init(|| parking_lot::Mutex::new(std::collections::HashSet::new()))
                                    .lock()
                                    .remove(&volume_for_thread);
                            }
                        })
                    {
                        registry.lock().remove(&volume);
                        log::error!("USN {} watcher 线程启动失败: {error}", volume);
                    }
                }
            });
        if let Err(error) = spawned {
            log::error!("USN watcher 调度线程启动失败: {error}");
        }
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

    #[test]
    fn usn_read_buffer_decodes_v2_and_v3_reasons() {
        fn record(major: u16, length: usize, reason_offset: usize, reason: u32) -> Vec<u8> {
            let mut bytes = vec![0u8; 8 + length];
            bytes[..8].copy_from_slice(&123i64.to_le_bytes());
            bytes[8..12].copy_from_slice(&(length as u32).to_le_bytes());
            bytes[12..14].copy_from_slice(&major.to_le_bytes());
            bytes[8 + reason_offset..12 + reason_offset].copy_from_slice(&reason.to_le_bytes());
            bytes
        }
        let v2 = record(2, 60, 40, 0x100);
        assert_eq!(usn::decode_read_buffer(&v2), Some((123, true)));
        let v3 = record(3, 76, 56, 0x200);
        assert_eq!(usn::decode_read_buffer(&v3), Some((123, true)));
        let metadata_only = record(2, 60, 40, 0x400);
        assert_eq!(usn::decode_read_buffer(&metadata_only), Some((123, false)));
        let data_write = record(2, 60, 40, 0x1);
        assert_eq!(usn::decode_read_buffer(&data_write), Some((123, true)));
        let v4 = record(4, 64, 48, 0x10000);
        assert_eq!(usn::decode_read_buffer(&v4), Some((123, true)));
        let future_version = record(5, 80, 48, 0);
        assert_eq!(usn::decode_read_buffer(&future_version), Some((123, true)));
        assert_eq!(usn::decode_read_buffer(&[0; 7]), None);
    }
}

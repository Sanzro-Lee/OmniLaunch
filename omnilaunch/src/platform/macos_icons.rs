//! 从 macOS 提取文件图标与缩略图。
//!
//! ## 两条路径(与 Windows 版对应)
//!
//! | 场景 | API | 得到什么 |
//! |---|---|---|
//! | 图片 / 视频 / PDF | `QLThumbnailGenerator` | 内容缩略图 |
//! | 其他文件 / App | `NSWorkspace.iconForFile` | 该类型的系统图标 |
//!
//! **顺序同 Windows:先缩略图,失败再退回类型图标。**
//!
//! ## 为什么不自己解析 .app 的 icns
//!
//! `.icns` 只是容器,里面的图标可能来自:
//! - `Contents/Resources/*.icns`
//! - `CFBundleIconFile` 指向的任意文件
//! - Asset Catalog 编译产物(`Assets.car`,格式私有)
//!
//! `NSWorkspace` 把这套逻辑全包了,而且会自动选最合适的尺寸。
//!
//! ## 线程注意事项(关键,曾经导致过崩溃)
//!
//! `NSWorkspace` / `NSImage` / `NSColorSpace` / `NSBitmapImageRep` 都是
//! **AppKit 对象,只能在主线程安全访问**;`QLThumbnailGenerator` 是
//! 单例且内部持锁。原始实现把 `extract()` 直接放在 Tauri 的
//! `spawn_blocking` 里跑,而前端会对每一条搜索结果并行发 `file_icon`,
//! 于是 **多个 tokio worker 同时给 AppKit 对象发消息**,
//! 表现为 `_CF_forwarding_prep_0` / `objc_msgSend` 上互锁后 `abort()`
//! (崩溃报告里一堆 tokio-rt-worker 卡在 `__psynch_mutexwait`)。
//!
//! 现在的约束:
//!
//! 1. 所有图标提取**串行**执行(`ICON_LOCK`),不并发。
//! 2. 串行化后的工作**固定在一个专用后台线程**上跑,
//!    通过 channel 派发 —— 保证同一个线程反复进入 AppKit,
//!    不跨线程复用任何 `NSImage` 实例。
//! 3. 该线程配 `autoreleasepool`,否则长跑会累积 Objective-C 临时对象。
//!
//! 为什么不用主线程:主线程在跑 Tauri/WebKit 的 event loop,
//! 把几百次图标提取塞进去会直接卡死 UI。AppKit 的
//! `NSWorkspace` / `NSBitmapImageRep` 在非主线程做图标读取
//! 是可行的(只是不能并发),这也是 `qlmanage` 之类的做法。

use std::ffi::c_void;
use std::sync::mpsc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, ClassType};

/// `CGSize` 布局必须与 CoreGraphics 逐字节一致(`{CGSize=dd}`),
/// 否则 `setSize:` / `size:` 这类结构体按值传参的 selector 会拿错数据。
///
/// objc2 0.6 起 `objc2::foundation` 这层再导出被移除,`CGSize` 在
/// `objc2_core_foundation` 里;本仓库没有直接依赖那个 crate,
/// 所以这里给一个等效的最小定义 + `Encode` 实现。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CGSize {
    width: f64,
    height: f64,
}

impl CGSize {
    #[inline]
    fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

unsafe impl objc2::encode::Encode for CGSize {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGSize",
        &[objc2::encode::Encoding::Double, objc2::encode::Encoding::Double],
    );
}

/// 提取结果,与 Windows 版结构一致。
pub struct ExtractedIcon {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub is_thumbnail: bool,
}

#[derive(Debug)]
pub enum IconError {
    NotFound,
    Unavailable,
}

/// 提取图标。
///
/// ## 为什么**不再**用 QuickLook 缩略图
///
/// 原实现走 `QLThumbnailGenerator` + `generateBestRepresentationForRequest:
/// completionHandler:`,靠信号量同步等待回调。这条路在 macOS 26/27 上
/// 彻底失效,而且是**进程级致命**的:
///
/// 1. `+requestWithFileAtURL:size:scale:representationTypes:` 已不存在,
///    改成 `-initWithFileAtURL:` 后能构造出对象,但回调参数并不是
///    `NSImage`,而是 `QLThumbnailRepresentation`;
/// 2. 对它发 `setSize:` / `nsImage` 全部 `unrecognized selector`,
///    抛 `NSInvalidArgumentException`;
/// 3. 这条异常发生在 **libdispatch 的工作线程**上(QuickLook 自己的
///    回调队列),根本不在我们的 `objc2::exception::catch` 作用域内,
///    Rust 无法捕获 → `libc++abi: terminating due to uncaught exception`
///    → `abort()`,整个进程消失。
///
/// 崩溃报告里 `Thread 40 Crashed ... abort()` + 一堆 tokio-rt-worker
/// 卡在 `objc_msgSend` 正是这个组合造成的。
///
/// `NSWorkspace.iconForFile:` 是同步的、纯 AppKit、不需要 runloop,
/// 对启动器来说足够:用户要的是"一眼认出这是什么文件",
/// 系统类型图标 + App 图标完全满足。多花几十毫秒去解视频首帧
/// 换来进程崩溃风险,不值得。
pub fn extract(path: &str, size: u32) -> Result<ExtractedIcon, IconError> {
    if !std::path::Path::new(path).exists() {
        return Err(IconError::NotFound);
    }
    let size = size.clamp(16, 1024);
    workspace_icon(path, size)
}

/// `NSWorkspace.iconForFile` —— 拿类型关联图标。
fn workspace_icon(path: &str, size: u32) -> Result<ExtractedIcon, IconError> {
    catch_appkit(|| unsafe { workspace_icon_inner(path, size) })
        .flatten()
        .ok_or(IconError::Unavailable)
}

unsafe fn workspace_icon_inner(path: &str, size: u32) -> Option<ExtractedIcon> {
    {
        let nsstring_cls = objc2::class!(NSString);
        let s = std::ffi::CString::new(path).ok()?;
        let str_obj: *mut AnyObject = msg_send![nsstring_cls, stringWithUTF8String: s.as_ptr()];
        if str_obj.is_null() {
            return None;
        }

        let ws_cls = objc2::class!(NSWorkspace);
        let workspace: *mut AnyObject = msg_send![ws_cls, sharedWorkspace];
        let icon: *mut AnyObject = msg_send![workspace, iconForFile: str_obj];
        if icon.is_null() {
            return None;
        }

        nsimage_to_rgba(icon, size)
    }
}

/// `NSImage` → RGBA。
///
/// ## 为什么不逐像素 `colorAtX:y:`
///
/// 原实现每像素发 6 条 objc 消息(含每条都重新取一次 `+sRGBColorSpace`)。
/// 256×256 就是 39 万次 `objc_msgSend` —— 既慢,又把这套代码和
/// AppKit 的内部状态耦合得极深(崩溃栈里全是 `_CF_forwarding_prep_0`)。
///
/// 现在走「一次画进 CGBitmapContext,再整体读位图」:
/// - objc 调用次数从 O(像素) 降到 O(1)
/// - 输出格式由我们指定(premultipliedLast / sRGB),不用再处理
///   `bitmapFormat` 的 16bpc、planar、alphaFirst 各种变体
/// - 解码后的字节直接就是 RGBA,不需要颜色空间转换
fn nsimage_to_rgba(image: *mut AnyObject, size: u32) -> Option<ExtractedIcon> {
    let (w, h) = (size as usize, size as usize);
    let stride = w * 4;
    let mut buf = vec![0u8; stride * h];

    // 整个 AppKit 绘制过程包在 catch 里。
    //
    // `setSize:` 对某些图片格式 / NSImageRep 会抛 NSException
    // (例如 swift 这类"无图标"的二进制,iconForFile: 返回的
    // NSImage 内部 0 个 representation)。不 catch 就是这个结果:
    //
    //   fatal runtime error: Rust cannot catch foreign exceptions, aborting
    //
    // 而且它发生在后台线程 —— 整个进程直接消失,连 UI 都收不到错误。
    let drawn = catch_appkit(|| unsafe {
        let s = size as f64;
        // 设定目标尺寸,避免拿到原始 1024×1024
        let _: () = msg_send![image, setSize: CGSize::new(s, s)];
        draw_into_bitmap(image, &mut buf, w, h, stride)
    })?;
    if !drawn {
        return None;
    }

    let mut rgba = buf;

    // 与 Windows 一致:alpha 全 0 视为不透明
    let all_transparent = rgba.chunks_exact(4).all(|px| px[3] == 0);
    if all_transparent {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    let is_thumbnail = color_variety(&rgba) > 24;
    Some(ExtractedIcon {
        rgba,
        width: w as u32,
        height: h as u32,
        is_thumbnail,
    })
}

/// 把一段 AppKit 调用包进 Objective-C 异常捕获。
///
/// 任何 NSException 都转成 `None`,不让它穿透 Rust 栈帧。
/// `AssertUnwindSafe` 在这里是安全的:闭包只操作本地缓冲区
/// 与 objc 对象,捕获到异常时我们直接丢弃结果,不继续使用
/// 可能半初始化的状态。
fn catch_appkit<R>(f: impl FnOnce() -> R) -> Option<R> {
    match objc2::exception::catch(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(exc) => {
            let name = exc
                .as_ref()
                .map(|e| {
                    let s: *mut AnyObject = unsafe { msg_send![&**e, name] };
                    if s.is_null() {
                        "?".to_string()
                    } else {
                        let c: *const i8 = unsafe { msg_send![s, UTF8String] };
                        if c.is_null() {
                            "?".to_string()
                        } else {
                            unsafe { std::ffi::CStr::from_ptr(c) }
                                .to_string_lossy()
                                .into_owned()
                        }
                    }
                })
                .unwrap_or_else(|| "?".into());
            log::debug!("AppKit 抛出异常,已忽略: {name}");
            None
        }
    }
}

/// 把 `NSImage` 画进一块预分配的 RGBA 缓冲区。
///
/// ## 为什么用 CoreGraphics 而不是 NSGraphicsContext(关键)
///
/// 曾经用 `NSBitmapImageRep` + `NSGraphicsContext` 路径,
/// 在**独立命令行程序里完全正常**,但在 OmniLaunch 里
/// **所有图标都输出成同一张空白图**(恰好 4196 字节)。
///
/// 根因:一旦进程调用了 `[NSApplication sharedApplication]`
/// (Tauri 必然调用),`graphicsContextWithBitmapImageRep:` 的行为
/// 就变了 —— AppKit 在没有活跃的绘图循环时不会把绘制提交进
/// 位图缓冲区,`drawInRect:` 静默地什么也没画。
///
/// 实测对照(同一份代码、同样 3 个图标):
///
/// | 环境 | 结果 |
/// |---|---|
/// | 不初始化 NSApplication | 307 / 403 / 450 种颜色,各不相同 ✅ |
/// | 先 `sharedApplication` | 全部 4196 字节空白 ❌ |
///
/// 修法:绕开 AppKit 的绘图栈,直接用 CoreGraphics:
/// `NSImage.CGImageForProposedRect:context:hints:` 拿到 CGImage,
/// 再 `CGContextDrawImage` 画进我们自己的 CGBitmapContext。
/// CG 路径不依赖 NSApplication、不依赖 currentContext、
/// 也不依赖 runloop,因此在任何线程任何时机都可靠。
unsafe fn draw_into_bitmap(
    image: *mut AnyObject,
    buf: &mut [u8],
    w: usize,
    h: usize,
    stride: usize,
) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, image: *mut c_void);
        fn CGContextSetInterpolationQuality(ctx: *mut c_void, quality: i32);
        static kCGColorSpaceSRGB: *const c_void;
    }

    // kCGImageAlphaPremultipliedLast = 1; kCGBitmapByteOrder32Big = 4 << 12
    const ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const BYTE_ORDER_32_BIG: u32 = 4 << 12;
    // kCGInterpolationHigh = 3 —— 图标缩放时抗锯齿要开高,
    // 否则 32px 的 .app 图标边缘会有明显锯齿。
    const INTERPOLATION_HIGH: i32 = 3;

    // ---- 1. 从 NSImage 拿 CGImage ----
    //
    // `CGImageForProposedRect:context:hints:` 是 NSImage 的**只读**
    // 转换,不需要 lockFocus、也不需要绘图上下文,所以不受
    // NSApplication / NSGraphicsContext 状态影响。
    //
    // 传 NULL rect 表示"用图像的原始尺寸";context / hints 也传 NULL。
    let zero_rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize::new(0.0, 0.0),
    };
    let cg: *mut c_void = msg_send![
        image,
        CGImageForProposedRect: &zero_rect as *const CGRect,
        context: std::ptr::null_mut::<AnyObject>(),
        hints: std::ptr::null_mut::<AnyObject>()
    ];
    if cg.is_null() {
        // 某些 NSImage(如"无图标"的二进制类型)内部没有可用的
        // representation,这里返回 NULL 是正常情况,交给上层回落。
        return false;
    }

    // ---- 2. 建自己的位图上下文 ----
    let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if space.is_null() {
        return false;
    }
    let ctx = CGBitmapContextCreate(
        buf.as_mut_ptr() as *mut c_void,
        w,
        h,
        8,
        stride,
        space,
        ALPHA_PREMULTIPLIED_LAST | BYTE_ORDER_32_BIG,
    );
    CGColorSpaceRelease(space);
    if ctx.is_null() {
        return false;
    }

    CGContextSetInterpolationQuality(ctx, INTERPOLATION_HIGH);

    // CG 的坐标系原点在左下,Y 向上;而我们读出的缓冲区是自上而下。
    // 直接画会上下颠倒,所以把 Y 轴翻一下(等价于对 rect 取负 y)。
    let dst = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize::new(w as f64, h as f64),
    };
    CGContextDrawImage(ctx, dst, cg);

    CGContextRelease(ctx);

    // **不要** CGImageRelease(cg)。
    //
    // `CGImageForProposedRect:context:hints:` 不是 Create/Copy 语义,
    // 返回的 CGImage 由 NSImage 自己持有,调用方没有所有权。
    // release 它会造成过度释放 —— 单次调用看不出问题,
    // 第二次调用时进程直接 SIGSEGV/SIGTRAP(实测 exit 139/133)。
    // 这是本轮排查中最隐蔽的一个坑:崩溃点离真正的错误(这里)很远。
    true
}


/// 构造一个 `NSString`(autorelease,交给调用方的 pool 管)。
unsafe fn nsstring(s: &str) -> *mut AnyObject {
    let cls = objc2::class!(NSString);
    let c = std::ffi::CString::new(s).unwrap_or_default();
    msg_send![cls, stringWithUTF8String: c.as_ptr()]
}

unsafe impl objc2::encode::Encode for CGRect {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGRect",
        &[CGPoint::ENCODING, CGSize::ENCODING],
    );
}

// `&CGRect` 作为 msg_send! 参数时需要 RefEncode。
// `CGImageForProposedRect:` 的第一个参数是 `const NSRect *`,
// 直接传值会被当成结构体传参,所以必须按指针传。
unsafe impl objc2::encode::RefEncode for CGRect {
    const ENCODING_REF: objc2::encode::Encoding = objc2::encode::Encoding::Pointer(
        &<CGRect as objc2::encode::Encode>::ENCODING,
    );
}

unsafe impl objc2::encode::Encode for CGPoint {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGPoint",
        &[objc2::encode::Encoding::Double, objc2::encode::Encoding::Double],
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

fn color_variety(rgba: &[u8]) -> usize {
    let mut set = std::collections::HashSet::with_capacity(256);
    for px in rgba.chunks_exact(4).step_by(7) {
        let k = ((px[0] as u32 >> 3) << 10) | ((px[1] as u32 >> 3) << 5) | (px[2] as u32 >> 3);
        set.insert(k);
        if set.len() > 64 {
            break;
        }
    }
    set.len()
}

// ---------------------------------------------------------------------------
// 缓 存(与 Windows 共用同一套 PNG 编码逻辑)
// ---------------------------------------------------------------------------

struct CacheEntry {
    png: Vec<u8>,
    stamp: (u64, u64),
}

static CACHE: parking_lot::Mutex<Option<std::collections::HashMap<String, CacheEntry>>> =
    parking_lot::Mutex::new(None);

// ---------------------------------------------------------------------------
// AppKit 串行化通道
// ---------------------------------------------------------------------------

/// 图标提取任务。返回值经 `mpsc` 回传。
struct Job {
    path: String,
    size: u32,
    reply: mpsc::Sender<Option<Vec<u8>>>,
}

/// 专用后台线程的任务队列。
///
/// `OnceLock` 保证线程只起一次;线程本身永不退出(进程生命周期内复用),
/// 所以不需要处理"发送端失效"的清理逻辑 —— 唯一会失效的场景是进程正在退出,
/// 那时 `send` 返回 `Err` 也正是我们想要的(调用方拿到 `None`)。
static ICON_TX: std::sync::OnceLock<mpsc::Sender<Job>> = std::sync::OnceLock::new();

fn icon_worker() -> &'static mpsc::Sender<Job> {
    ICON_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("omnilaunch-icons".into())
            .spawn(move || {
                // Objective-C 的临时对象(NSString / NSURL / NSColor …)
                // 依赖 autoreleasepool 回收。这个线程是长驻循环,
                // 不手动建池就会一路涨内存。
                for job in rx {
                    let out = unsafe { autoreleasepool(|| extract_direct(&job.path, job.size)) };
                    // 接收端可能已经超时走人,忽略发送失败
                    let _ = job.reply.send(out);
                }
            })
            .expect("无法启动图标提取线程");
        tx
    })
}

/// 在一个 `@autoreleasepool` 作用域内执行 `f`。
unsafe fn autoreleasepool<R>(f: impl FnOnce() -> R) -> R {
    #[link(name = "objc", kind = "dylib")]
    extern "C" {
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }
    let pool = objc_autoreleasePoolPush();
    let r = f();
    objc_autoreleasePoolPop(pool);
    r
}

fn file_stamp(p: &std::path::Path) -> (u64, u64) {
    match std::fs::metadata(p) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (mtime, m.len())
        }
        Err(_) => (0, 0),
    }
}

/// 提取并编码成 PNG,带缓存。**可以从任意线程调用**。
///
/// 真正的 AppKit 调用被派发到专用单线程上串行执行,
/// 调用方只是阻塞等结果。这样 Tauri 的 `spawn_blocking`
/// 并发再多也不会让两个 AppKit 调用重叠。
pub fn icon_png(path: &str, size: u32) -> Option<Vec<u8>> {
    let size = size.clamp(16, 256);
    let key = format!("{path}|{size}");
    let stamp = file_stamp(std::path::Path::new(path));

    {
        let mut guard = CACHE.lock();
        let map = guard.get_or_insert_with(std::collections::HashMap::new);
        if let Some(e) = map.get(&key) {
            if e.stamp == stamp {
                return Some(e.png.clone());
            }
        }
    }

    // 派发到图标线程
    let (tx, rx) = mpsc::channel();
    icon_worker()
        .send(Job {
            path: path.to_string(),
            size,
            reply: tx,
        })
        .ok()?;

    // 超时兜底:QuickLook 偶发卡在执行器里(某些网络卷 / 损坏文件),
    // 不能让调用方无限期挂住。串行 + 超时 = 单个坏文件最多拖 3 秒。
    let png = match rx.recv_timeout(std::time::Duration::from_secs(3)) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("图标提取超时/失败 {path}: {e}");
            return None;
        }
    };
    let Some(png) = png else {
        log::debug!("图标提取返回空 {path}");
        return None;
    };

    let mut guard = CACHE.lock();
    let map = guard.get_or_insert_with(std::collections::HashMap::new);
    if map.len() > 2048 {
        map.clear();
    }
    map.insert(key, CacheEntry { png: png.clone(), stamp });
    Some(png)
}

/// 真正干活的同步版本。**只能在图标线程上调用。**
fn extract_direct(path: &str, size: u32) -> Option<Vec<u8>> {
    let img = extract(path, size).ok()?;
    crate::platform::png::encode(&img.rgba, img.width, img.height)
}

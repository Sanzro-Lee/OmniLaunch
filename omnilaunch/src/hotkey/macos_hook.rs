//! macOS 键盘层:`CGEventTap`。
//!
//! ## 前置条件(最常见的踩坑点)
//!
//! 必须在 **系统设置 → 隐私与安全性 → 辅助功能** 里勾选本应用,
//! 否则 `CGEventTapCreate` 返回 `NULL`,而且**不会报错**,只是静默失败。
//! 所以 [`has_accessibility_permission`] 必须主动检查并引导用户。
//!
//! `CGEventTapCreate` 的三个关键参数:
//! - `tap`:用 `kCGHIDEventTap`,位置最靠前,能在系统处理前改写按键。
//!   `kCGSessionEventTap` 靠后,会被系统快捷键先吃掉。
//! - `place`:用 `kCGHeadInsertEventTap`,插在列表头部,优先于其他 tap。
//! - `options`:用 `kCGEventTapOptionDefault`,这个才允许**改写**事件;
//!   `kCGEventTapOptionListenOnly` 只能看不能改。
//!
//! ## CapsLock 在 macOS 上是特例
//!
//! `kVK_CapsLock = 57`,它的 `CGEvent` 是 `kCGEventFlagsChanged` 类型而不是
//! `kCGEventKeyDown`。所以判定「按下/松开」必须看 `flags` 里的
//! `kCGEventFlagMaskAlphaShift` 位是否翻转,不能看 event type。
//! 这是这套代码里最容易写错的一处。

use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{unbounded, Sender};
use parking_lot::Mutex;

use super::caps_layer::{Action, CapsLayer, Disposition, Key, KeyEvent};

static PAUSED: AtomicBool = AtomicBool::new(false);

struct State {
    layer: Mutex<CapsLayer>,
    tx: Sender<Action>,
}

static STATE: Mutex<Option<Box<State>>> = Mutex::new(None);

// keycode 映射统一由 macos_keys 模块提供。
//
// 之前这里有一份手写的拷贝,和 macos_keys 里的重复 ——
// 重复的表迟早会不同步(实际上已经不同步了:
// 这里漏了 N/M/Comma/Period 和全部 F 键)。
// 现在只有一处定义,Windows 上也能测。
pub use super::macos_keys::{key_to_keycode, keycode_to_key, KEYCODE_CAPSLOCK};

/// 检查辅助功能权限。**没有权限时整个 CapsLock 层不可能工作。**
///
/// 实现方式:调用 `AXIsProcessTrustedWithOptions` 且传
/// `kAXTrustedCheckOptionPrompt = false`,只查询不弹窗;
/// 用户点「授权」按钮时传 `true` 让系统弹窗并跳到设置页。
pub fn has_accessibility_permission() -> bool {
    // 通过 objc2 调用 ApplicationServices 的 AXIsProcessTrusted()
    // 这里给出 FFI 声明,避免引额外的 AX 绑定 crate。
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    unsafe { AXIsProcessTrusted() }
}

/// 触发系统权限弹窗(用户点「授予权限」时调用)。
pub fn prompt_accessibility_permission() {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrustedWithOptions(options: *const core::ffi::c_void) -> bool;
    }
    // kAXTrustedCheckOptionPrompt = CFString "AXTrustedCheckOptionPrompt"
    // 构造 CFDictionary 需要 CoreFoundation 绑定;这里用最简方式:
    // 直接调用无 option 版本让系统在首次 CGEventTap 时提示,
    // 同时打开设置面板 URL。
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .status();
}

/// 启动 CGEventTap。
///
/// **必须在主线程调用**,且调用线程必须运行 CFRunLoop。
pub fn install(
    bindings: &std::collections::BTreeMap<String, String>,
    on_action: impl Fn(Action) + Send + 'static,
) -> crate::Result<HookGuard> {
    let (tx, rx) = unbounded::<Action>();
    std::thread::Builder::new()
        .name("omnilaunch-keyexec".into())
        .spawn(move || {
            while let Ok(a) = rx.recv() {
                execute(&a);
                on_action(a);
            }
        })?;

    *STATE.lock() = Some(Box::new(State {
        // 读配置,不要用硬编码默认值。
        // Windows 侧踩过这个坑:钩子里写 with_defaults() 导致
        // 用户改 config.toml 完全不生效。
        layer: Mutex::new(CapsLayer::from_config(bindings)),
        tx,
    }));

    // 在没有辅助功能权限时,tap 会返回 NULL 且不报错,必须提前检查。
    if !has_accessibility_permission() {
        log::warn!("缺少辅助功能权限,CapsLock 层不可用。请引导用户授权。");
        return Err(omnilaunch_core::Error::Permission(
            "需要在「系统设置 → 隐私与安全性 → 辅助功能」中授权".into(),
        ));
    }

    let tap = create_tap::create_event_tap()?;
    log::info!("CGEventTap 已安装");

    // 在独立线程跑 CFRunLoop,tap 的回调靠它驱动。
    //
    // `*mut c_void` 不是 Send,不能直接 move 进闭包。
    // 这里转成 usize 中转,线程内再还原 —— 裸指针本身就是
    // 一个地址,跨线程传递只要保证别名规则(这里只有这一个
    // 线程持有它并负责 CFRunLoopRun)就是安全的。
    let tap_addr = tap as usize;
    std::thread::Builder::new()
        .name("omnilaunch-cgtap-runloop".into())
        .spawn(move || {
            create_tap::run_loop(tap_addr as *mut core::ffi::c_void);
        })?;

    spawn_tick_timer();
    Ok(HookGuard)
}

/// Tick 轮询间隔。REPEAT_INTERVAL 是 35ms,10ms 有三倍余量。
const TICK_POLL_MS: u64 = 10;

/// 长按检测 + 按住重复定时器。
///
/// ## 两个职责
///
/// 1. 长按 CapsLock 超过 TAP_TIMEOUT → 进入修饰模式
/// 2. 修饰模式下按住 J/K/H/L → 按 REPEAT_INTERVAL 反复移动光标
///
/// ## 之前的 bug
///
/// 这里是 `st.layer.lock().on_tick(...)`,返回值直接丢了。
/// 重复动作算出来没人执行,按住 J 只走一格。
///
/// 注意:执行动作必须**在锁外**。`dispatch` 只是往 tx 队列投递,
/// 真正的 `CGEventPost` 在 "omnilaunch-keyexec" 线程上做;
/// 持锁做慢操作会让 CGEventTap 回调阻塞
/// (它也要拿这把锁)。
fn spawn_tick_timer() {
    std::thread::Builder::new()
        .name("omnilaunch-caps-tick".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(TICK_POLL_MS));

            // 锁范围严格限制在取动作
            let action = {
                let guard = STATE.lock();
                match guard.as_ref() {
                    Some(st) => st.layer.lock().on_tick(std::time::Instant::now()),
                    None => return,
                }
            };

            // 走和普通按键完全一致的分派路径。
            //
            // 必须是**本模块**的 `dispatch`(投递到 tx 队列,由
            // "omnilaunch-keyexec" 线程执行),不是 `super::dispatch` ——
            // `hotkey::mod` 里没有这个函数,macOS 上直接 E0425 编译失败。
            // Windows 侧的 dispatch 在 `windows_hook` 里,同名不同模块。
            if let Some(a) = action {
                dispatch(a);
            }
        })
        .ok();
}

pub fn set_paused(p: bool) {
    PAUSED.store(p, Ordering::Relaxed);
    if let Some(st) = STATE.lock().as_ref() {
        st.layer.lock().set_enabled(!p);
    }
}

pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

pub struct HookGuard;

impl Drop for HookGuard {
    fn drop(&mut self) {
        create_tap::stop_run_loop();
    }
}

/// 事件处理入口:由 CGEventTap 回调调用。
pub(crate) fn handle_native(keycode: i64, down: bool) -> Disposition {
    if PAUSED.load(Ordering::Relaxed) {
        return Disposition::PassThrough;
    }
    let guard = STATE.lock();
    let Some(st) = guard.as_ref() else {
        return Disposition::PassThrough;
    };
    let mut layer = st.layer.lock();
    layer.handle(
        KeyEvent {
            key: keycode_to_key(keycode),
            down,
            injected: false,
        },
        std::time::Instant::now(),
    )
}

pub(crate) fn dispatch(action: Action) {
    if let Some(st) = STATE.lock().as_ref() {
        let _ = st.tx.try_send(action);
    }
}

fn execute(a: &Action) {
    // 复合动作先展开成原子序列,与 Windows 侧共用同一套展开逻辑。
    //
    // `DeleteLine` → [Home, Shift+End, Delete]
    //
    // 不展开的话,Caps+Backspace 在 macOS 上**完全无效**:
    // 底下的 match 只认 SendKey,DeleteLine 会掉进 `_` 分支被忽略。
    // 这是跨平台移植最容易漏的一处 —— 状态机对了,执行层没跟上。
    let atoms = super::caps_layer::expand(a);

    for atom in &atoms {
        match atom {
            Action::SendKey { key, ctrl, shift, alt, meta } => {
                if let Some(kc) = key_to_keycode(*key) {
                    create_tap::post_key(kc, *ctrl, *shift, *alt, *meta);
                } else {
                    log::warn!("按键无法映射到 macOS keycode: {key:?}");
                }
            }
            Action::Noop => {}
            _ => {}
        }
    }

    if matches!(
        a,
        Action::WindowHalfLeft
            | Action::WindowHalfRight
            | Action::WindowMaximize
            | Action::WindowCenter
            | Action::WindowNextDisplay
            | Action::ShowLauncher
            | Action::PastePlain
            | Action::Exec { .. }
    ) {
        log::debug!("非输入类动作由上层处理: {a:?}");
    }
}

/// CGEventTap 的底层绑定。
///
/// 这里刻意手写 FFI 而不引 `core-graphics` crate:
/// 只需要 4 个函数,引一整个 crate 会拉进几十个传递依赖。
mod create_tap {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicPtr, Ordering};

    use super::*;

    type EventRef = *mut c_void;
    type EventTapRef = *mut c_void;
    type RunLoopSourceRef = *mut c_void;
    type CFMachPortRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CGEventMask = u64;

    // ---- tap 层级 ----
    //
    // `kCGHIDEventTap = 0` 是**最靠前**的位置,能看到系统处理之前的原始按键。
    // `kCGSessionEventTap = 1` 靠后得多,系统快捷键(Spotlight、Mission Control、
    // 输入法切换)会**先把它吃掉**,我们的 tap 根本收不到。
    //
    // 之前这里写成了 1,与文件头的注释自相矛盾 —— 注释说"用 kCGHIDEventTap",
    // 代码却是 kCGSessionEventTap。后果是很多应用里 CapsLock 组合键完全无效,
    // 而且**不报错**,极难排查。
    const KCG_HID_EVENT_TAP: u32 = 0;
    const KCG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const KCG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

    const KCG_EVENT_KEY_DOWN: u32 = 10;
    const KCG_EVENT_KEY_UP: u32 = 11;
    const KCG_EVENT_FLAGS_CHANGED: u32 = 12;
    const KCG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const KCG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

    const KCG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const KCG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;

    const KCG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
    const KCG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
    const KCG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
    const KCG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

    static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static SOURCE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static RUNLOOP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: CGEventMask,
            callback: extern "C" fn(
                proxy: *mut c_void,
                type_: u32,
                event: EventRef,
                user_info: *mut c_void,
            ) -> EventRef,
            user_info: *mut c_void,
        ) -> EventTapRef;
        fn CGEventTapEnable(tap: EventTapRef, enable: bool);
        fn CGEventGetIntegerValueField(event: EventRef, field: u32) -> i64;
        fn CGEventGetFlags(event: EventRef) -> u64;
        fn CGEventSetIntegerValueField(event: EventRef, field: u32, value: i64);
        fn CGEventCreateKeyboardEvent(
            source: *mut c_void,
            virtual_key: u16,
            key_down: bool,
        ) -> EventRef;
        fn CGEventSetFlags(event: EventRef, flags: u64);
        fn CGEventPost(tap: u32, event: EventRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: CFAllocatorRef,
            port: CFMachPortRef,
            order: isize,
        ) -> RunLoopSourceRef;
        fn CFRelease(cf: *const c_void);
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: RunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: CFRunLoopRef);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceCreate(state_id: u32) -> *mut c_void;
    }

    extern "C" {
        // kCFRunLoopCommonModes 是 CFString 常量,链接期解析
        static kCFRunLoopCommonModes: CFStringRef;
    }

    const KCG_EVENT_SOURCE_HID_SYSTEM_STATE: u32 = 1;

    pub fn create_event_tap() -> crate::Result<*mut c_void> {
        // 只关心键盘相关事件
        let mask: CGEventMask = (1 << KCG_EVENT_KEY_DOWN)
            | (1 << KCG_EVENT_KEY_UP)
            | (1 << KCG_EVENT_FLAGS_CHANGED);

        let tap = unsafe {
            CGEventTapCreate(
                KCG_HID_EVENT_TAP,
                KCG_HEAD_INSERT_EVENT_TAP,
                KCG_EVENT_TAP_OPTION_DEFAULT,
                mask,
                callback,
                std::ptr::null_mut(),
            )
        };
        if tap.is_null() {
            return Err(omnilaunch_core::Error::Permission(
                "CGEventTapCreate 返回 NULL:缺少辅助功能权限".into(),
            ));
        }
        let tap_for_run = tap;
        TAP.store(tap, Ordering::SeqCst);
        let _ = tap_for_run;
        Ok(tap)
    }

    /// 在调用线程上跑 CFRunLoop,直到 [`stop_run_loop`]。
    pub fn run_loop(tap: *mut c_void) {
        unsafe {
            let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
            if source.is_null() {
                log::error!("CFMachPortCreateRunLoopSource 失败");
                return;
            }
            SOURCE.store(source, Ordering::SeqCst);
            let rl = CFRunLoopGetCurrent();
            RUNLOOP.store(rl, Ordering::SeqCst);
            CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            CFRunLoopRun();
        }
    }

    pub fn stop_run_loop() {
        let rl = RUNLOOP.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !rl.is_null() {
            unsafe { CFRunLoopStop(rl) };
        }
        let src = SOURCE.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !src.is_null() {
            unsafe { CFRelease(src) };
        }
        let tap = TAP.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !tap.is_null() {
            unsafe { CFRelease(tap) };
        }
    }

    extern "C" fn callback(
        _proxy: *mut c_void,
        type_: u32,
        event: EventRef,
        _user_info: *mut c_void,
    ) -> EventRef {
        // tap 被系统因超时禁用时(回调太慢),必须重新启用,否则永久失效
        if type_ == KCG_EVENT_TAP_DISABLED_BY_TIMEOUT || type_ == KCG_EVENT_TAP_DISABLED_BY_USER_INPUT {
            let tap = TAP.load(Ordering::SeqCst);
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
            log::warn!("CGEventTap 被系统禁用,已重新启用(检查回调是否过慢)");
            return event;
        }

        // 纯修饰键(含 CapsLock)走 FLAGS_CHANGED。判断方向只能看 AlphaShift 位。
        let down = if type_ == KCG_EVENT_FLAGS_CHANGED {
            let kc = unsafe { CGEventGetIntegerValueField(event, KCG_KEYBOARD_EVENT_KEYCODE) };
            if kc != KEYCODE_CAPSLOCK {
                // 其他修饰键不管
                return event;
            }
            // AlphaShift 位翻转即 CapsLock 按下;位已置位 = 刚按下
            let flags = unsafe { CGEventGetFlags(event) };
            const MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
            flags & MASK_ALPHA_SHIFT != 0
        } else if type_ == KCG_EVENT_KEY_DOWN {
            // 过滤系统重复
            let repeat = unsafe { CGEventGetIntegerValueField(event, KCG_KEYBOARD_EVENT_AUTOREPEAT) };
            if repeat != 0 {
                // 重复事件直接吞掉(修饰模式下无意义,非修饰模式放行由系统处理)
                return event;
            }
            true
        } else {
            false
        };

        let kc = unsafe { CGEventGetIntegerValueField(event, KCG_KEYBOARD_EVENT_KEYCODE) };
        match super::handle_native(kc, down) {
            Disposition::PassThrough => event,
            Disposition::Swallow => std::ptr::null_mut(),
            Disposition::Emit(a) => {
                // 本模块的 dispatch,不是 super::。
                // `hotkey::mod` 里没有这个函数 —— 用 super:: 会 E0425,
                // macOS 直接编译失败。(同样的坑上次在 tick 定时器里踩过)
                dispatch(a);
                std::ptr::null_mut()
            }
            Disposition::Defer { on_timeout } => {
                dispatch(on_timeout);
                std::ptr::null_mut()
            }
        }
    }

    /// 注入一次按键。
    pub fn post_key(keycode: i64, ctrl: bool, shift: bool, alt: bool, meta: bool) {
        unsafe {
            // 每次注入都用**同一个** HID 系统事件源。
            //
            // 用 `CGEventSourceCreate` 每次新建一个,事件源状态(修饰键位)
            // 会不一致:连续注入时系统可能认为前一次的修饰键还按着,
            // 导致 Shift+End 变成只按 End。
            // 这里改用 nil 事件源(CGEventCreateKeyboardEvent 会回落到
            // 当前的 HID 系统状态),行为最稳定。
            let src: *mut c_void = std::ptr::null_mut();
            let _ = KCG_EVENT_SOURCE_HID_SYSTEM_STATE;
            let mut flags = 0u64;
            if ctrl {
                flags |= KCG_EVENT_FLAG_MASK_CONTROL;
            }
            if shift {
                flags |= KCG_EVENT_FLAG_MASK_SHIFT;
            }
            if alt {
                flags |= KCG_EVENT_FLAG_MASK_ALTERNATE;
            }
            if meta {
                flags |= KCG_EVENT_FLAG_MASK_COMMAND;
            }
            let down = CGEventCreateKeyboardEvent(src, keycode as u16, true);
            let up = CGEventCreateKeyboardEvent(src, keycode as u16, false);
            if !down.is_null() {
                CGEventSetFlags(down, flags);
                CGEventSetIntegerValueField(down, KCG_KEYBOARD_EVENT_KEYCODE, keycode);
                // 注入到 HID 层,与其他真实按键走同一条路径。
                // 用 Session 层注入会让某些应用(尤其游戏)收不到。
                CGEventPost(KCG_HID_EVENT_TAP, down);
                CFRelease(down);
            }
            if !up.is_null() {
                CGEventSetFlags(up, flags);
                CGEventSetIntegerValueField(up, KCG_KEYBOARD_EVENT_KEYCODE, keycode);
                CGEventPost(KCG_HID_EVENT_TAP, up);
                CFRelease(up);
            }
            if !src.is_null() {
                CFRelease(src);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    // keycode 相关测试已全部移到 `macos_keys::tests`,
    // 那里不门控平台,Windows 上也能跑。此处只保留平台耦合的检查。

    #[test]
    fn caps_lock_constant_is_57() {
        assert_eq!(super::KEYCODE_CAPSLOCK, 57);
    }
}

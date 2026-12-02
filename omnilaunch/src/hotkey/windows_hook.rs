//! Windows 低级键盘钩子(`WH_KEYBOARD_LL`)。
//!
//! ## 为什么用 LL 钩子而不是 RegisterHotKey
//!
//! `RegisterHotKey` 只能注册「组合键」,无法:
//! - 拦截 CapsLock 的默认开关行为;
//! - 区分短按 / 长按;
//! - 改写按键(把 `Caps+H` 变成 `Left`)。
//!
//! 只有 `WH_KEYBOARD_LL` 能拿到每一个按键的 down/up 并决定是否放行。
//!
//! ## 三条铁律(违反任意一条都会让用户直接卸载)
//!
//! 1. **钩子回调里绝对不能做耗时操作。** 系统有 `LowLevelHooksTimeout`
//!    (默认 5000ms,但部分系统调到 300ms),超时会被静默摘钩,用户以为软件坏了。
//!    所以回调里只做状态机判定 + 把 `Action` 丢进无锁队列,真正的 `SendInput`
//!    在独立线程里执行。
//! 2. **必须放行自己注入的按键。** `SendInput` 产生的按键也会进钩子,
//!    用 `dwExtraInfo = OMNILAUNCH_TAG` 打标记,见到就放行,否则死循环。
//! 3. **`SendInput` 不能在钩子调用栈里同步调用。** 会死锁:钩子在等待输入队列
//!    清空,而注入的按键又在排队。必须异步。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::OnceLock;

use crossbeam_channel::{unbounded, Sender};
use parking_lot::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_BACK, VK_CAPITAL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME,
    VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
    VK_0, VK_1, VK_2, VK_3, VK_4, VK_5, VK_6, VK_7, VK_8, VK_9,
    VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6,
    VK_F7, VK_F8, VK_F9, VK_F10, VK_F11, VK_F12,
    VK_OEM_COMMA, VK_OEM_PERIOD,
    VK_A, VK_B, VK_C, VK_D, VK_E, VK_F, VK_G, VK_H, VK_I, VK_J, VK_K, VK_L,
    VK_M, VK_N, VK_O, VK_P, VK_Q, VK_R, VK_S, VK_T, VK_U, VK_V, VK_W, VK_X,
    VK_Y, VK_Z,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::caps_layer::{Action, CapsLayer, Disposition, Key, KeyEvent};

/// 注入标记,写在 `dwExtraInfo` 里用来识别自己发出的按键。
pub const OMNILAUNCH_TAG: usize = 0x4F4D_4E4C; // "OMNL"

/// 钩子状态。全局单例,因为 `WH_KEYBOARD_LL` 的回调是 C ABI 裸函数指针,没有上下文参数。
struct HookState {
    layer: Mutex<CapsLayer>,
    /// 需要执行的动作队列。回调只 push,工作线程负责执行。
    tx: Sender<Action>,
    /// 钩子句柄
    hook: AtomicIsize,
    /// 用户是否要暂停整个层(打游戏时)、
    paused: AtomicBool,
}

static STATE: OnceLock<HookState> = OnceLock::new();

/// 把 Windows 虚拟键码映射到抽象 `Key`。未收录的返回 `Key::Other`。
fn vk_to_key(vk: u32) -> Key {
    match VIRTUAL_KEY(vk as u16) {
        VK_A => Key::A, VK_B => Key::B, VK_C => Key::C, VK_D => Key::D,
        VK_E => Key::E, VK_F => Key::F, VK_G => Key::G, VK_H => Key::H,
        VK_I => Key::I, VK_J => Key::J, VK_K => Key::K, VK_L => Key::L,
        VK_M => Key::M, VK_N => Key::N, VK_O => Key::O, VK_P => Key::P,
        VK_Q => Key::Q, VK_R => Key::R, VK_S => Key::S, VK_T => Key::T,
        VK_U => Key::U, VK_V => Key::V, VK_W => Key::W, VK_X => Key::X,
        VK_Y => Key::Y, VK_Z => Key::Z,
        VK_0 => Key::Digit0, VK_1 => Key::Digit1, VK_2 => Key::Digit2,
        VK_3 => Key::Digit3, VK_4 => Key::Digit4, VK_5 => Key::Digit5,
        VK_6 => Key::Digit6, VK_7 => Key::Digit7, VK_8 => Key::Digit8,
        VK_9 => Key::Digit9,
        VK_SPACE => Key::Space, VK_RETURN => Key::Enter, VK_TAB => Key::Tab,
        VK_ESCAPE => Key::Escape, VK_BACK => Key::Backspace, VK_DELETE => Key::Delete,
        VK_LEFT => Key::Left, VK_RIGHT => Key::Right, VK_UP => Key::Up, VK_DOWN => Key::Down,
        VK_HOME => Key::Home, VK_END => Key::End,
        VK_PRIOR => Key::PageUp, VK_NEXT => Key::PageDown,
        VK_F1 => Key::F1, VK_F2 => Key::F2, VK_F3 => Key::F3, VK_F4 => Key::F4,
        VK_F5 => Key::F5, VK_F6 => Key::F6, VK_F7 => Key::F7, VK_F8 => Key::F8,
        VK_F9 => Key::F9, VK_F10 => Key::F10, VK_F11 => Key::F11, VK_F12 => Key::F12,
        VK_OEM_COMMA => Key::Comma, VK_OEM_PERIOD => Key::Period,
        VK_CAPITAL => Key::CapsLock,
        _ => Key::Other,
    }
}

/// 抽象 `Key` 映射回虚拟键码。
fn key_to_vk(k: Key) -> Option<VIRTUAL_KEY> {
    Some(match k {
        Key::A => VK_A, Key::B => VK_B, Key::C => VK_C, Key::D => VK_D,
        Key::E => VK_E, Key::F => VK_F, Key::G => VK_G, Key::H => VK_H,
        Key::I => VK_I, Key::J => VK_J, Key::K => VK_K, Key::L => VK_L,
        Key::M => VK_M, Key::N => VK_N, Key::O => VK_O, Key::P => VK_P,
        Key::Q => VK_Q, Key::R => VK_R, Key::S => VK_S, Key::T => VK_T,
        Key::U => VK_U, Key::V => VK_V, Key::W => VK_W, Key::X => VK_X,
        Key::Y => VK_Y, Key::Z => VK_Z,
        Key::Digit0 => VK_0, Key::Digit1 => VK_1, Key::Digit2 => VK_2,
        Key::Digit3 => VK_3, Key::Digit4 => VK_4, Key::Digit5 => VK_5,
        Key::Digit6 => VK_6, Key::Digit7 => VK_7, Key::Digit8 => VK_8,
        Key::Digit9 => VK_9,
        Key::Space => VK_SPACE, Key::Enter => VK_RETURN, Key::Tab => VK_TAB,
        Key::Escape => VK_ESCAPE, Key::Backspace => VK_BACK, Key::Delete => VK_DELETE,
        Key::Left => VK_LEFT, Key::Right => VK_RIGHT, Key::Up => VK_UP, Key::Down => VK_DOWN,
        Key::Home => VK_HOME, Key::End => VK_END,
        Key::PageUp => VK_PRIOR, Key::PageDown => VK_NEXT,
        Key::F1 => VK_F1, Key::F2 => VK_F2, Key::F3 => VK_F3, Key::F4 => VK_F4,
        Key::F5 => VK_F5, Key::F6 => VK_F6, Key::F7 => VK_F7, Key::F8 => VK_F8,
        Key::F9 => VK_F9, Key::F10 => VK_F10, Key::F11 => VK_F11, Key::F12 => VK_F12,
        Key::Comma => VK_OEM_COMMA, Key::Period => VK_OEM_PERIOD,
        Key::CapsLock => VK_CAPITAL,
        Key::Other => return None,
    })
}

/// 低级键盘钩子回调。
///
/// **这个函数里只能做 O(1) 的事。** 见模块文档的三条铁律。
unsafe extern "system" fn keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code != HC_ACTION as i32 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    let Some(state) = STATE.get() else {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    };
    if state.paused.load(Ordering::Relaxed) {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let msg = wparam.0 as u32;
    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    if !down && !is_up {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let kb = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
    // 自己注入的按键:直接放行,否则 SendInput 会被自己拦截形成死循环
    if kb.dwExtraInfo == OMNILAUNCH_TAG {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let ev = KeyEvent {
        key: vk_to_key(kb.vkCode),
        down,
        injected: false,
    };

    let disposition = {
        // 锁持有时间极短:只做状态机判定
        let mut layer = state.layer.lock();
        // 钩子没有超时事件,这里用「距按下多久」近似判断长按。
        // 真正的 tick 由工作线程的定时器负责(见 spawn_tick_timer)。
        layer.handle(ev, std::time::Instant::now())
    };

    // 诊断日志。只在 RUST_LOG=omnilaunch=trace 时输出,
    // 正常跑不受影响。
    //
    // 为什么需要它上一条经验:"按住不动"这种症状有四个可能的位置
    // (钩子没收到 / 状态机没进修饰模式 / on_tick 没返回 / 动作没执行),
    // 没有日志只能靠猜,一个个加代码试,浪费时间。
    if log::log_enabled!(log::Level::Trace) && (ev.down || is_up) {
        log::trace!(
            "hook: key={:?} down={} → {:?}",
            ev.key, down,
            match &disposition {
                Disposition::PassThrough => "Pass",
                Disposition::Swallow => "Swallow",
                Disposition::Emit(a) => {
                    log::trace!("  emit {a:?}");
                    "Emit"
                }
                Disposition::Defer { .. } => "Defer",
            }
        );
    }

    match disposition {
        Disposition::PassThrough => unsafe { CallNextHookEx(None, code, wparam, lparam) },
        Disposition::Swallow => LRESULT(1),
        Disposition::Emit(action) => {
            // 不在钩子调用栈里执行 SendInput(会死锁),丢给工作线程
            let _ = state.tx.try_send(action);
            LRESULT(1)
        }
        Disposition::Defer { on_timeout } => {
            let _ = state.tx.try_send(on_timeout);
            LRESULT(1)
        }
    }
}

/// 启动钩子。返回一个句柄,drop 时自动摘钩。
pub struct HookGuard {
    hook: HHOOK,
}

// SAFETY: HHOOK 只是内核对象句柄的整数值,句柄本身可以跨线程传递;
// 所有实际使用(UnhookWindowsHookEx)都在 drop 时发生,
// 而 Windows 的 UnhookWindowsHookEx 可从任意线程调用。
unsafe impl Send for HookGuard {}

impl Drop for HookGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
        if let Some(s) = STATE.get() {
            s.hook.store(0, Ordering::SeqCst);
        }
        log::info!("键盘钩子已摘除");
    }
}

/// 初始化并安装钩子。
///
/// **必须在有消息循环的线程上调用**(Windows 要求低级钩子的回调线程有消息泵)。
/// Tauri 的 `setup` 闭包运行在主线程,而主线程有消息循环,所以在那里调用即可。
pub fn install(
    layer: crate::hotkey::caps_layer::CapsLayer,
    on_action: impl Fn(Action) + Send + 'static,
) -> crate::Result<HookGuard> {
    let (tx, rx) = unbounded::<Action>();

    // 动作执行线程:SendInput 在这里做,离钩子调用栈很远
    std::thread::Builder::new()
        .name("omnilaunch-keyexec".into())
        .spawn(move || {
            while let Ok(action) = rx.recv() {
                execute(&action);
                on_action(action);
            }
        })?;

    let state = HookState {
        layer: Mutex::new(layer),
        tx,
        hook: AtomicIsize::new(0),
        paused: AtomicBool::new(false),
    };
    STATE
        .set(state)
        .map_err(|_| omnilaunch_core::Error::Other("键盘钩子已初始化".into()))?;

    // SAFETY: hMod 传 None 对 WH_KEYBOARD_LL 是合法的(钩子在 user32 内部,
    // 不需要 DLL 句柄)。线程 ID 传 0 表示全局钩子。
    let hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)
    }
    .map_err(|e| omnilaunch_core::Error::Other(format!("SetWindowsHookExW 失败: {e}")))?;
    if let Some(s) = STATE.get() {
        s.hook.store(hook.0 as isize, Ordering::SeqCst);
    }
    log::info!("键盘钩子已安装: {hook:?}");

    spawn_tick_timer();

    Ok(HookGuard { hook })
}

/// 长按检测定时器。
///
/// Tick 轮询间隔。REPEAT_INTERVAL 是 35ms,10ms 有三倍余量。
const TICK_POLL_MS: u64 = 10;

/// 长按检测 + 按住重复定时器。
///
/// ## 两个职责
///
/// 1. 长按 CapsLock 超过 TAP_TIMEOUT → 进入修饰模式
/// 2. 修饰模式下按住 J/K/N/P → 按 REPEAT_INTERVAL 反复移动光标
///
/// ## 这里被改坏过两次
///
/// 第一版:`let _ = layer.on_tick(...)` —— 重复动作算出来没人执行,
/// 按住 J 只走一格。
///
/// 第二版:合并 macOS 代码时又被覆盖回 `let _ =`。
/// 症状和第一版一样,但更难发现 —— 因为 macOS 侧是对的,
/// 单测也是对的(on_tick 确实返回了动作),只有真机按住才暴露。
///
/// **改这个函数时务必确认返回值被投递到 tx**。
fn spawn_tick_timer() {
    std::thread::Builder::new()
        .name("omnilaunch-caps-tick".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(TICK_POLL_MS));
            let Some(state) = STATE.get() else { return };

            // 锁范围严格限制在取动作。
            // 执行动作要调 SendInput,持锁做慢操作会让钩子回调阻塞
            // (它也要拿这把锁)。
            let action = {
                let mut layer = state.layer.lock();
                layer.on_tick(std::time::Instant::now())
            };

            // 投递到工作线程,和正常按键走完全一致的执行路径。
            if action.is_some() && log::log_enabled!(log::Level::Trace) {
                log::trace!("tick 重复触发: {action:?}");
            }
            if let Some(a) = action {
                if state.tx.try_send(a).is_err() {
                    // 通道满 = 上一个还没执行完,丢弃这次。
                    // 宁可少重复一次,也不要在通道里堆积导致光标猛跳。
                    log::trace!("重复动作被丢弃(通道满)");
                }
            }
        })
        .ok();
}

/// 暂停 / 恢复整个 CapsLock 层。列表放在托盘菜单里,打游戏时一键关掉。
pub fn set_paused(paused: bool) {
    if let Some(s) = STATE.get() {
        s.paused.store(paused, Ordering::Relaxed);
        s.layer.lock().set_enabled(!paused);
    }
}

pub fn is_paused() -> bool {
    STATE
        .get()
        .map(|s| s.paused.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// 执行一个动作。在工作线程里运行。
fn execute(action: &Action) {
    // 复合动作先展开成原子序列。
    //
    // `DeleteLine` → [Home, Shift+End, Delete]
    //
    // 序列内部必须**逐条同步发送**:三条 SendInput 之间不能有间隙,
    // 否则用户/目标程序有机会插入自己的输入,导致选中范围错乱
    // (比如删行时恰好在打字,会把新字符也选进去)。
    // 所以这里一口气展开,不 sleep、不分帧。
    let atoms = crate::hotkey::caps_layer::expand(action);

    for atom in &atoms {
        match atom {
            Action::SendKey {
                key,
                ctrl,
                shift,
                alt,
                meta,
            } => {
                if let Some(vk) = key_to_vk(*key) {
                    send_key_with_mods(vk, *ctrl, *shift, *alt, *meta);
                } else {
                    log::warn!("按键无法映射到 VK: {key:?}");
                }
            }
            Action::Noop => {}
            // 其余(窗口管理、启动器)由上层 Tauri 接管,这里不处理
            _ => {}
        }
    }

    if matches!(
        action,
        Action::WindowHalfLeft
            | Action::WindowHalfRight
            | Action::WindowMaximize
            | Action::WindowCenter
            | Action::WindowNextDisplay
            | Action::ShowLauncher
            | Action::PastePlain
            | Action::Exec { .. }
    ) {
        log::debug!("非输入类动作交由上层处理: {action:?}");
    }
}

/// 合成一次按键(含修饰键)。
fn send_key_with_mods(vk: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool, meta: bool) {
    const VK_CONTROL: u16 = 0x11;
    const VK_SHIFT: u16 = 0x10;
    const VK_MENU: u16 = 0x12;
    const VK_LWIN: u16 = 0x5B;

    let mut inputs: Vec<INPUT> = Vec::with_capacity(10);
    let mut push = |v: u16, up: bool| {
        let mut inp = INPUT::default();
        inp.r#type = INPUT_KEYBOARD;
        inp.Anonymous.ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(v),
            wScan: 0,
            dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
            time: 0,
            dwExtraInfo: OMNILAUNCH_TAG,
        };
        inputs.push(inp);
    };

    let mods: [(bool, u16); 4] = [
        (ctrl, VK_CONTROL),
        (shift, VK_SHIFT),
        (alt, VK_MENU),
        (meta, VK_LWIN),
    ];
    for (on, code) in mods {
        if on {
            push(code, false);
        }
    }
    push(vk.0, false);
    push(vk.0, true);
    for (on, code) in mods.into_iter().rev() {
        if on {
            push(code, true);
        }
    }

    // SAFETY: inputs 的生命周期覆盖整个调用
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };

    // 返回值必须检查。
    //
    // `SendInput` 返回**实际插入的事件数**,不是布尔值。常见失败原因:
    // - 目标进程以更高完整性级别运行(UIPI 静默拦截);
    // - 前台窗口属于提权进程,普通权限进程无法注入;
    // - 某些远程桌面 / 沙箱环境限制合成输入。
    //
    // 之前这里丢弃了返回值,于是"按键没发出去"和"发出去了但没效果"
    // 在日志里完全一样,用户只能看到"没反应"。
    if sent as usize != inputs.len() {
        log::warn!(
            "SendInput 只写入了 {}/{} 个事件:目标窗口可能以更高权限运行,\
             或被远程桌面会话限制。按下的键不会有任何效果。",
            sent,
            inputs.len()
        );
    }
}

/// 查询 CapsLock 的开关状态(用于 UI 显示)。
pub fn caps_lock_state() -> bool {
    // GetKeyState 只在消息循环线程上可靠;用 GetKeyToggleState 的思路:
    // 这里用 GetAsyncKeyState 的低位(VK_CAPITAL 的 toggle 位)
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(0x14) as u16 & 1 != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a/b/e/f 必须映射到正确的虚拟键码。
    ///
    /// 这是端到端链路的最后一环:CapsLayer 产出 Action::SendKey{Home},
    /// 这里必须能换成 VK_HOME,否则 SendInput 发出去的是无效键码,
    /// 表现就是"按了没反应"。
    #[test]
    fn home_row_actions_map_to_vk() {
        use crate::hotkey::caps_layer::{default_bindings, Action};

        let b = default_bindings();
        let find = |k: Key| -> Option<Key> {
            b.iter().find(|(bk, _)| *bk == k).and_then(|(_, a)| match a {
                Action::SendKey { key, ctrl, .. } if !ctrl => Some(*key),
                _ => None,
            })
        };

        assert_eq!(find(Key::A), Some(Key::Home), "caps+a 应发 Home");
        assert_eq!(find(Key::E), Some(Key::End), "caps+e 应发 End");
        assert_eq!(find(Key::B), Some(Key::Left), "caps+b 应发 Left");
        assert_eq!(find(Key::F), Some(Key::Right), "caps+f 应发 Right");

        // 抽象键必须能落到真实 VK
        assert_eq!(key_to_vk(Key::Home), Some(VK_HOME));
        assert_eq!(key_to_vk(Key::End), Some(VK_END));
        assert_eq!(key_to_vk(Key::Left), Some(VK_LEFT));
        assert_eq!(key_to_vk(Key::Right), Some(VK_RIGHT));
    }

    #[test]
    fn vk_roundtrip_for_letters() {
        for (k, vk) in [(Key::A, VK_A), (Key::Z, VK_Z), (Key::H, VK_H)] {
            assert_eq!(vk_to_key(vk.0 as u32), k);
            assert_eq!(key_to_vk(k), Some(vk));
        }
    }

    #[test]
    fn caps_lock_maps_correctly() {
        assert_eq!(vk_to_key(VK_CAPITAL.0 as u32), Key::CapsLock);
        assert_eq!(key_to_vk(Key::CapsLock), Some(VK_CAPITAL));
    }

    #[test]
    fn unknown_vk_is_other() {
        assert_eq!(vk_to_key(0xFF), Key::Other);
        assert_eq!(key_to_vk(Key::Other), None);
    }

    #[test]
    fn tag_is_stable() {
        assert_eq!(OMNILAUNCH_TAG, 0x4F4D4E4C);
    }
}

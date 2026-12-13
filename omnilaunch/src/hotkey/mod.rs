//! 全局热键与 CapsLock 层的接线。
//!
//! 两套独立机制:
//!
//! 1. **全局热键**(`Alt+Space`)—— 走系统的 RegisterHotKey 通道,
//!    在 Windows/macOS/X11 上都可靠。这是「一定能用」的兜底。
//! 2. **CapsLock 层** —— 走低级钩子,平台差异极大,可能不可用。
//!
//! 设计原则:**两者独立**,CapsLock 层挂了不影响 `Alt+Space`。
//! 否则 mac 用户一给权限就能用,没给就整个软件不可用,体验极差。

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

use omnilaunch_core::Error;

pub mod caps_layer;

/// macOS keycode 映射。**不门控平台** —— 映射表是纯数据,
/// 在 Windows 上也要能编译和测试,否则没人验证得了它。
pub mod macos_keys;

#[cfg(windows)]
pub mod windows_hook;

#[cfg(target_os = "macos")]
pub mod macos_hook;

#[cfg(all(unix, not(target_os = "macos")))]
pub mod linux_hook;

/// 注册全局热键。
///
/// 从配置读;解析失败时回落到 `Alt+Space`。
/// 注册失败(被别的软件占了)时**不返回错误**,只记日志 ——
/// 用户还能从托盘点开,不能因为热键冲突就启动失败。
pub fn register_global(app: &AppHandle) -> anyhow::Result<()> {
    let hotkey_str = app
        .try_state::<std::sync::Arc<crate::state::AppState>>()
        .map(|s| s.config.read().hotkeys.open_launcher.clone())
        .unwrap_or_else(|| "Alt+Space".to_string());

    let shortcut = match parse_shortcut(&hotkey_str) {
        Some(s) => s,
        None => {
            log::warn!("无法解析热键 `{hotkey_str}`,回落到 Alt+Space");
            parse_shortcut("Alt+Space").expect("Alt+Space 必须可解析")
        }
    };

    let handle = app.clone();
    let plugin = app.global_shortcut();

    let result = plugin.on_shortcut(shortcut, move |_app, _sc, event| {
        if event.state() == ShortcutState::Pressed {
            crate::show_launcher(&handle);
        }
    });

    match result {
        Ok(()) => log::info!("全局热键已注册: {hotkey_str}"),
        Err(e) => {
            // 常见原因:被其它启动器占用(如 PowerToys Run 默认也是 Alt+Space)
            log::error!(
                "热键 {hotkey_str} 注册失败: {e}。\
                 可能被其它程序占用(如 PowerToys Run)。仍可从托盘图标打开。"
            );
            // 尝试备用键
            if let Some(fallback) = parse_shortcut("Ctrl+Alt+Space") {
                let h2 = app.clone();
                if app
                    .global_shortcut()
                    .on_shortcut(fallback, move |_a, _s, ev| {
                        if ev.state() == ShortcutState::Pressed {
                            crate::show_launcher(&h2);
                        }
                    })
                    .is_ok()
                {
                    log::info!("已回落到备用热键 Ctrl+Alt+Space");
                }
            }
        }
    }

    let clipboard_hotkey = app
        .try_state::<std::sync::Arc<crate::state::AppState>>()
        .map(|s| s.config.read().hotkeys.clipboard_history.clone())
        .unwrap_or_else(|| "Alt+Shift+V".to_string());
    if let Some(clipboard_shortcut) = parse_shortcut(&clipboard_hotkey) {
        let h = app.clone();
        if let Err(e) = plugin.on_shortcut(clipboard_shortcut, move |_app, _sc, event| {
            if event.state() == ShortcutState::Pressed {
                crate::show_launcher(&h);
                let _ = h.emit("clipboard:open", ());
            }
        }) {
            log::warn!("剪贴板热键 {clipboard_hotkey} 注册失败: {e}");
        }
    } else {
        log::warn!("无法解析剪贴板热键 `{clipboard_hotkey}`");
    }
    Ok(())
}

/// 解析 `"Alt+Shift+Space"` 这类字符串。
///
/// 只支持单字母/数字/常用功能键 —— 够用,且避免引入 keysym 解析库。
pub fn parse_shortcut(s: &str) -> Option<Shortcut> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut mods = Modifiers::empty();
    let mut code: Option<Code> = None;

    for part in s.split('+') {
        let p = part.trim();
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" | "option" | "opt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "super" | "meta" | "cmd" | "command" | "win" => mods |= Modifiers::SUPER,
            other => {
                if code.is_some() {
                    // 已经有一个主键了,多余的部分说明格式非法
                    return None;
                }
                code = Some(parse_code(other)?);
            }
        }
    }

    let code = code?;
    Some(Shortcut::new(if mods.is_empty() { None } else { Some(mods) }, code))
}

fn parse_code(s: &str) -> Option<Code> {
    Some(match s {
        "space" => Code::Space,
        "enter" | "return" => Code::Enter,
        "tab" => Code::Tab,
        "escape" | "esc" => Code::Escape,
        "backspace" => Code::Backspace,
        "delete" | "del" => Code::Delete,
        "up" => Code::ArrowUp,
        "down" => Code::ArrowDown,
        "left" => Code::ArrowLeft,
        "right" => Code::ArrowRight,
        "," | "comma" => Code::Comma,
        "." | "period" => Code::Period,
        "/" | "slash" => Code::Slash,
        ";" | "semicolon" => Code::Semicolon,
        "`" | "backquote" => Code::Backquote,
        "-" | "minus" => Code::Minus,
        "=" | "equal" => Code::Equal,
        "f1" => Code::F1, "f2" => Code::F2, "f3" => Code::F3, "f4" => Code::F4,
        "f5" => Code::F5, "f6" => Code::F6, "f7" => Code::F7, "f8" => Code::F8,
        "f9" => Code::F9, "f10" => Code::F10, "f11" => Code::F11, "f12" => Code::F12,
        single if single.chars().count() == 1 => {
            let c = single.chars().next()?.to_ascii_lowercase();
            // 字母与数字都在这里。注意必须先 to_ascii_lowercase 再判断,
            // 否则 `Alt+5` 这种数字键会因为 `is_ascii_lowercase()` 为 false
            // 直接掉到 return None(这是真实修过的 bug)。
            match c {
                'a' => Code::KeyA, 'b' => Code::KeyB, 'c' => Code::KeyC,
                'd' => Code::KeyD, 'e' => Code::KeyE, 'f' => Code::KeyF,
                'g' => Code::KeyG, 'h' => Code::KeyH, 'i' => Code::KeyI,
                'j' => Code::KeyJ, 'k' => Code::KeyK, 'l' => Code::KeyL,
                'm' => Code::KeyM, 'n' => Code::KeyN, 'o' => Code::KeyO,
                'p' => Code::KeyP, 'q' => Code::KeyQ, 'r' => Code::KeyR,
                's' => Code::KeyS, 't' => Code::KeyT, 'u' => Code::KeyU,
                'v' => Code::KeyV, 'w' => Code::KeyW, 'x' => Code::KeyX,
                'y' => Code::KeyY, 'z' => Code::KeyZ,
                '0' => Code::Digit0, '1' => Code::Digit1, '2' => Code::Digit2,
                '3' => Code::Digit3, '4' => Code::Digit4, '5' => Code::Digit5,
                '6' => Code::Digit6, '7' => Code::Digit7, '8' => Code::Digit8,
                '9' => Code::Digit9,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// CapsLock 层的统一句柄。不同平台类型不同,所以用 trait 对象隐藏。
pub trait CapsRuntime: Send + Sync {
    fn set_paused(&self, paused: bool);
}

/// 安装 CapsLock 层。
///
/// 返回的句柄必须**保活**(不能 drop),否则 Windows 的钩子会被摘掉。
/// 调用方存到应用状态或 `Box::leak` 里。
pub fn install_caps_layer(
    bindings: &std::collections::BTreeMap<String, String>,
    on_action: impl Fn(caps_layer::Action) + Send + 'static,
) -> Result<Box<dyn std::any::Any + Send>, Error> {
    // 绑定表在安装时一次性解析,之后钩子回调里只查 Vec,不碰配置锁。
    //
    // 这是关键设计:钩子回调必须 O(1) 且零分配,而读配置文件会拿锁、
    // 可能阻塞键盘响应。所以"配置 → Vec"的转换只在安装时做一次。
    let parsed = caps_layer::CapsLayer::from_config(bindings);
    log::info!("CapsLock 绑定已装载");

    // 配置里的长按阈值改动需要重启生效(钩子回调里读配置会引入锁竞争)
    #[cfg(windows)]
    {
        let guard = windows_hook::install(parsed, on_action)?;
        return Ok(Box::new(guard));
    }
    #[cfg(target_os = "macos")]
    {
        let guard = macos_hook::install(bindings, on_action)?;
        return Ok(Box::new(guard));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let guard = linux_hook::install(bindings, on_action)?;
        return Ok(Box::new(guard));
    }
    #[allow(unreachable_code)]
    {
        let _ = on_action;
        Err(Error::BackendUnavailable("当前平台不支持 CapsLock 层".into()))
    }
}

/// 暂停 / 恢复 CapsLock 层。
pub fn set_caps_paused(paused: bool) {
    #[cfg(windows)]
    windows_hook::set_paused(paused);
    #[cfg(target_os = "macos")]
    macos_hook::set_paused(paused);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux 的钩子模块没有全局状态,暂停由上层拦截
        let _ = paused;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple_alt_space() {
        let s = parse_shortcut("Alt+Space").unwrap();
        assert!(s.mods.contains(Modifiers::ALT));
    }

    #[test]
    fn parse_multi_modifier() {
        let s = parse_shortcut("Ctrl+Shift+V").unwrap();
        assert!(s.mods.contains(Modifiers::CONTROL));
        assert!(s.mods.contains(Modifiers::SHIFT));
    }

    #[test]
    fn parse_cmd_alias_for_mac() {
        let s = parse_shortcut("Cmd+Space").unwrap();
        assert!(s.mods.contains(Modifiers::SUPER));
    }

    #[test]
    fn parse_single_letter_without_modifier() {
        let s = parse_shortcut("v").unwrap();
        assert!(s.mods.is_empty());
    }

    #[test]
    fn parse_rejects_two_main_keys() {
        assert!(parse_shortcut("Alt+A+B").is_none());
    }

    #[test]
    fn parse_rejects_empty() {
        assert!(parse_shortcut("").is_none());
        assert!(parse_shortcut("   ").is_none());
    }

    #[test]
    fn parse_rejects_unknown_key() {
        assert!(parse_shortcut("Alt+NotAKey").is_none());
    }

    #[test]
    fn parse_digits() {
        for d in '0'..='9' {
            assert!(parse_shortcut(&format!("Alt+{d}")).is_some(), "digit {d}");
        }
    }

    #[test]
    fn parse_f_keys() {
        for n in 1..=12 {
            assert!(parse_shortcut(&format!("Alt+F{n}")).is_some(), "F{n}");
        }
    }

    #[test]
    fn parse_whitespace_tolerant() {
        assert!(parse_shortcut("  Alt + Space  ").is_some());
    }
}

//! Linux 键盘层。
//!
//! ## X11 能行,Wayland 不行
//!
//! **Wayland 下没有任何办法拦截并改写全局按键。** 这是协议的安全模型决定的:
//! 合成器不会把原始按键事件交给普通应用。任何声称「Wayland 支持 CapsLock+ 层」的
//! 软件,实际上都是在让用户改 XKB 配置把 CapsLock 映射成 Hyper,然后只监听 Hyper 组合。
//!
//! 所以这个模块的行为:
//! - X11:用 `XGrabKey` 抢 `CapsLock` 本身不可行(它是修饰键,不是普通键),
//!   正确做法是 `XRecord` 扩展监听全部键盘事件 + `XTest` 回放。
//! - Wayland:返回 `BackendUnavailable`,并在 UI 里给出可执行替代方案:
//!   写一个 XKB 符号文件,把 CapsLock 改成 `Hyper_L`,我们只监听 `Hyper+*`。
//!
//! 下面给出 Wayland 的 XKB 配置文件生成器——这是实际能用的方案。

use omnilaunch_core::Error;

pub use super::caps_layer::{Action, CapsLayer};

pub struct HookGuard;

/// 安装键盘层。
pub fn install(
    _bindings: &std::collections::BTreeMap<String, String>,
    _on_action: impl Fn(Action) + Send + 'static,
) -> crate::Result<HookGuard> {
    let session = super::super::platform::linux::session_type();
    match session {
        super::super::platform::linux::SessionType::X11 => {
            imp_x11::install_xrecord()
        }
        super::super::platform::linux::SessionType::Wayland => Err(Error::BackendUnavailable(
            "Wayland 不允许应用拦截全局按键。请使用 `omnilaunch --wayland-setup` 生成的 XKB 配置把 CapsLock 映射为 Hyper 键,之后 Hyper 组合键可直接作为全局快捷键注册。".into(),
        )),
        super::super::platform::linux::SessionType::Headless => Err(Error::BackendUnavailable(
            "未检测到图形会话(DISPLAY / WAYLAND_DISPLAY 均为空)".into(),
        )),
    }
}

/// 生成 Wayland 下的 XKB 配置。
///
/// 这是 Wayland 唯一可行的 CapsLock 方案:
/// 把 CapsLock 键符号改成 `Hyper_L`,之后我们注册 `Hyper+J` 等**全局快捷键**
/// (由桌面环境的全局快捷键系统处理,这是 Wayland 允许的)。
///
/// 用户需要:
/// 1. 把生成的文件放到 `~/.config/xkb/symbols/omnilaunch`
/// 2. 在合成器配置里设置 `xkb_symbols { layout = "us+omnilaunch:caps_hyper" }`
///
/// GNOME 用 `gsettings set org.gnome.desktop.input-sources sources "[('xkb','us+omnilaunch:caps_hyper')]"`
pub fn wayland_xkb_symbols() -> String {
    // 语法说明:partial modifier_keys 表示只改修饰键,不动字母区。
    // `symbols[Group1] = [ Hyper_L ]` 把 CapsLock 位置的符号换成 Hyper_L。
    r#"// OmniLaunch: 把 CapsLock 映射为 Hyper 修饰键
// 安装位置: ~/.config/xkb/symbols/omnilaunch
// GNOME 启用:
//   gsettings set org.gnome.desktop.input-sources sources "[('xkb','us+omnilaunch:caps_hyper')]"
// KDE 启用:
//   系统设置 → 输入设备 → 键盘 → 布局 → 添加 "us" 后编辑选项,
//   xkb-options 追加 "caps:hyper"
// 或直接用 XKB 选项:`setxkbmap -option caps:hyper`(X11 与部分 Wayland 合成器有效)

default partial modifier_keys
xkb_symbols "caps_hyper" {
    key <CAPS> { [ Hyper_L ] };
    modifier_map Mod3 { Hyper_L };
};
"#
    .to_string()
}

/// X11 实现:XRECORD 监听 + XTEST 回放。
mod imp_x11 {
    use omnilaunch_core::{Error, Result};

    /// XRecord 版本的安装。
    ///
    /// 依赖:`libXtst` 与 `libX11`(几乎所有发行版默认安装)。
    /// 真实现需要 `x11rb` 或 `x11` crate;这里用 `x11rb` 的 RECORD 扩展。
    ///
    /// 为什么不直接写 FFI:XRecord 的 `XRecordEnableContext` 需要一个持续的数据回调,
    /// 且 `XRecordProcessReplies` 必须在同一个 Display 连接上调用,
    /// 手写 FFI 极易出生命周期错误。用 `x11rb` 更稳。
    pub fn install_xrecord() -> Result<super::HookGuard> {
        Err(Error::BackendUnavailable(
            "X11 XRecord 后端需要启用 `x11-backend` feature(依赖 x11rb)。\
             默认构建下改用全局快捷键(Alt+Space 等)方案,功能可用但无法区分 CapsLock 短按/长按。"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xkb_symbols_contains_capslock_mapping() {
        let s = wayland_xkb_symbols();
        assert!(s.contains("<CAPS>"));
        assert!(s.contains("Hyper_L"));
        assert!(s.contains("modifier_map Mod3"));
    }
}

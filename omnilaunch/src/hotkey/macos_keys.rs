//! macOS keycode 映射表(平台无关,可在任意主机上测试)。
//!
//! ## 为什么要抽出来
//!
//! macOS 的 keycode 是 Carbon 时代的遗留编号,**和 Windows 的 VK 完全不同**:
//!
//! | 键 | Windows VK | macOS keycode |
//! |---|---|---|
//! | A | 0x41 (65) | 0 |
//! | S | 0x53 (83) | 1 |
//! | D | 0x44 (68) | 2 |
//! | F | 0x46 (70) | 3 |
//! | H | 0x48 (72) | 4 |
//! | G | 0x47 (71) | 5 |
//!
//! 注意 A/S/D/F/H/G 的顺序:A=0,S=1,D=2,F=3,**H=4,G=5** —— G 在 H 之后。
//! 凭直觉写必然出错,而错了之后表现是"按了没反应",没有任何报错。
//!
//! ## 为什么放在独立模块而不是 `macos_hook.rs`
//!
//! `macos_hook.rs` 整个文件被 `cfg(target_os = "macos")` 门控,
//! 在 Windows 上**一行都不会编译**,里面的测试自然也不会跑。
//! 抽到这里后映射表就是纯数据 + 纯函数,任何平台都能验证。
//!
//! 取值为 `0` 的合法键(A 键)不能用 `0` 表示"缺失",所以用 `Option<i64>`。

use super::caps_layer::Key;

/// macOS keycode → 抽象 `Key`。
///
/// 数据来源:Carbon HIToolbox `Events.h` 的 `kVK_*` 常量。
pub fn keycode_to_key(kc: i64) -> Key {
    match kc {
        0 => Key::A,
        1 => Key::S,
        2 => Key::D,
        3 => Key::F,
        4 => Key::H,
        5 => Key::G,
        6 => Key::Z,
        7 => Key::X,
        8 => Key::C,
        9 => Key::V,
        11 => Key::B,
        12 => Key::Q,
        13 => Key::W,
        14 => Key::E,
        15 => Key::R,
        16 => Key::Y,
        17 => Key::T,
        18 => Key::Digit1,
        19 => Key::Digit2,
        20 => Key::Digit3,
        21 => Key::Digit4,
        22 => Key::Digit6,
        23 => Key::Digit5,
        25 => Key::Digit9,
        26 => Key::Digit7,
        28 => Key::Digit8,
        29 => Key::Digit0,
        // 字母区剩余:U=32, I=34, O=31, P=35, J=38, K=40, L=37
        31 => Key::O,
        32 => Key::U,
        45 => Key::N,
        46 => Key::M,
        34 => Key::I,
        35 => Key::P,
        37 => Key::L,
        38 => Key::J,
        40 => Key::K,
        36 => Key::Enter,
        48 => Key::Tab,
        49 => Key::Space,
        51 => Key::Backspace,
        53 => Key::Escape,
        57 => Key::CapsLock,
        117 => Key::Delete,
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        115 => Key::Home,
        119 => Key::End,
        116 => Key::PageUp,
        121 => Key::PageDown,
        // F 键(macOS 顺序:122,120,99,118,96,97,98,100,101,109,103,111)
        122 => Key::F1,
        120 => Key::F2,
        99 => Key::F3,
        118 => Key::F4,
        96 => Key::F5,
        97 => Key::F6,
        98 => Key::F7,
        100 => Key::F8,
        101 => Key::F9,
        109 => Key::F10,
        103 => Key::F11,
        111 => Key::F12,
        // 标点
        43 => Key::Comma,
        47 => Key::Period,
        _ => Key::Other,
    }
}

/// 抽象 `Key` → macOS keycode。未知键返回 `None`。
pub fn key_to_keycode(k: Key) -> Option<i64> {
    Some(match k {
        Key::A => 0,
        Key::S => 1,
        Key::D => 2,
        Key::F => 3,
        Key::H => 4,
        Key::G => 5,
        Key::Z => 6,
        Key::X => 7,
        Key::C => 8,
        Key::V => 9,
        Key::B => 11,
        Key::Q => 12,
        Key::W => 13,
        Key::E => 14,
        Key::R => 15,
        Key::Y => 16,
        Key::T => 17,
        Key::Digit1 => 18,
        Key::Digit2 => 19,
        Key::Digit3 => 20,
        Key::Digit4 => 21,
        Key::Digit6 => 22,
        Key::Digit5 => 23,
        Key::Digit9 => 25,
        Key::Digit7 => 26,
        Key::Digit8 => 28,
        Key::Digit0 => 29,
        Key::O => 31,
        Key::U => 32,
        Key::N => 45,
        Key::M => 46,
        Key::I => 34,
        Key::P => 35,
        Key::L => 37,
        Key::J => 38,
        Key::K => 40,
        Key::Enter => 36,
        Key::Tab => 48,
        Key::Space => 49,
        Key::Backspace => 51,
        Key::Escape => 53,
        Key::CapsLock => 57,
        Key::Delete => 117,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Home => 115,
        Key::End => 119,
        Key::PageUp => 116,
        Key::PageDown => 121,
        Key::F1 => 122,
        Key::F2 => 120,
        Key::F3 => 99,
        Key::F4 => 118,
        Key::F5 => 96,
        Key::F6 => 97,
        Key::F7 => 98,
        Key::F8 => 100,
        Key::F9 => 101,
        Key::F10 => 109,
        Key::F11 => 103,
        Key::F12 => 111,
        Key::Comma => 43,
        Key::Period => 47,
        Key::Other => return None,
    })
}

/// CapsLock 的 keycode。单独导出,因为 `macos_hook` 的回调里要硬比较。
pub const KEYCODE_CAPSLOCK: i64 = 57;

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认绑定表里的每个键都必须有 keycode 映射。
    ///
    /// 这是最有效的一条:漏一个键,对应功能就在 macOS 上静默失效。
    #[test]
    fn every_default_binding_key_maps() {
        use super::super::caps_layer::{default_bindings, Action};

        let mut missing = Vec::new();
        for (key, action) in default_bindings() {
            // 绑定键本身必须能识别(否则按下去匹配不上)
            if key == Key::Other {
                continue;
            }
            // 动作里要发送的键也必须能映射
            for atom in super::super::caps_layer::expand(&action) {
                if let Action::SendKey { key: target, .. } = atom {
                    if key_to_keycode(target).is_none() {
                        missing.push(format!("动作 {action:?} 里的 {target:?}"));
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "以下键缺少 macOS keycode 映射,功能会静默失效:\n  {}",
            missing.join("\n  ")
        );
    }

    /// 双向往返必须一致(排除 Other)。
    #[test]
    fn keycode_roundtrip_is_consistent() {
        let all = [
            Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H,
            Key::I, Key::J, Key::K, Key::L, Key::M, Key::N, Key::O, Key::P,
            Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X,
            Key::Y, Key::Z,
            Key::Digit0, Key::Digit1, Key::Digit2, Key::Digit3, Key::Digit4,
            Key::Digit5, Key::Digit6, Key::Digit7, Key::Digit8, Key::Digit9,
            Key::Space, Key::Enter, Key::Tab, Key::Escape, Key::Backspace,
            Key::Delete, Key::Left, Key::Right, Key::Up, Key::Down,
            Key::Home, Key::End, Key::PageUp, Key::PageDown,
            Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6,
            Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
            Key::Comma, Key::Period, Key::CapsLock,
        ];

        for k in all {
            let kc = key_to_keycode(k)
                .unwrap_or_else(|| panic!("{k:?} 没有 keycode"));
            assert_eq!(keycode_to_key(kc), k, "{k:?} → {kc} → 回不来");
        }
    }

    /// 用户日常用到的光标键,keycode 必须精确。
    ///
    /// 这些值来自 Carbon Events.h,写错了必然"按了没反应"。
    #[test]
    fn cursor_keycodes_are_exact() {
        assert_eq!(key_to_keycode(Key::A), Some(0)); // kVK_ANSI_A
        assert_eq!(key_to_keycode(Key::B), Some(11)); // kVK_ANSI_B
        assert_eq!(key_to_keycode(Key::E), Some(14)); // kVK_ANSI_E
        assert_eq!(key_to_keycode(Key::F), Some(3)); // kVK_ANSI_F
        assert_eq!(key_to_keycode(Key::N), Some(45)); // kVK_ANSI_N
        assert_eq!(key_to_keycode(Key::P), Some(35)); // kVK_ANSI_P
        assert_eq!(key_to_keycode(Key::Left), Some(123)); // kVK_LeftArrow
        assert_eq!(key_to_keycode(Key::Home), Some(115)); // kVK_Home
        assert_eq!(key_to_keycode(Key::End), Some(119)); // kVK_End
    }

    /// 字母区不存在重复 keycode。
    #[test]
    fn no_duplicate_keycodes_in_letters() {
        let letters = [
            Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H,
            Key::I, Key::J, Key::K, Key::L, Key::M, Key::N, Key::O, Key::P,
            Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X,
            Key::Y, Key::Z,
        ];
        let mut seen = std::collections::HashMap::new();
        for k in letters {
            let kc = key_to_keycode(k).expect("字母必须有 keycode");
            if let Some(prev) = seen.insert(kc, k) {
                panic!("keycode {kc} 被 {prev:?} 和 {k:?} 重复使用");
            }
        }
        assert_eq!(seen.len(), 26, "26 个字母应有 26 个不同 keycode");
    }

    #[test]
    fn caps_lock_is_57() {
        assert_eq!(key_to_keycode(Key::CapsLock), Some(57));
        assert_eq!(keycode_to_key(57), Key::CapsLock);
        assert_eq!(KEYCODE_CAPSLOCK, 57);
    }

    /// 删行序列在 macOS 上必须能完整映射。
    #[test]
    fn delete_line_sequence_maps() {
        use super::super::caps_layer::{expand, Action};

        let seq = expand(&Action::DeleteLine);
        let kcs: Vec<Option<i64>> = seq
            .iter()
            .map(|a| match a {
                Action::SendKey { key, shift, .. } => {
                    assert_eq!(*shift, matches!(a, Action::SendKey { key: Key::End, .. }));
                    key_to_keycode(*key)
                }
                _ => None,
            })
            .collect();
        assert_eq!(kcs, vec![Some(115), Some(119), Some(117)], "Home/End/Delete");
    }
}

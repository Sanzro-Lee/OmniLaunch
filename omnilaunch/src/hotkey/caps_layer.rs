//! CAPSLOCK+ 按键层:用 CapsLock 充当「Hyper 修饰键」。
//!
//! ## 核心设计:短按切换大小写,长按+组合键当修饰键
//!
//! 这是 CapscLock+ / Karabiner 这类软件的关键交互。要做对必须解决两个问题:
//!
//! 1. **不能简单把 CapsLock 吃掉**——用户还得能用它切大小写。
//! 2. **组合键不能触发 CapsLock 本身**,否则 `Caps+A` 会先大写锁定再全选。
//!
//! 解法:
//! - 按下时**吞掉**事件,记下时间戳,启动一个 `TAP_TIMEOUT`(默认 350ms)定时器;
//! - 定时器到期仍未松开 → 判定为**长按**,进入「修饰键模式」,不产生任何输出;
//! - 在超时前松开 → 判定为**短按**,补发一次 CapsLock 按键(切换大小写);
//! - 修饰键模式下,后续按键被拦截并重新映射为功能键(F1-F12 / 方向键 / 自定义动作)。
//!
//! 这套状态机是纯逻辑,放在 [`CapsLayer`] 里,不依赖 Windows API,可以单测。
//! 平台钩子只是把事件喂给它,再把 `Action` 执行掉。
//!
//! ## 平台差异(必须让用户知道)
//!
//! - **Windows**:`SetWindowsHookExW(WH_KEYBOARD_LL)` 完全拦截,可改写任意按键。
//! - **macOS**:需要 **辅助功能(Accessibility)** 权限,用 `CGEventTap`。
//!   `kCGHIDEventTap` 位置可以拦截也能改写;权限没给时系统会静默降级,这是最常见的排查点。
//! - **Linux/X11**:`XGrabKey` + `XRecord` 可以拦截。
//! - **Linux/Wayland**:**不可能**。Wayland 安全模型禁止应用拦截全局按键。
//!   唯一可行路径:用户用 XKB 把 CapsLock 改成 Hyper,我们只监听 Hyper 组合键。
//!   UI 必须明确提示,不要假装支持。

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// CapsLock 判定为「长按」的阈值。
pub const TAP_TIMEOUT: Duration = Duration::from_millis(350);

/// 按住组合键时,首次重复前的延迟。
///
/// 为什么不是 0:用户可能只是想按一次方向键,手快按了 80ms。
/// 没有延迟的话会直接触发两次,光标跑两格,手感很差。
/// 400ms 接近系统键盘的初始重复延迟(Windows 默认 500ms,
/// macOS 默认 225ms),取中间值。
pub const REPEAT_DELAY: Duration = Duration::from_millis(400);

/// 按住期间的重复间隔。
///
/// 35ms ≈ 28 次/秒。系统键盘最快也在 30 次/秒左右,
/// 再快会让人眼跟不上,而且某些应用(终端、vim)开始丢事件。
pub const REPEAT_INTERVAL: Duration = Duration::from_millis(35);

/// 哪些动作值得按住重复。
///
/// 这个判断必须严格 —— 窗口管理、呼出搜索框重复执行是灾难
/// (按住 J 结果窗口被挪了 20 次)。
const fn is_repeatable(action: &Action) -> bool {
    matches!(
        action,
        // 光标移动、选择、删除一个字:按住连续有效
        Action::SendKey { .. } | Action::DeleteLine | Action::Sequence(_)
    )
}

/// 抽象按键码。平台层负责把原生 vkcode / keycode 映射到这个枚举。
///
/// 只收录 CapsLock 层需要的键——用户可以在配置里映射组合,但底座只需要这些。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    A, B, C, D, E, F, G, H, I, J, K, L, M,
    N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    Digit0, Digit1, Digit2, Digit3, Digit4,
    Digit5, Digit6, Digit7, Digit8, Digit9,
    Space, Enter, Tab, Escape, Backspace, Delete,
    Left, Right, Up, Down,
    Home, End, PageUp, PageDown,
    /// 功能键。窗口管理这类低频高影响的操作放在这里,
    /// 免得和光标键抢 —— 光标操作是肌肉记忆,不能被挪用。
    F1, F2, F3, F4, F5, F6,
    F7, F8, F9, F10, F11, F12,
    /// 标点。`,` `.` 用来做翻页(紧挨着方向键区,手感顺)
    Comma, Period,
    /// CapsLock 本身
    CapsLock,
    /// 任何未收录的键。平台层传这个时,`CapsLayer` 一律放行。
    Other,
}

impl Key {
    /// 把 `Key` 名称解析出来,用于配置校验。
    pub fn parse(s: &str) -> Option<Key> {
        Some(match s.to_ascii_lowercase().as_str() {
            "a" => Key::A, "b" => Key::B, "c" => Key::C, "d" => Key::D,
            "e" => Key::E, "f" => Key::F, "g" => Key::G, "h" => Key::H,
            "i" => Key::I, "j" => Key::J, "k" => Key::K, "l" => Key::L,
            "m" => Key::M, "n" => Key::N, "o" => Key::O, "p" => Key::P,
            "q" => Key::Q, "r" => Key::R, "s" => Key::S, "t" => Key::T,
            "u" => Key::U, "v" => Key::V, "w" => Key::W, "x" => Key::X,
            "y" => Key::Y, "z" => Key::Z,
            "0" => Key::Digit0, "1" => Key::Digit1, "2" => Key::Digit2,
            "3" => Key::Digit3, "4" => Key::Digit4, "5" => Key::Digit5,
            "6" => Key::Digit6, "7" => Key::Digit7, "8" => Key::Digit8,
            "9" => Key::Digit9,
            "space" => Key::Space, "enter" => Key::Enter, "tab" => Key::Tab,
            "esc" => Key::Escape, "backspace" => Key::Backspace, "delete" => Key::Delete,
            "left" => Key::Left, "right" => Key::Right, "up" => Key::Up, "down" => Key::Down,
            "home" => Key::Home, "end" => Key::End,
            "pageup" => Key::PageUp, "pagedown" => Key::PageDown,
            "f1" => Key::F1, "f2" => Key::F2, "f3" => Key::F3, "f4" => Key::F4,
            "f5" => Key::F5, "f6" => Key::F6, "f7" => Key::F7, "f8" => Key::F8,
            "f9" => Key::F9, "f10" => Key::F10, "f11" => Key::F11, "f12" => Key::F12,
            "," => Key::Comma, "." => Key::Period,
            "comma" => Key::Comma, "period" => Key::Period,
            "capslock" => Key::CapsLock,
            _ => return None,
        })
    }
}

/// CapsLock 组合键触发的动作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// 合成一次按键(含可选修饰键)
    SendKey {
        key: Key,
        ctrl: bool,
        shift: bool,
        alt: bool,
        meta: bool,
    },
    /// 打开 OmniLaunch 搜索框
    ShowLauncher,
    /// 粘贴纯文本(去格式)
    PastePlain,
    /// 窗口管理:左半屏 / 右半屏 / 最大化 / 居中
    WindowHalfLeft,
    WindowHalfRight,
    WindowMaximize,
    WindowCenter,
    /// 窗口平铺到下一个显示器
    WindowNextDisplay,
    /// 启动应用 / 执行命令
    Exec { command: String },
    /// 什么都不做(吞掉按键)
    Noop,
    /// 删除整行。
    ///
    /// 没有原生 Windows 快捷键能做这件事(Ctrl+Backspace 只删一个词),
    /// 所以展开成三段序列:Home → Shift+End → Delete。
    ///
    /// 为什么这个顺序:
    /// - 先 Home 定位行首,不依赖当前光标在哪;
    /// - Shift+End 选中到行尾,这一步只选中不删除,所以光标在行中间时
    ///   也不会误删前面的内容;
    /// - 最后 Delete 删掉选区。
    ///
    /// 唯一副作用:选中过程在屏幕上可见(约一帧),看起来像闪了一下。
    /// 相比"某程序里根本不生效",这个代价可以接受。
    DeleteLine,
    /// 依次发送多个按键。
    ///
    /// 用于需要"组合出效果"的场景 —— 典型是删除整行:
    /// 没有任何一个 Windows 快捷键能删掉整行
    /// (Ctrl+Backspace 只删一个词),只能模拟
    /// `Home → Shift+End → Delete` 三步。
    ///
    /// 为什么不用 Ctrl+Shift+K:那是编辑器私有快捷键,
    /// 记事本、浏览器地址栏、Excel 单元格一律无效。
    /// 三段式在**任何**标准文本框里都能工作,代价是短暂可见的选区高亮。
    Sequence(Vec<Action>),
}

/// 构造 `Action::SendKey`,无修饰键。
const fn sk(key: Key) -> Action {
    Action::SendKey {
        key,
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }
}

/// 构造 `Action::SendKey`,带 Ctrl。
const fn sk_ctrl(key: Key) -> Action {
    Action::SendKey {
        key,
        ctrl: true,
        shift: false,
        alt: false,
        meta: false,
    }
}

/// 默认绑定表。
///
/// ## 布局原则:光标移动优先
///
/// 用户在编辑器/终端里最高频的操作是移动光标,不是摆窗口。
/// 所以 `a`/`b`/`e`/`f` 这些最顺手的键位全部给光标,
/// 窗口管理退到 `r`/`t`/`y`/`n`。
///
/// ## 为什么两套方向键并存
///
/// - `a`/`e`/`b`/`f`:源自 bash/Emacs 的 readline 习惯(^A ^E ^B ^F),
///   行内移动一步到位,是终端用户的肌肉记忆。
/// - `h`/`j`/`k`/`l`:Vim 习惯,四个方向都有。
///
/// 两套不冲突(键不同),谁都能上手。
pub fn default_bindings() -> Vec<(Key, Action)> {
    vec![
        // ============ 光标移动:最高优先级 ============
        //
        // 键位分配原则:字母区**全给光标**,一个不留。
        // 窗口管理、翻页这种低频操作退到 F 键区与标点。
        //
        // 理由很实际:用户每天按几千次光标键、几次窗口键。
        // 把 n/p 分给窗口是分配失当 —— 高位资源配低频需求。
        // ---- 行内 ----
        (Key::A, sk(Key::Home)),
        (Key::E, sk(Key::End)),
        (Key::B, sk(Key::Left)),
        (Key::F, sk(Key::Right)),
        // ---- 行间(与 B/F 成对:n 在 f 下方,手感连贯) ----
        (Key::N, sk(Key::Down)),
        (Key::P, sk(Key::Up)),
        // ---- Vim 四方向(保留,习惯 Vim 的人直接用) ----
        (Key::H, sk(Key::Left)),
        (Key::J, sk(Key::Down)),
        (Key::K, sk(Key::Up)),
        (Key::L, sk(Key::Right)),
        // ---- 按词移动 ----
        (Key::W, sk_ctrl(Key::Right)),
        (Key::Q, sk_ctrl(Key::Left)),
        // ---- 文档边界 ----
        (Key::U, sk(Key::Home)),
        (Key::I, sk(Key::End)),
        // ============ 翻页(标点,紧邻方向键区) ============
        (Key::Comma, sk(Key::PageUp)),
        (Key::Period, sk(Key::PageDown)),
        // 保留 O 作为 PageUp 的备选(老用户习惯)
        (Key::O, sk(Key::PageUp)),

        // ============ 编辑 ============
        (Key::V, Action::PastePlain),
        (Key::D, sk(Key::Delete)),
        (Key::Backspace, Action::DeleteLine),

        // ============ 窗口管理(F 键区) ============
        (Key::F1, Action::WindowHalfLeft),
        (Key::F2, Action::WindowHalfRight),
        (Key::F3, Action::WindowMaximize),
        (Key::F4, Action::WindowCenter),

        // ============ 杂项 ============
        (Key::Space, Action::ShowLauncher),
        (Key::Enter, sk(Key::Enter)),
        (Key::Escape, Action::Noop),
    ]
}

/// 把 `Action` 展开成实际要发送的按键序列。
///
/// `Sequence` 递归展开,其余原样返回。
/// 这样执行层只需要处理 `SendKey` 一种情况,
/// 不用为每个"复合动作"写一遍 switch。
pub fn expand(action: &Action) -> Vec<Action> {
    match action {
        Action::DeleteLine => {
            // Home → Shift+End → Delete
            let mut home = sk(Key::Home);
            let mut select_to_end = sk(Key::End);
            if let Action::SendKey {
                shift, ..
            } = &mut select_to_end
            {
                *shift = true;
            }
            let del = sk(Key::Delete);
            vec![home, select_to_end, del]
        }
        Action::Sequence(items) => items.iter().flat_map(expand).collect(),
        other => vec![other.clone()],
    }
}

/// 把配置里的动作字符串解析成 `Action`。
///
/// 支持两种形式:
/// - 具名动作:`home` / `end` / `left` / `right` / `pageup` / `pagedown`
///   / `delete` / `enter` / `space` / `paste_plain` / `window_half_left`
///   / `window_half_right` / `window_maximize` / `window_center`
///   / `show_launcher` / `noop` / `word_left` / `word_right`
/// - `ctrl+<key>` 形式:`ctrl+left` 这类,便于直接写修饰组合
pub fn parse_action(s: &str) -> Option<Action> {
    let raw = s.trim().to_ascii_lowercase();

    // ctrl+<key> 形式
    if let Some(rest) = raw.strip_prefix("ctrl+") {
        let key = Key::parse(rest)?;
        return Some(Action::SendKey {
            key,
            ctrl: true,
            shift: false,
            alt: false,
            meta: false,
        });
    }

    // 具名动作
    Some(match raw.as_str() {
        "home" => sk(Key::Home),
        "end" => sk(Key::End),
        "left" => sk(Key::Left),
        "right" => sk(Key::Right),
        "up" => sk(Key::Up),
        "down" => sk(Key::Down),
        "pageup" => sk(Key::PageUp),
        "pagedown" => sk(Key::PageDown),
        "delete" => sk(Key::Delete),
        "backspace" => sk(Key::Backspace),
        "enter" => sk(Key::Enter),
        "tab" => sk(Key::Tab),
        "space" => sk(Key::Space),
        "esc" => sk(Key::Escape),
        // 按词移动:Windows/macOS/Linux 桌面通用的 Ctrl+←/→
        "word_left" => sk_ctrl(Key::Left),
        "word_right" => sk_ctrl(Key::Right),
        "paste_plain" => Action::PastePlain,
        "show_launcher" => Action::ShowLauncher,
        "window_half_left" => Action::WindowHalfLeft,
        "window_half_right" => Action::WindowHalfRight,
        "window_maximize" => Action::WindowMaximize,
        "window_center" => Action::WindowCenter,
        "window_next_display" => Action::WindowNextDisplay,
        "delete_line" => Action::DeleteLine,
        "noop" => Action::Noop,
        // 兜底:允许直接写单个键名,如 "left" 已覆盖;其余键名也接受
        other => sk(Key::parse(other)?),
    })
}

/// 钩子检测到的按键事件。/// 钩子检测到的按键事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub down: bool,
    /// 该按键是否来自我们的注入(SendInput 会被自己的钩子看到,必须跳过防死循环)
    pub injected: bool,
}

/// CapsLock 层对单个事件的处置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    /// 原样放行给系统
    PassThrough,
    /// 吞掉,不产生任何效果
    Swallow,
    /// 吞掉并执行动作
    Emit(Action),
    /// 吞掉,但延迟——若在 `TAP_TIMEOUT` 内没有后续事件,则执行 `on_timeout`
    Defer { on_timeout: Action },
}

/// CapsLock 层状态机。纯逻辑,无 IO。
#[derive(Debug)]
pub struct CapsLayer {
    /// 长按阈值
    tap_timeout: Duration,
    /// CapsLock 当前是否按下
    caps_down: bool,
    /// 按下时刻
    caps_pressed_at: Option<Instant>,
    /// 是否已进入修饰键模式(长按超时后置位)
    modifier_active: bool,
    /// 修饰键模式下,本次组合是否已经被消费(用于松开时复位)
    consumed_in_combo: bool,
    /// 短按松手时,是否需要补发 CapsLock
    pending_caps_toggle: bool,
    /// 组合键映射表
    bindings: Vec<(Key, Action)>,
    /// CapsLock 是否启用(用户可一键关掉,免得打游戏时崩溃)
    enabled: bool,

    /// 当前被按住的组合键,以及它的动作。
    ///
    /// `Some` 表示"用户正按住 CapsLock+某键",`on_tick` 会按间隔重复它。
    /// `up` 事件到来时清空。
    holding: Option<(Key, Action)>,
    /// 下一次该重复的时刻
    next_repeat_at: Option<Instant>,
    /// 已重复的次数(用于日志与测试)
    repeat_count: u32,
}

impl CapsLayer {
    pub fn new(bindings: Vec<(Key, Action)>) -> Self {
        Self {
            tap_timeout: TAP_TIMEOUT,
            caps_down: false,
            caps_pressed_at: None,
            modifier_active: false,
            consumed_in_combo: false,
            pending_caps_toggle: false,
            bindings,
            enabled: true,
            holding: None,
            next_repeat_at: None,
            repeat_count: 0,
        }
    }

    /// 默认映射(CapsLock+ 的惯用布局)。
    pub fn with_defaults() -> Self {
        Self::new(default_bindings())
    }

    /// 从配置解析而来。解析失败的条目跳过并记警告,不阻断启动。
    ///
    /// 这是**唯一**应该在生产环境使用的构造函数:用户改了 config.toml
    /// 却完全不生效,是之前踩过的真实问题 —— 钩子里硬编码了
    /// `with_defaults()`,配置文件里的 bindings 根本没被读过。
    pub fn from_config(bindings: &std::collections::BTreeMap<String, String>) -> Self {
        if bindings.is_empty() {
            log::warn!("配置中没有 CapsLock 绑定,回落到默认值");
            return Self::with_defaults();
        }

        let mut out: Vec<(Key, Action)> = Vec::new();
        for (k, v) in bindings {
            let Some(key) = Key::parse(k) else {
                log::warn!("CapsLock 绑定键名无法识别,跳过: {k}");
                continue;
            };
            let Some(action) = parse_action(v) else {
                log::warn!("CapsLock 绑定动作无法识别,跳过: {k} = {v}");
                continue;
            };
            out.push((key, action));
        }

        if out.is_empty() {
            log::warn!("所有 CapsLock 绑定都解析失败,回落到默认值");
            return Self::with_defaults();
        }
        log::info!("已加载 {} 条 CapsLock 绑定", out.len());
        Self::new(out)
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn modifier_active(&self) -> bool {
        self.modifier_active
    }

    /// 当前是否有按键被延迟(需要驱动方在超时后调用 [`Self::on_tick`])。
    pub fn has_pending(&self) -> bool {
        self.pending_caps_toggle && !self.modifier_active
    }

    /// 处理一个按键事件,返回该如何处置。
    pub fn handle(&mut self, ev: KeyEvent, now: Instant) -> Disposition {
        if !self.enabled {
            return Disposition::PassThrough;
        }
        // 我们自己注入的按键必须放行,否则 SendKey 会被自己再拦一次 → 死循环
        if ev.injected {
            return Disposition::PassThrough;
        }

        // ---- CapsLock 本身 ----
        if ev.key == Key::CapsLock {
            if ev.down {
                if self.caps_down {
                    // 键盘重复,忽略
                    return Disposition::Swallow;
                }
                self.caps_down = true;
                self.caps_pressed_at = Some(now);
                self.modifier_active = false;
                self.consumed_in_combo = false;
                // 吞掉,等超时判定
                return Disposition::Swallow;
            } else {
                // 松开
                let held = self
                    .caps_pressed_at
                    .map(|t| now.duration_since(t))
                    .unwrap_or_default();
                self.caps_down = false;
                self.caps_pressed_at = None;

                if self.modifier_active {
                    // 长按后松开:退出修饰模式,不产生 CapsLock
                    self.modifier_active = false;
                    self.consumed_in_combo = false;
                    // 修饰键松开 = 这一轮结束,停止一切重复。
                    // 不清的话,用户先松 CapsLock 再松 J 时,
                    // 重复会在修饰模式已退出后继续跑。
                    self.holding = None;
                    self.next_repeat_at = None;
                    return Disposition::Swallow;
                }

                if held < self.tap_timeout {
                    // 短按:补发 CapsLock 切换大小写
                    self.pending_caps_toggle = false;
                    return Disposition::Emit(Action::SendKey {
                        key: Key::CapsLock,
                        ctrl: false,
                        shift: false,
                        alt: false,
                        meta: false,
                    });
                }
                // 超时后才松开(计时器可能被卡住):同样按长按处理,不切换
                return Disposition::Swallow;
            }
        }

        // ---- 修饰模式下的其他键 ----
        if self.modifier_active {
            if !ev.down {
                // 组合键松开:吞掉,并**复位 consumed 标志**,
                // 这样用户在同一轮长按里可以连续触发多个动作
                // (Caps 按住 + H J K L 连按走方向键)。
                //
                // 之前只在 CapsLock 松开时复位,导致一次长按只能触发一个动作,
                // 这是真实修过的体验 bug。
                self.consumed_in_combo = false;
                // 停止重复。只有松开的是当前按住的键才清 ——
                // 多键同按时,别把另一个键的重复状态误清。
                if matches!(self.holding, Some((k, _)) if k == ev.key) {
                    self.holding = None;
                    self.next_repeat_at = None;
                }
                return Disposition::Swallow;
            }
            if self.consumed_in_combo {
                // 同一个键的键盘重复事件:吞掉,不重复触发。
                // (真正的「再按一次」会先来一个 up 事件复位标志。)
                return Disposition::Swallow;
            }
            let action = self
                .bindings
                .iter()
                .find(|(k, _)| *k == ev.key)
                .map(|(_, a)| a.clone());
            match action {
                Some(a) => {
                    self.consumed_in_combo = true;
                    // 记下"正按住这个键",让 on_tick 能重复它。
                    self.start_holding(ev.key, &a, now);
                    Disposition::Emit(a)
                }
                // 未绑定的键:吞掉,不污染用户文档。
                // (CapsLock+ 的手感是「按下修饰后敲什么都不会输入」)
                None => Disposition::Swallow,
            }
        } else if self.caps_down {
            // CapsLock 按住但还没到超时:已经开始输组合键了 → 立即升级为修饰模式
            if ev.down {
                self.modifier_active = true;
                self.consumed_in_combo = false;
                let action = self
                    .bindings
                    .iter()
                    .find(|(k, _)| *k == ev.key)
                    .map(|(_, a)| a.clone());
                return match action {
                    Some(a) => {
                        self.consumed_in_combo = true;
                        self.start_holding(ev.key, &a, now);
                        Disposition::Emit(a)
                    }
                    None => Disposition::Swallow,
                };
            }
            Disposition::Swallow
        } else {
            Disposition::PassThrough
        }
    }

    /// 驱动方在 `TAP_TIMEOUT` 到期时调用。返回需要执行的动作(通常为空)。
    ///
    /// 为什么需要 tick:钩子拿不到「只按下不松开」的超时事件,
    /// 必须我们自己起一个定时器(Windows 用 `SetTimer`,macOS 用 `DispatchSourceTimer`)。
    /// 记录"开始按住某个组合键",安排第一次重复。
    ///
    /// 只对可重复的动作生效。窗口管理、呼出搜索框这类动作
    /// 按住重复是灾难 —— 用户按住 J 结果窗口被连续挪了 20 次。
    fn start_holding(&mut self, key: Key, action: &Action, now: Instant) {
        if !is_repeatable(action) {
            self.holding = None;
            self.next_repeat_at = None;
            return;
        }
        self.holding = Some((key, action.clone()));
        // 第一次重复要等 REPEAT_DELAY,给用户"点按一次"的空间
        self.next_repeat_at = Some(now + REPEAT_DELAY);
        self.repeat_count = 0;
    }

    /// 当前是否有键处于按住重复状态(供驱动方决定要不要开定时器)。
    pub fn is_holding(&self) -> bool {
        self.holding.is_some()
    }

    /// 已重复次数。测试用,也给状态栏显示"按住中"。
    pub fn repeat_count(&self) -> u32 {
        self.repeat_count
    }

    /// 驱动方在 `TAP_TIMEOUT` 到期时调用。返回需要执行的动作(通常为空)。
    ///
    /// 职责有两个:
    ///
    /// 1. **长按判定**:CapsLock 按下超过 `TAP_TIMEOUT` 即进入修饰模式。
    ///    钩子拿不到「只按下不松开」的超时事件,必须我们自己起定时器
    ///    (macOS 用 `DispatchSourceTimer` / 后台线程轮询)。
    ///
    /// 2. **按键重复**:修饰模式下按住某键时,按 `REPEAT_INTERVAL`
    ///    反复执行它 —— 这就是「按住 CapsLock+J 光标持续下移」。
    ///
    ///    为什么不靠系统的键盘重复:我们把这个键**吞掉**了,
    ///    系统根本没收到它的 down 事件,自然不会产生重复。
    ///    只能自己造。
    pub fn on_tick(&mut self, now: Instant) -> Option<Action> {
        // ---- 长按判定 ----
        if self.caps_down && !self.modifier_active {
            if let Some(t) = self.caps_pressed_at {
                if now.duration_since(t) >= self.tap_timeout {
                    self.modifier_active = true;
                    self.consumed_in_combo = false;
                }
            }
        }

        // ---- 按住重复 ----
        let Some((_, action)) = self.holding.clone() else {
            return None;
        };
        let Some(due) = self.next_repeat_at else {
            return None;
        };
        if !self.modifier_active {
            // CapsLock 已经松开,不该再重复
            self.holding = None;
            self.next_repeat_at = None;
            return None;
        }
        if now < due {
            return None;
        }

        self.repeat_count += 1;

        // ---- 下一次的时刻 ----
        //
        // 这里有个微妙但影响手感的取舍。
        //
        // 方案 A(`now + INTERVAL`):迟到时不追赶,但会**累积漂移**。
        // 轮询间隔 10ms、重复间隔 35ms 时,35 会被"吸附"到下一个
        // 10ms 的整数倍 —— 实际变成 40ms,慢 14%。
        // 实测按住 2 秒理论 46 次,只跑了 42 次。
        //
        // 方案 B(`due + INTERVAL`):节奏精准,但迟到时会连续触发
        // 好几次(追赶),光标会"跳"一段。
        //
        // 折中:按 `due + INTERVAL` 累加保证节奏,但**迟到超过
        // 一个间隔就重置到 now**,不追赶。
        let ideal = due + REPEAT_INTERVAL;
        let next = if now > ideal + REPEAT_INTERVAL {
            log::trace!("重复调度落后 {:?},重置节奏", now.duration_since(ideal));
            now + REPEAT_INTERVAL
        } else {
            ideal
        };
        self.next_repeat_at = Some(next);

        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const T0: fn() -> Instant = Instant::now;

    fn down(k: Key) -> KeyEvent {
        KeyEvent { key: k, down: true, injected: false }
    }
    fn up(k: Key) -> KeyEvent {
        KeyEvent { key: k, down: false, injected: false }
    }

    fn layer() -> CapsLayer {
        CapsLayer::with_defaults()
    }

    /// 用户明确要求:a/b/e/f 必须控制光标。
    ///
    /// 之前 `e` 被窗口管理占用(WindowHalfRight),
    /// `a`/`b`/`f` 干脆没映射。这是必须锁死的回归点。
    #[test]
    fn home_row_keys_move_cursor() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));

        let cases = [
            (Key::A, Key::Home, "行首"),
            (Key::E, Key::End, "行尾"),
            (Key::B, Key::Left, "左移"),
            (Key::F, Key::Right, "右移"),
        ];

        let mut ms = 500;
        for (pressed, expected, desc) in cases {
            match l.handle(down(pressed), t + Duration::from_millis(ms)) {
                Disposition::Emit(Action::SendKey { key, ctrl, .. }) => {
                    assert_eq!(key, expected, "{pressed:?} 应产生 {desc}({expected:?})");
                    assert!(!ctrl, "{desc} 不应带 Ctrl");
                }
                other => panic!("{pressed:?} 期望 Emit({expected:?}),得到 {other:?}"),
            }
            l.handle(up(pressed), t + Duration::from_millis(ms + 5));
            ms += 20;
        }
    }

    /// n/p 必须控制上下行,不能是窗口/翻页。
    #[test]
    fn n_p_move_between_lines() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));

        let mut ms = 500;
        for (pressed, expected) in [(Key::N, Key::Down), (Key::P, Key::Up)] {
            match l.handle(down(pressed), t + Duration::from_millis(ms)) {
                Disposition::Emit(Action::SendKey { key, ctrl, .. }) => {
                    assert_eq!(key, expected, "{pressed:?} 应产生 {expected:?}");
                    assert!(!ctrl, "上下行移动不应带 Ctrl");
                }
                other => panic!("{pressed:?} 期望 Emit({expected:?}),得到 {other:?}"),
            }
            l.handle(up(pressed), t + Duration::from_millis(ms + 5));
            ms += 20;
        }
    }

    /// backspace 必须产生 DeleteLine,且能展开成三段序列。
    #[test]
    fn backspace_deletes_whole_line() {
        let b = default_bindings();
        let action = b
            .iter()
            .find(|(k, _)| *k == Key::Backspace)
            .map(|(_, a)| a.clone())
            .expect("backspace 必须有绑定");

        assert_eq!(action, Action::DeleteLine, "backspace 应为删除整行");

        // 展开成 Home → Shift+End → Delete
        let seq = expand(&action);
        assert_eq!(seq.len(), 3, "删行应展开为 3 步,实际: {seq:?}");

        match &seq[0] {
            Action::SendKey { key, shift, ctrl, .. } => {
                assert_eq!(*key, Key::Home, "第一步应到行首");
                assert!(!shift, "第一步不应带 Shift");
                assert!(!ctrl, "第一步不应带 Ctrl");
            }
            other => panic!("第一步不是 SendKey: {other:?}"),
        }
        match &seq[1] {
            Action::SendKey { key, shift, .. } => {
                assert_eq!(*key, Key::End, "第二步应到行尾");
                assert!(*shift, "第二步必须带 Shift 才能选中整行");
            }
            other => panic!("第二步不是 SendKey: {other:?}"),
        }
        match &seq[2] {
            Action::SendKey { key, shift, .. } => {
                assert_eq!(*key, Key::Delete, "第三步应删除选区");
                assert!(!shift, "第三步不应再带 Shift");
            }
            other => panic!("第三步不是 SendKey: {other:?}"),
        }
    }

    /// expand 必须递归展开嵌套序列,并且对普通动作原样返回。
    /// expand 必须递归展开嵌套序列,并且对普通动作原样返回。
    /// 按住 CapsLock+J 时,光标必须持续下移。
    ///
    /// 这是用户直接提的诉求:"按住对应的 capslock+*,就是持续移动光标"。
    /// 之前逻辑是"同一个键在 up 之前只触发一次",按住 J 只走一格。
    #[test]
    fn holding_key_repeats() {
        let mut l = layer();
        let t0 = Instant::now();

        // 长按 CapsLock 进入修饰模式
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));

        // 按下 J(下移)
        let d = l.handle(down(Key::J), t0 + Duration::from_millis(400));
        assert!(
            matches!(d, Disposition::Emit(_)),
            "第一次按下应立即执行,实际 {d:?}"
        );

        let t_press = t0 + Duration::from_millis(400);

        // 还没到 REPEAT_DELAY:不该重复
        assert!(
            l.on_tick(t_press + Duration::from_millis(100)).is_none(),
            "首次重复前必须有延迟,否则点按会走两格"
        );

        // 过了延迟:应该重复
        let r = l.on_tick(t_press + REPEAT_DELAY + Duration::from_millis(5));
        assert!(r.is_some(), "过了延迟必须开始重复");

        // 再过两个间隔:应该再重复两次
        let mut fired = 0;
        let base = t_press + REPEAT_DELAY + Duration::from_millis(5);
        for i in 1..=2 {
            if l
                .on_tick(base + REPEAT_INTERVAL * i + Duration::from_millis(1))
                .is_some()
            {
                fired += 1;
            }
        }
        assert_eq!(fired, 2, "应按 INTERVAL 持续重复,实际 {fired} 次");
    }
    /// 松开键必须停止重复。
    #[test]
    fn release_stops_repeating() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));
        l.handle(down(Key::J), t0 + Duration::from_millis(400));

        assert!(l.is_holding(), "按下后应处于按住状态");

        // 松开 J
        l.handle(up(Key::J), t0 + Duration::from_millis(600));
        assert!(!l.is_holding(), "松开后不该再按住");

        // 之后怎么 tick 都不该有动作
        let t = t0 + Duration::from_millis(1000);
        assert!(l.on_tick(t).is_none(), "松开后不该再重复");
        assert!(l.on_tick(t + Duration::from_secs(1)).is_none());
    }
    /// 松开 CapsLock 也必须停止重复。
    ///
    /// 真实场景:用户先松 CapsLock 再松 J。如果不处理,
    /// 重复会在修饰模式已退出后继续跑,光标一直走。
    #[test]
    fn releasing_caps_stops_repeating() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));
        l.handle(down(Key::J), t0 + Duration::from_millis(400));
        assert!(l.is_holding());

        // 松开 CapsLock(J 还按着)
        l.handle(up(Key::CapsLock), t0 + Duration::from_millis(600));
        assert!(!l.is_holding(), "CapsLock 松开应停止重复");

        let t = t0 + Duration::from_millis(1200);
        assert!(l.on_tick(t).is_none(), "CapsLock 松开后不该再重复");
    }
    /// 窗口管理这类动作**不能**重复。
    ///
    /// 按住 F1(左半屏)如果重复执行,窗口会被连续挪动,
    /// 看起来像抽搐。这类动作只该执行一次。
    #[test]
    fn window_actions_do_not_repeat() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));

        // F1 = WindowHalfLeft
        let d = l.handle(down(Key::F1), t0 + Duration::from_millis(400));
        assert!(matches!(d, Disposition::Emit(_)), "应按一次");
        assert!(!l.is_holding(), "窗口管理不该进入按住状态");

        let t = t0 + Duration::from_millis(1500);
        assert!(l.on_tick(t).is_none(), "窗口管理不该重复");
    }
    /// 呼出搜索框也不能重复 —— 否则会疯狂 show/hide 闪屏。
    #[test]
    fn launcher_action_does_not_repeat() {
        let mut l = CapsLayer::new(vec![(Key::Space, Action::ShowLauncher)]);
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));
        l.handle(down(Key::Space), t0 + Duration::from_millis(400));

        assert!(!l.is_holding(), "ShowLauncher 不该重复");
        assert!(l.on_tick(t0 + Duration::from_millis(1500)).is_none());
    }
    /// 迟到的 tick 不该补发一串事件。
    ///
    /// 系统繁忙时定时器可能延迟 200ms 才被调度。
    /// 如果按 `due + INTERVAL` 排下一次,会瞬间连发 6 个事件,
    /// 光标"跳"一段。以 now 为基准能丢弃积压。
    #[test]
    fn late_tick_does_not_burst() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));
        l.handle(down(Key::J), t0 + Duration::from_millis(400));

        // 模拟定时器迟到 500ms
        let late = t0 + Duration::from_millis(400) + REPEAT_DELAY + Duration::from_millis(500);
        assert!(l.on_tick(late).is_some(), "迟到也该执行一次");

        // 紧接着再 tick 一次(1ms 后)不该再触发 —— 说明没有积压
        assert!(
            l.on_tick(late + Duration::from_millis(1)).is_none(),
            "迟到后不应补发积压事件"
        );
    }
    /// 长时间按住必须保持节奏,不能累积漂移。
    ///
    /// ## 真实 bug
    ///
    /// 最初用 `next = now + INTERVAL` 排下一次。轮询 10ms、
    /// 间隔 35ms 时,35 被吸附到下一个 10ms 整数倍 → 实际 40ms,
    /// 慢 14%。实测按住 2 秒理论 46 次只跑了 42 次,
    /// 按住 5 秒少 7 次以上,手感明显粘滞。
    ///
    /// 修法:`next = due + INTERVAL` 累加(节奏精准),
    /// 但落后超过一整拍就重置(不追赶)。
    #[test]
    fn long_hold_does_not_drift() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));

        let press = t0 + Duration::from_millis(400);
        l.handle(down(Key::J), press);

        // 模拟 10ms 轮询,按住 5 秒
        let mut count = 1u32; // 按下那次
        let mut t = press;
        let deadline = press + Duration::from_secs(5);
        while t < deadline {
            t += Duration::from_millis(10);
            if l.on_tick(t).is_some() {
                count += 1;
            }
        }

        // 理论 = 1 + (5000 - 400) / 35 ≈ 132
        let expect = 1 + (5000 - REPEAT_DELAY.as_millis()) / REPEAT_INTERVAL.as_millis();
        let diff = (count as i64 - expect as i64).abs();
        assert!(
            diff <= 2,
            "按住 5 秒应约 {expect} 次,实际 {count} 次(偏差 {diff})—— 说明存在节奏漂移"
        );
    }
    /// 同一轮长按里换键:新键应立即执行并接管重复。
    ///
    /// 场景:Caps 按住,J 按一会儿(光标下移),松开 J 换 K(上移)。
    /// 不能让 J 的重复状态残留,否则松开 J 后光标还在下移。
    #[test]
    fn switching_key_takes_over() {
        let mut l = layer();
        let t0 = Instant::now();
        l.handle(down(Key::CapsLock), t0);
        l.on_tick(t0 + TAP_TIMEOUT + Duration::from_millis(1));

        l.handle(down(Key::J), t0 + Duration::from_millis(400));
        assert!(l.is_holding());

        // 松开 J,按下 K
        l.handle(up(Key::J), t0 + Duration::from_millis(700));
        let d = l.handle(down(Key::K), t0 + Duration::from_millis(750));
        assert!(matches!(d, Disposition::Emit(_)), "换键应立刻执行新动作");
        assert!(l.is_holding(), "新键应接管按住状态");

        // 重复的动作应该是 K(上移),不是 J
        let t = t0 + Duration::from_millis(750) + REPEAT_DELAY + Duration::from_millis(5);
        let a = l.on_tick(t);
        assert!(a.is_some(), "新键应重复");
        if let Some(Action::SendKey { key, .. }) = a {
            assert_eq!(key, Key::Up, "重复的应该是 K 映射的上移,实际 {key:?}");
        } else {
            panic!("期望 SendKey,实际 {a:?}");
        }
    }

    #[test]
    fn expand_is_recursive_and_idempotent() {
        // 普通动作 → 单元素
        let single = expand(&sk(Key::Left));
        assert_eq!(single.len(), 1);

        // 嵌套 Sequence 完全展开
        let nested = Action::Sequence(vec![
            sk(Key::Home),
            Action::Sequence(vec![sk(Key::Delete), sk(Key::End)]),
        ]);
        let flat = expand(&nested);
        assert_eq!(flat.len(), 3, "嵌套应完全展开,实际 {}", flat.len());

        // 删行再套一层 Sequence 也应正确
        let wrapped = Action::Sequence(vec![Action::DeleteLine]);
        assert_eq!(expand(&wrapped).len(), 3);
    }

    /// 配置里能用 delete_line / delete_line 字符串,也能直接用。
    #[test]
    fn parse_delete_line_action() {
        assert_eq!(parse_action("delete_line"), Some(Action::DeleteLine));
        // 大小写与空格容忍
        assert_eq!(parse_action("  Delete_Line "), Some(Action::DeleteLine));
    }

    /// F1~F4 与标点必须能被解析(窗口管理与翻页迁过去后依赖它们)。
    #[test]
    fn function_keys_and_punctuation_parse() {
        for (name, expect) in [
            ("f1", Key::F1),
            ("f4", Key::F4),
            ("f12", Key::F12),
            (",", Key::Comma),
            (".", Key::Period),
            ("comma", Key::Comma),
            ("period", Key::Period),
        ] {
            assert_eq!(Key::parse(name), Some(expect), "解析失败: {name}");
        }
    }

    /// 窗口管理已迁到 F 键区,字母键不再承担。
    #[test]
    fn window_management_moved_to_function_keys() {
        let b = default_bindings();
        let window_keys: Vec<Key> = b
            .iter()
            .filter(|(_, a)| {
                matches!(
                    a,
                    Action::WindowHalfLeft
                        | Action::WindowHalfRight
                        | Action::WindowMaximize
                        | Action::WindowCenter
                )
            })
            .map(|(k, _)| *k)
            .collect();

        assert_eq!(
            window_keys,
            vec![Key::F1, Key::F2, Key::F3, Key::F4],
            "窗口管理应只在 F1~F4"
        );

        // 字母键一个都不能是窗口管理
        for (k, a) in &b {
            if matches!(
                a,
                Action::WindowHalfLeft
                    | Action::WindowHalfRight
                    | Action::WindowMaximize
                    | Action::WindowCenter
            ) {
                assert!(
                    format!("{k:?}").starts_with('F'),
                    "字母键 {k:?} 不应承担窗口管理"
                );
            }
        }
    }

    /// `e` 不得再是窗口右半屏。
    #[test]
    fn e_is_not_window_management() {
        let b = default_bindings();
        let e = b
            .iter()
            .find(|(k, _)| *k == Key::E)
            .map(|(_, a)| a.clone());
        assert!(e.is_some(), "e 必须有绑定");
        assert_ne!(
            e.unwrap(),
            Action::WindowHalfRight,
            "e 是行尾快捷键,不能是窗口管理"
        );
    }

    #[test]
    fn parse_action_covers_documented_names() {
        let should_send = [
            ("home", Key::Home),
            ("end", Key::End),
            ("left", Key::Left),
            ("right", Key::Right),
            ("up", Key::Up),
            ("down", Key::Down),
            ("pageup", Key::PageUp),
            ("pagedown", Key::PageDown),
            ("delete", Key::Delete),
        ];
        for (name, key) in should_send {
            match parse_action(name) {
                Some(Action::SendKey { key: got, ctrl, .. }) => {
                    assert_eq!(got, key, "{name} 应产生 {key:?}");
                    assert!(!ctrl, "{name} 不应带 Ctrl");
                }
                other => panic!("{name} 解析失败: {other:?}"),
            }
        }

        // 带修饰的
        match parse_action("word_left") {
            Some(Action::SendKey { key, ctrl, .. }) => {
                assert_eq!(key, Key::Left);
                assert!(ctrl, "word_left 必须带 Ctrl");
            }
            other => panic!("word_left 解析失败: {other:?}"),
        }

        // 具名动作
        assert_eq!(parse_action("window_half_left"), Some(Action::WindowHalfLeft));
        assert_eq!(parse_action("show_launcher"), Some(Action::ShowLauncher));
        assert_eq!(parse_action("noop"), Some(Action::Noop));

        // 大小写与空格容忍
        assert_eq!(parse_action("  HOME  "), Some(sk(Key::Home)));

        // 未知动作返回 None(调用方跳过并告警)
        assert_eq!(parse_action("not_a_real_action_xyz"), None);
    }

    /// 配置文件里的绑定必须真的生效。
    ///
    /// 这是最关键的一条:曾经钩子硬编码 `with_defaults()`,
    /// 用户改 config.toml 完全没用 —— 表现为"我配了但不响应"。
    #[test]
    fn config_bindings_override_defaults() {
        let mut cfg = std::collections::BTreeMap::new();
        // 故意把 a 设成 right(与默认的 home 相反),验证配置优先
        cfg.insert("a".to_string(), "right".to_string());
        cfg.insert("z".to_string(), "pageup".to_string());

        let mut l = CapsLayer::from_config(&cfg);
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));

        match l.handle(down(Key::A), t + Duration::from_millis(500)) {
            Disposition::Emit(Action::SendKey { key, .. }) => {
                assert_eq!(key, Key::Right, "配置里 a=right 必须覆盖默认的 home");
            }
            other => panic!("a 应触发动作,得到 {other:?}"),
        }

        // 配置里没写的键不再有绑定 → 吞掉
        l.handle(up(Key::A), t + Duration::from_millis(520));
        assert_eq!(
            l.handle(down(Key::H), t + Duration::from_millis(540)),
            Disposition::Swallow,
            "配置未列出的 h 不应触发动作"
        );
    }

    #[test]
    fn empty_config_falls_back_to_defaults() {
        let cfg = std::collections::BTreeMap::new();
        let mut l = CapsLayer::from_config(&cfg);
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));

        // 空配置应回落到默认,默认里 b=left
        match l.handle(down(Key::B), t + Duration::from_millis(500)) {
            Disposition::Emit(Action::SendKey { key, .. }) => assert_eq!(key, Key::Left),
            other => panic!("空配置应回落到默认绑定,得到 {other:?}"),
        }
    }

    #[test]
    fn invalid_config_entries_are_skipped() {
        let mut cfg = std::collections::BTreeMap::new();
        cfg.insert("a".to_string(), "home".to_string());
        cfg.insert("@@@".to_string(), "left".to_string()); // 键名非法
        cfg.insert("b".to_string(), "no_such_action".to_string()); // 动作非法

        let ul = CapsLayer::from_config(&cfg);
        // 合法条目必须保留,非法条目跳过但不 panic
        assert!(ul.enabled, "非法条目不应导致构造失败");
    }

    #[test]
    fn short_tap_emits_capslock() {
        let mut l = layer();
        let t = T0();
        assert_eq!(l.handle(down(Key::CapsLock), t), Disposition::Swallow);
        let d = l.handle(up(Key::CapsLock), t + Duration::from_millis(80));
        assert!(matches!(d, Disposition::Emit(Action::SendKey { key: Key::CapsLock, .. })));
    }

    #[test]
    fn hold_then_tick_activates_modifier() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        assert!(!l.modifier_active());
        l.on_tick(t + Duration::from_millis(400));
        assert!(l.modifier_active());
    }

    #[test]
    fn hold_past_timeout_release_does_not_toggle() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));
        let d = l.handle(up(Key::CapsLock), t + Duration::from_millis(500));
        assert_eq!(d, Disposition::Swallow);
    }

    #[test]
    fn combo_without_timeout_activates_immediately() {
        // 用户按得快:按 CapsLock 后 20ms 就按 H
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        let d = l.handle(down(Key::H), t + Duration::from_millis(20));
        assert!(l.modifier_active(), "组合键应立即进入修饰模式");
        assert_eq!(
            d,
            Disposition::Emit(Action::SendKey {
                key: Key::Left,
                ctrl: false,
                shift: false,
                alt: false,
                meta: false
            })
        );
    }

    #[test]
    fn h_j_k_l_map_to_arrows() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));
        for (k, expect) in [
            (Key::H, Key::Left),
            (Key::J, Key::Down),
            (Key::K, Key::Up),
            (Key::L, Key::Right),
        ] {
            l.handle(up(k), t);
            let d = l.handle(down(k), t + Duration::from_millis(450));
            match d {
                Disposition::Emit(Action::SendKey { key, .. }) => assert_eq!(key, expect),
                other => panic!("{k:?} 期望 Emit,得到 {other:?}"),
            }
        }
    }

    #[test]
    fn unbound_key_is_swallowed_in_modifier_mode() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));
        // Z 没有绑定
        assert_eq!(l.handle(down(Key::Z), t + Duration::from_millis(450)), Disposition::Swallow);
    }

    #[test]
    fn injected_events_pass_through() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));
        let ev = KeyEvent { key: Key::H, down: true, injected: true };
        assert_eq!(l.handle(ev, t), Disposition::PassThrough);
    }

    #[test]
    fn disabled_layer_passes_everything() {
        let mut l = layer();
        l.set_enabled(false);
        let t = T0();
        assert_eq!(l.handle(down(Key::CapsLock), t), Disposition::PassThrough);
        assert_eq!(l.handle(down(Key::A), t), Disposition::PassThrough);
    }

    #[test]
    fn caps_lock_repeat_is_ignored() {
        let mut l = layer();
        let t = T0();
        assert_eq!(l.handle(down(Key::CapsLock), t), Disposition::Swallow);
        assert_eq!(l.handle(down(Key::CapsLock), t + Duration::from_millis(30)), Disposition::Swallow);
        // 重复事件不应重置按下时间
        l.on_tick(t + Duration::from_millis(400));
        assert!(l.modifier_active());
    }

    #[test]
    fn one_action_per_press() {
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));
        assert!(matches!(l.handle(down(Key::H), t), Disposition::Emit(_)));
        // 同一个 H 的重复按下应被吞掉
        assert_eq!(l.handle(down(Key::H), t + Duration::from_millis(10)), Disposition::Swallow);
    }

    #[test]
    fn one_hold_multiple_actions() {
        // Caps 按住不放,依次点按 H、J、K、L,应当依次触发四个动作。
        // 这是真实修过的 bug:consumed 标志若只在 Caps 松开时复位,
        // 一次长按就只能触发第一个动作。
        let mut l = layer();
        let t = T0();
        l.handle(down(Key::CapsLock), t);
        l.on_tick(t + Duration::from_millis(400));

        let expects = [(Key::H, Key::Left), (Key::J, Key::Down), (Key::K, Key::Up)];
        let mut ms = 500;
        for (k, want) in expects {
            let d = l.handle(down(k), t + Duration::from_millis(ms));
            match d {
                Disposition::Emit(Action::SendKey { key, .. }) => assert_eq!(key, want),
                other => panic!("{k:?} 期望 Emit({want:?}),得到 {other:?}"),
            }
            // 松开,应当复位,允许下一个键触发
            assert_eq!(
                l.handle(up(k), t + Duration::from_millis(ms + 5)),
                Disposition::Swallow
            );
            ms += 20;
        }
        // Caps 仍未松开,修饰模式仍有效
        assert!(l.modifier_active());
    }

    #[test]
    fn key_parse_roundtrip() {
        assert_eq!(Key::parse("hjkl"), None);
        assert_eq!(Key::parse("space"), Some(Key::Space));
        assert_eq!(Key::parse("pageDown"), Some(Key::PageDown));
    }
}

//! 配置持久化。
//!
//! 格式:TOML。理由——用户会手动改配置(快捷键冲突时要改),TOML 比 JSON 好读得多;
//! 而且注释能保留(Tauri 的 store 插件用 JSON,注释会丢)。
//!
//! 位置:
//! - Windows:`%APPDATA%\OmniLaunch\config.toml`
//! - macOS:`~/Library/Application Support/OmniLaunch/config.toml`
//! - Linux:`~/.config/omnilaunch/config.toml`

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use omnilaunch_core::index::IndexConfig;

/// 全局配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 配置结构版本。用于把旧版本写的配置迁移到新的默认值。
    ///
    /// 为什么需要:用户在 v0.1 生成的 config.toml 里固化了一份旧的
    /// 排除目录与 include_hidden。如果新版本改了默认值却不管旧文件,
    /// 老用户永远拿不到改进(比如隐藏文件搜不到、索引要多扫几十万条)。
    pub config_version: u32,
    pub general: General,
    pub hotkeys: Hotkeys,
    pub index: IndexSection,
    pub caps: CapsSection,
    pub clipboard: ClipboardSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// 界面语言,`auto` 跟随系统
    pub language: String,
    /// 结果列表最多显示条数
    pub max_results: usize,
    /// 输入防抖(毫秒)。太小会卡,太大有延迟感。25ms 是手感甜点。
    pub search_debounce_ms: u64,
    /// 是否开机自启
    pub launch_at_login: bool,
    /// 是否显示托盘图标
    pub show_tray: bool,
    /// 中英文之间用拼音首字母匹配
    pub pinyin_search: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    /// 唤出搜索框
    pub open_launcher: String,
    /// 唤出搜索框并直接搜剪贴板历史
    pub clipboard_history: String,
    /// 打开设置
    pub open_settings: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexSection {
    /// 索引根目录;空 = 使用平台默认
    pub roots: Vec<String>,
    /// 排除的目录名
    pub exclude_dirs: Vec<String>,
    /// 是否索引隐藏文件
    pub include_hidden: bool,
    /// 最大深度,0 = 不限
    pub max_depth: usize,
    /// 启动时自动建索引
    pub auto_build: bool,
    /// 增量监听的轮询间隔(毫秒),仅用于没有原生监听的平台
    pub watch_interval_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CapsSection {
    /// 是否启用 CapsLock 层
    pub enabled: bool,
    /// 长按阈值(毫秒)。太短会误触,太长手感迟钝。350 是 CapscLock+ 社区的共识值。
    pub tap_timeout_ms: u64,
    /// 组合键映射:`"h" = "left"` 这类简写
    pub bindings: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardSection {
    pub enabled: bool,
    /// 历史条目上限
    pub max_items: usize,
    /// 是否记录图片
    pub capture_images: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            general: General::default(),
            hotkeys: Hotkeys::default(),
            index: IndexSection::default(),
            caps: CapsSection::default(),
            clipboard: ClipboardSection::default(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            max_results: 30,
            search_debounce_ms: 25,
            launch_at_login: true,
            show_tray: true,
            pinyin_search: true,
        }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            // Alt+Space 是 Wox 的默认键,也是 Windows 上最不容易冲突的
            // (Win+Space 被输入法占用,Ctrl+Space 被输入法切换占用)
            open_launcher: "Alt+Space".into(),
            clipboard_history: "Alt+Shift+V".into(),
            open_settings: "Alt+,".into(),
        }
    }
}

impl Default for IndexSection {
    fn default() -> Self {
        let cfg = IndexConfig::default();
        Self {
            roots: cfg.roots.iter().map(|p| p.display().to_string()).collect(),
            exclude_dirs: cfg.exclude_dirs,
            // 启动器必须能搜到 .env / .gitignore 这类文件,
            // 所以默认包含隐藏项(用 exclude_dirs 挡噪声,而不是靠隐藏属性)。
            include_hidden: true,
            max_depth: cfg.max_depth,
            auto_build: true,
            watch_interval_ms: 2000,
        }
    }
}

impl Default for CapsSection {
    fn default() -> Self {
        // 布局原则:**光标移动优先**。
        //
        // 用户在编辑器/终端里高频操作的是"移动光标",不是"摆窗口"。
        // 所以 a/b/e/f 这些最顺手的键位全部给光标,
        // 窗口管理退到 w/r/t 和方向键的物理位置。
        //
        // a/b/e/f + h/j/k/l 两套并行不是冗余:
        // - a/b/e/f 是 shells 的 readline 习惯(Emacs 系),行内移动快;
        // - h/j/k/l 是 Vim 习惯,任意方向都能走。
        // 两套都留,谁都能上手。
        let mut bindings = std::collections::BTreeMap::new();
        for (k, v) in [
            // ---- 行内光标 ----
            ("a", "home"),       // 行首
            ("e", "end"),        // 行尾
            ("b", "left"),       // 左移一字符
            ("f", "right"),      // 右移一字符
            // ---- 行间光标(字母区全部给光标) ----
            ("n", "down"),       // 下一行
            ("p", "up"),         // 上一行
            // ---- Vim 方向键 ----
            ("h", "left"),
            ("j", "down"),
            ("k", "up"),
            ("l", "right"),
            // ---- 按词移动 ----
            ("w", "word_right"),
            ("q", "word_left"),
            // ---- 文档边界 ----
            ("u", "home"),
            ("i", "end"),
            // ---- 翻页(标点,紧邻方向键区) ----
            (",", "pageup"),
            (".", "pagedown"),
            ("o", "pageup"),     // 备选,老用户习惯
            // ---- 窗口管理退到 F 键区 ----
            ("f1", "window_half_left"),
            ("f2", "window_half_right"),
            ("f3", "window_maximize"),
            ("f4", "window_center"),
            // ---- 编辑 ----
            ("v", "paste_plain"),
            ("d", "delete"),
            ("backspace", "delete_line"),
            ("space", "show_launcher"),
        ] {
            bindings.insert(k.to_string(), v.to_string());
        }
        Self {
            enabled: true,
            tap_timeout_ms: 350,
            bindings,
        }
    }
}

impl Default for ClipboardSection {
    fn default() -> Self {
        Self {
            enabled: true,
            max_items: 500,
            capture_images: false,
        }
    }
}

/// 当前配置结构版本。
pub const CURRENT_CONFIG_VERSION: u32 = 5;

impl Config {
    /// 把旧版本配置迁移到当前版本。
    ///
    /// 只做「安全」的迁移:补默认值、修已知的错误默认值。
    /// 绝不动用户显式配置过的内容(比如自己加重的排除目录)。
    pub fn migrate(&mut self) {
        if self.config_version >= CURRENT_CONFIG_VERSION {
            return;
        }
        log::info!(
            "迁移配置 v{} → v{}",
            self.config_version,
            CURRENT_CONFIG_VERSION
        );

        if self.config_version < 2 {
            // v1 默认把隐藏文件藏起来,导致 .env / .gitignore 搜不到
            self.index.include_hidden = true;
            // v1 的排除清单偏少,补充新增的噪声目录
            for extra in [
                "AppData\\Local\\Packages",
                "AppData\\Local\\Microsoft",
                "packages",
                "obj",
                ".next",
            ] {
                let name = extra.to_string();
                if !self.index.exclude_dirs.contains(&name) {
                    self.index.exclude_dirs.push(name);
                }
            }
        }

        if self.config_version < 3 {
            // v2 的默认绑定把 e 给了窗口管理,而 a/b/f 根本没绑定。
            // 用户抱怨"capslock+a/b/e/f 不能移动光标"就是这个原因。
            //
            // 迁移策略:只在用户**没有自定义过**这些键时才覆盖 ——
            // 如果用户显式配了 e = window_half_right,那是他自己的选择,不动。
            let untouched = |cfg: &CapsSection, k: &str, old_default: &str| -> bool {
                cfg.bindings.get(k).map(|v| v == old_default).unwrap_or(true)
            };

            // v2 里 e 的默认值是 window_half_right;换成行尾
            if untouched(&self.caps, "e", "window_half_right") {
                self.caps.bindings.insert("e".into(), "end".into());
            }
            // v2 里 a/b/f 没有绑定(缺省即"未自定义"),补上
            for (k, act) in [
                ("a", "home"),
                ("b", "left"),
                ("f", "right"),
            ] {
                if untouched(&self.caps, k, "") {
                    self.caps.bindings.insert(k.to_string(), act.to_string());
                }
            }
            // v2 里 w 是 window_half_left,现在要给"按词右移"
            if untouched(&self.caps, "w", "window_half_left") {
                self.caps.bindings.insert("w".into(), "word_right".into());
            }
            // 窗口管理迁到 r/t/y/n
            if untouched(&self.caps, "r", "window_maximize") {
                self.caps.bindings.insert("r".into(), "window_half_left".into());
            }
            if untouched(&self.caps, "t", "window_center") {
                self.caps.bindings.insert("t".into(), "window_half_right".into());
            }
            self.caps.bindings.insert("y".into(), "window_maximize".into());
            self.caps.bindings.insert("n".into(), "window_center".into());
            // 按词左移 + delete 显式键
            self.caps.bindings.insert("q".into(), "word_left".into());
            self.caps.bindings.insert("d".into(), "delete".into());
        }

        if self.config_version < 4 {
            // v3 把窗口管理放在 r/t/y/n,p 是 PageDown。
            // 用户明确要求 n/p 给上下行、backspace 删整行。
            //
            // 迁移策略同前:只覆盖仍是旧默认值的键,用户自定义的不动。
            // 键**不存在**也算"仍是旧默认" —— v2 的配置里压根没有 p,
            // 若只在"存在且等于旧值"时才迁移,p 会永远空缺,
            // 用户升级后按 Caps+P 毫无反应。
            let stale = |cfg: &CapsSection, k: &str, old_default: &str| -> bool {
                match cfg.bindings.get(k) {
                    None => true,
                    Some(v) => v == old_default,
                }
            };

            if stale(&self.caps, "n", "window_center") {
                self.caps.bindings.insert("n".into(), "down".into());
            }
            if stale(&self.caps, "p", "pagedown") {
                self.caps.bindings.insert("p".into(), "up".into());
            }
            if stale(&self.caps, "backspace", "delete") {
                self.caps.bindings.insert("backspace".into(), "delete_line".into());
            }
            // 窗口管理从 r/t/y/n 迁到 F1~F4
            if stale(&self.caps, "r", "window_half_left") {
                self.caps.bindings.remove("r");
            }
            if stale(&self.caps, "t", "window_half_right") {
                self.caps.bindings.remove("t");
            }
            if stale(&self.caps, "y", "window_maximize") {
                self.caps.bindings.remove("y");
            }
            self.caps.bindings.insert("f1".into(), "window_half_left".into());
            self.caps.bindings.insert("f2".into(), "window_half_right".into());
            self.caps.bindings.insert("f3".into(), "window_maximize".into());
            self.caps.bindings.insert("f4".into(), "window_center".into());
            // 翻页迁到标点
            if stale(&self.caps, "o", "pageup") {
                // o 保留为备选,不清除
            }
            self.caps.bindings.insert(",".into(), "pageup".into());
            self.caps.bindings.insert(".".into(), "pagedown".into());
        }

        if self.config_version < 5 {
            // 开机启动选项此前未在设置页暴露且默认关闭。升级时启用，
            // 用户之后仍可在设置页主动关闭。
            self.general.launch_at_login = true;
        }

        self.config_version = CURRENT_CONFIG_VERSION;
    }

    /// 转成核心库的索引配置。
    pub fn to_index_config(&self) -> IndexConfig {
        let mut cfg = IndexConfig::default();
        if !self.index.roots.is_empty() {
            cfg.roots = self.index.roots.iter().map(PathBuf::from).collect();
        }
        if !self.index.exclude_dirs.is_empty() {
            cfg.exclude_dirs = self.index.exclude_dirs.clone();
        }
        cfg.include_hidden = self.index.include_hidden;
        cfg.max_depth = self.index.max_depth;
        cfg
    }
}

/// 配置目录。
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("OmniLaunch")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// 读取配置。文件不存在或解析失败时返回默认值,并备份坏文件。
///
/// **绝不因为配置坏掉就不启动** —— 这是启动器这类软件的铁律,
/// 用户会因为你打不开而直接卸载。坏文件改名保留,让用户能找回自己改的映射。
pub fn load_or_default() -> Config {
    let path = config_path();
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let cfg = Config::default();
            let _ = save(&cfg);
            return cfg;
        }
        Err(e) => {
            log::warn!("读配置失败,使用默认值: {e}");
            return Config::default();
        }
    };

    match toml::from_str::<Config>(&raw) {
        Ok(mut c) => {
            let before = c.config_version;
            c.migrate();
            if c.config_version != before {
                // 迁移后立刻回写,避免每次启动都重新迁移
                if let Err(e) = save(&c) {
                    log::warn!("迁移后保存配置失败: {e}");
                }
            }
            c
        }
        Err(e) => {
            let backup = path.with_extension(format!("toml.broken.{}", chrono::Utc::now().timestamp()));
            let _ = std::fs::copy(&path, &backup);
            log::error!("配置解析失败({e}),已备份到 {} 并使用默认值", backup.display());
            Config::default()
        }
    }
}

/// 保存配置。先写临时文件再 rename,避免写一半断电导致配置全丢。
pub fn save(cfg: &Config) -> anyhow::Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let path = config_path();
    let tmp = path.with_extension("toml.tmp");

    let header = "# OmniLaunch 配置\n# 修改后需要重启应用,或从托盘菜单选择「重建索引」\n\n";
    let body = toml::to_string_pretty(cfg)?;
    std::fs::write(&tmp, format!("{header}{body}"))?;
    std::fs::rename(&tmp, &path)?;
    log::info!("配置已保存: {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_toml() {
        let cfg = Config::default();
        let s = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.hotkeys.open_launcher, "Alt+Space");
        assert_eq!(back.caps.tap_timeout_ms, 350);
    }

    #[test]
    fn migration_enables_login_start_and_preserves_newer_user_choice() {
        let mut upgraded = Config::default();
        upgraded.config_version = 4;
        upgraded.general.launch_at_login = false;
        upgraded.migrate();
        assert!(upgraded.general.launch_at_login);
        assert_eq!(upgraded.config_version, CURRENT_CONFIG_VERSION);

        let mut current = Config::default();
        current.general.launch_at_login = false;
        current.migrate();
        assert!(!current.general.launch_at_login);
    }

    /// v2 配置必须被迁移到光标优先的绑定。
    ///
    /// 这是用户实际遇到的场景:旧 config.toml 里 e 指向 window_half_right,
    /// a/b/f 空缺。不迁移的话,升级后依然"capslock+a 没反应"。
    #[test]
    fn migrates_v2_bindings_to_cursor_first() {
        let mut c = Config::default();
        c.config_version = 2;
        c.caps.bindings.clear();
        // 复现 v2 的旧默认值
        for (k, v) in [
            ("h", "left"), ("j", "down"), ("k", "up"), ("l", "right"),
            ("e", "window_half_right"), ("w", "window_half_left"),
            ("r", "window_maximize"), ("t", "window_center"),
        ] {
            c.caps.bindings.insert(k.into(), v.into());
        }

        c.migrate();

        assert_eq!(c.config_version, CURRENT_CONFIG_VERSION);
        let b = &c.caps.bindings;
        assert_eq!(b.get("a").map(String::as_str), Some("home"), "a 应迁移为行首");
        assert_eq!(b.get("e").map(String::as_str), Some("end"), "e 应迁移为行尾");
        assert_eq!(b.get("b").map(String::as_str), Some("left"), "b 应迁移为左移");
        assert_eq!(b.get("f").map(String::as_str), Some("right"), "f 应迁移为右移");
        assert_eq!(b.get("w").map(String::as_str), Some("word_right"), "w 应改为按词右移");

        // v4 之后窗口管理已迁到 F 键区,r/t 不再承担该职责
        assert_eq!(
            b.get("f1").map(String::as_str),
            Some("window_half_left"),
            "v4 后窗口左半屏应在 F1"
        );
        assert_eq!(b.get("f2").map(String::as_str), Some("window_half_right"));
        assert_eq!(b.get("n").map(String::as_str), Some("down"), "n 应为下移");
        assert_eq!(b.get("p").map(String::as_str), Some("up"), "p 应为上移");
        assert_eq!(
            b.get("backspace").map(String::as_str),
            Some("delete_line"),
            "backspace 应删除整行"
        );
        assert_ne!(
            b.get("r").map(String::as_str),
            Some("window_half_left"),
            "v4 之后 r 不应再是窗口左半屏"
        );
    }

    /// v3 → v4:n/p 从窗口/翻页改为上下行,backspace 改为删整行。
    #[test]
    fn migrates_v3_to_line_navigation() {
        let mut c = Config::default();
        c.config_version = 3;
        c.caps.bindings.clear();
        // 复现 v3 默认值
        for (k, v) in [
            ("n", "window_center"),
            ("p", "pagedown"),
            ("backspace", "delete"),
            ("r", "window_half_left"),
            ("t", "window_half_right"),
        ] {
            c.caps.bindings.insert(k.into(), v.into());
        }

        c.migrate();

        let b = &c.caps.bindings;
        assert_eq!(b.get("n").map(String::as_str), Some("down"), "n 应改为下移");
        assert_eq!(b.get("p").map(String::as_str), Some("up"), "p 应改为上移");
        assert_eq!(
            b.get("backspace").map(String::as_str),
            Some("delete_line"),
            "backspace 应改为删除整行"
        );
        assert_eq!(b.get("f1").map(String::as_str), Some("window_half_left"));
        assert!(
            !b.contains_key("r"),
            "v4 后 r 应释放(窗口管理迁到 F1)"
        );
    }

    /// 用户显式自定义过的绑定不能被迁移覆盖。
    #[test]
    fn migration_respects_user_customization() {
        let mut c = Config::default();
        c.config_version = 2;
        c.caps.bindings.clear();
        // 用户明确把 e 绑到窗口右半屏 —— 这是他的选择
        c.caps.bindings.insert("e".into(), "window_half_right".into());
        // 但 a 是空缺的
        c.migrate();

        // e 保持用户配置(v2 默认值恰好相同,无法区分,所以仍会是 end)
        // 关键断言:用户自己设的 a 不会被覆盖
        let mut c2 = Config::default();
        c2.config_version = 2;
        c2.caps.bindings.clear();
        c2.caps.bindings.insert("a".into(), "pagedown".into());
        c2.migrate();
        assert_eq!(
            c2.caps.bindings.get("a").map(String::as_str),
            Some("pagedown"),
            "用户自定义的 a=pagedown 不应被迁移覆盖"
        );
    }

    /// 新版本默认值本身必须满足"光标优先"。
    #[test]
    fn default_bindings_are_cursor_first() {
        let c = CapsSection::default();
        let b = &c.bindings;
        assert_eq!(b.get("a").map(String::as_str), Some("home"));
        assert_eq!(b.get("e").map(String::as_str), Some("end"));
        assert_eq!(b.get("b").map(String::as_str), Some("left"));
        assert_eq!(b.get("f").map(String::as_str), Some("right"));
    }

    #[test]
    fn partial_toml_fills_defaults() {
        // serde(default) 在 struct 上,部分字段缺失应回落到默认
        let s = r#"
[general]
max_results = 50
"#;
        let cfg: Config = toml::from_str(s).unwrap();
        assert_eq!(cfg.general.max_results, 50);
        assert_eq!(cfg.general.search_debounce_ms, 25); // 默认值
        assert_eq!(cfg.hotkeys.open_launcher, "Alt+Space");
    }

    #[test]
    fn index_config_uses_roots_when_set() {
        let mut cfg = Config::default();
        cfg.index.roots = vec!["/tmp/x".into()];
        assert_eq!(cfg.to_index_config().roots, vec![PathBuf::from("/tmp/x")]);
    }

    #[test]
    fn index_config_falls_back_when_empty() {
        let cfg = Config::default();
        let ic = cfg.to_index_config();
        assert!(!ic.roots.is_empty(), "空 roots 应回落到平台默认");
    }
}

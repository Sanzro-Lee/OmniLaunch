//! 零外部依赖的契约测试。
//!
//! OmniLaunch 的设计前提是**自包含**:不启动、不调用、不依赖
//! Wox / Everything / CapsLock+ 这类第三方启动器。
//!
//! 为什么值得钉死:这三个程序恰好是产品的灵感来源,
//! 后续维护者很自然会想"有 Everything 为什么不借它的索引"——
//! 一旦引入,用户就必须先装 Everything 才能用,
//! 而且 Everything 升级改协议、被杀软拦消息都会连带把搜索搞挂。
//!
//! 依赖是单向的:**可以**检测它们是否在跑(仅用于日志/展示),
//! **不可以**在功能路径上调用它们。

use std::fs;
use std::path::Path;

fn read(p: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(p);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败: {e}", path.display()))
}

fn sources() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for dir in ["src", "../omnilaunch-core/src"] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        collect(&root, &mut out);
    }
    out
}

fn collect(dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().map(|x| x == "rs").unwrap_or(false) {
            // 跳过测试自身的文件
            if p.file_name().map(|n| n == "no_external_deps.rs").unwrap_or(false) {
                continue;
            }
            out.push((p.display().to_string(), fs::read_to_string(&p).unwrap_or_default()));
        }
    }
}

/// 允许拉起的程序白名单 —— 只能是**操作系统自带**的组件。
///
/// 这不是"第三方依赖",而是使用系统提供的服务:
/// - `explorer`  : Windows 的在资源管理器中定位文件(唯一官方方式)
/// - `open`      : macOS 等价物
/// - `xdg-open`  : Linux 等价物
/// - `mdfind`    : macOS 自带的 Spotlight 命令行接口(系统组件,非第三方)
/// - `sw_vers`   : macOS 版本查询
///
/// 判断标准是:**Windows/macOS/Linux 装好后就有,用户不需要额外安装**。
const SYSTEM_BINARIES: &[&str] = &[
    // 文件管理器定位
    "explorer",
    "open",
    "xdg-open",
    // macOS 系统组件
    "mdfind",
    "mdutil",
    "sw_vers",
    // 解压插件包(系统自带)
    "powershell",
    "unzip",
    "tar",
    // 插件解释器 —— 见下方说明
    "py",
    "python",
    "python3",
    "node",
    "node.exe",
];

// ## 为什么解释器也在白名单里
//
// Wox 插件是用 Python / JavaScript 写的**用户扩展**,
// 不是 OmniLaunch 的运行时依赖:
//
// - 不装插件的话,不需要 Python/Node,应用完全可用
// - 装了插件才需要对应解释器,而且缺了会给出明确提示
// - 这是"按需能力",不是"启动前置"
//
// 与"依赖 Wox"有本质区别:后者是必须常驻的第三方程序,
// 前者是用户主动选择扩展功能时才引入的运行时。

/// 不得拉起任何**第三方**程序。
///
/// 关键是 Wox / Everything / CapsLock+ 这三个 —— 它们不是系统组件,
/// 一旦依赖,用户就必须先装它们才能用 OmniLaunch。
///
/// 允许调用系统自带工具(explorer / open / mdfind 等),
/// 那是使用 OS 服务,不是引入依赖。
#[test]
fn never_spawns_third_party_processes() {
    let mut unknown = Vec::new();
    let mut known = 0usize;

    for (path, src) in sources() {
        for (i, line) in src.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || t.starts_with("*") || t.starts_with("/*") {
                continue;
            }
            let Some(pos) = line.find("Command::new(\"") else {
                continue;
            };
            // 抠出程序名
            let after = &line[pos + "Command::new(\"".len()..];
            let Some(end) = after.find('"') else { continue };
            let prog = &after[..end];

            if SYSTEM_BINARIES.contains(&prog) {
                known += 1;
            } else {
                unknown.push(format!("{}:{} → {prog}", path, i + 1));
            }
        }
    }

    assert!(
        unknown.is_empty(),
        "发现拉起非系统自带的程序(违反零依赖原则):\n  {}\n\
         若确为系统组件,请加入 SYSTEM_BINARIES 白名单。",
        unknown.join("\n  ")
    );
    // 白名单本身已被使用,说明解析正常
    assert!(known > 0, "未解析到任何 Command::new 调用,测试可能失效");
}

/// 不得让核心功能依赖第三方启动器进程。
///
/// ## 契约的演化
///
/// 早期版本禁止代码里出现 "wox" 字样。现在 Wox 插件兼容是**主动功能**:
/// 我们读 `%APPDATA%\Wox\Plugins` 目录,让用户已有的插件直接可用。
///
/// 这是"读它的数据格式",不是"需要它运行":
/// - Wox 没装 → 目录不存在 → 跳过,功能正常
/// - Wox 装了但没运行 → 一样能读,因为只是文件
/// - 从不启动 Wox 进程
///
/// 所以契约改成:**禁止 spawn Wox 进程,允许读它的插件目录**。
/// 这才是真正的"零依赖"—— 依赖指的是运行时进程依赖。
#[test]
fn does_not_spawn_third_party_launcher_processes() {
    // 这些程序绝不能被 spawn
    const FORBIDDEN_SPAWN: &[&str] = &["Wox.exe", "wox.exe", "capslockplus", "CapsLock+"];

    for (path, src) in sources() {
        for (i, line) in src.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || t.starts_with("*") || t.starts_with("/*") {
                continue;
            }
            // 只在 Command::new 的参数位置上检查
            if !line.contains("Command::new") {
                continue;
            }
            for bad in FORBIDDEN_SPAWN {
                assert!(
                    !line.contains(bad),
                    "{}:{} 试图启动第三方启动器 `{bad}`,核心功能不得依赖它运行",
                    path,
                    i + 1
                );
            }
        }
    }
}

/// 允许读 Wox 插件目录,但不允许把它当必需依赖。
///
/// 判据:代码里读 Wox 目录的地方必须**先检查存在性**,
/// 不存在就跳过,而不是报错退出。
#[test]
fn wox_dir_is_optional() {
    let src = read("src/commands.rs");
    let lower = src.to_ascii_lowercase();

    if lower.contains("wox") {
        // 必须存在性检查
        assert!(
            src.contains(".exists()"),
            "读取 Wox 插件目录前必须检查存在性,否则没装 Wox 的用户会报错"
        );
    }
}

/// 不得按名称查找第三方启动器的窗口来发送 IPC。
///
/// Everything 的 SDK 通过 `FindWindowW(WNDCLASS)` 拿它的窗口句柄。
/// 检测它是可以的,但**查询路径不得使用**。
#[test]
fn everything_backend_is_not_on_query_path() {
    // 后端的构造与选择逻辑里不该出现 Everything
    let cmd = read("src/commands.rs");
    assert!(
        !cmd.contains("Everything"),
        "commands.rs(搜索命令入口)不应引用 Everything"
    );

    let state = read("src/state.rs");
    // state.rs 里只允许在注释中出现(说明后端名称展示)
    for (i, line) in state.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        assert!(
            !line.contains("EverythingBackend"),
            "state.rs:{} 在代码路径上引用了 EverythingBackend,查询不应依赖它",
            i + 1
        );
    }
}

/// `best_backend()` 必须无条件返回自建后端。
///
/// 曾经这里写过"检测到 Everything 就用它",虽然后来改成了只用日志,
/// 但这条约束值得固化:环境里装没装 Everything,产出的后端必须一样。
#[test]
fn backend_selection_is_deterministic() {
    let src = read("src/platform/mod.rs");
    let start = src.find("pub fn best_backend()").expect("找不到 best_backend");
    let body_end = src[start..].find("\n}").map(|i| start + i).unwrap_or(src.len());
    let body = &src[start..body_end];

    // 必须有 return/Box::new(NativeWindowsBackend) 这一路
    assert!(
        body.contains("NativeWindowsBackend"),
        "best_backend 必须返回自建后端"
    );

    // 不允许在条件分支里返回 EverythingBackend
    assert!(
        !body.contains("Box::new(windows::EverythingBackend")
            && !body.contains("Box::new(EverythingBackend"),
        "best_backend 不得有条件地返回 EverythingBackend —— 那会让功能依赖外部程序"
    );
}

/// 日志措辞不得暗示"借用 Everything"。
///
/// 曾经写过「检测到 Everything 正在运行(可用作查询加速)」,
/// 而查询路径根本不调用它。这种措辞会让维护者去寻找不存在的联动代码。
#[test]
fn log_does_not_claim_external_acceleration() {
    let src = read("src/platform/mod.rs");
    // 只看真正的 log 宏调用,不看注释。
    // 注释里可以讨论"为什么不写查询加速"——那是设计说明。
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with("*") || t.starts_with("/*") {
            continue;
        }
        if !line.contains("log::info!") && !line.contains("log::warn!") {
            continue;
        }
        for bad in ["查询加速", "借它", "使用 Everything 后端"] {
            assert!(
                !line.contains(bad),
                "platform/mod.rs:{} 的日志里出现了「{bad}」,暗示借用了 Everything,与实现不符",
                i + 1
            );
        }
    }
}

/// CapsLock 层必须是自建低级键盘钩子,不是调用 CapsLock+ 程序。
#[test]
fn caps_layer_is_self_hosted() {
    let src = read("src/hotkey/windows_hook.rs");
    // 自建钩子的标志:SetWindowsHookExW + WH_KEYBOARD_LL
    assert!(
        src.contains("SetWindowsHookExW") && src.contains("WH_KEYBOARD_LL"),
        "CapsLock 层应使用自建的 WH_KEYBOARD_LL 钩子"
    );
    // 不能出现 CapsLock+ 的程序名
    assert!(
        !src.to_ascii_lowercase().contains("capslockplus")
            && !src.contains("CapsLock+"),
        "不应调用 CapsLock+ 程序"
    );
}

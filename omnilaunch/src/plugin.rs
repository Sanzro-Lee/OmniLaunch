//! Wox 插件兼容层。
//!
//! ## Wox 插件长什么样
//!
//! 一个目录,含:
//! - `plugin.json` —— 声明 `ActionKeyword`(触发词)、`Name`、`ExecuteFileName`、`Language`
//! - 一个可执行入口 —— `main.py` / `main.cs` / `main.js` 等
//!
//! ## 调用协议(关键)
//!
//! Wox **不是**用 stdin 流式通信,而是**一次性执行 + 命令行参数传 JSON**:
//!
//! ```text
//! python main.py '{"method":"query","parameters":["关键词"],"proxy":{}}'
//! ```
//!
//! 插件 `print(json.dumps({"result":[...]}))` 到 stdout,进程退出。
//! 官方 `wox.py` 的 `__init__` 就是这么做的 —— 读 `sys.argv[1]`,反射调用
//! `query()`,打印结果。
//!
//! 这意味着兼容层不需要维护常驻进程,也不需要处理长连接:
//! **一次查询 = 一次 spawn**。代价是每次几十毫秒启动开销,
//! 但换来的是"插件崩溃不影响主程序"(子进程隔离)。
//!
//! ## 结果格式
//!
//! ```json
//! {"result": [
//!   {"Title": "...", "SubTitle": "...", "IcoPath": "Images/app.ico",
//!    "JsonRPCAction": {"method": "openUrl", "parameters": ["http://..."],
//!                      "dontHideAfterAction": true}}
//! ]}
//! ```
//!
//! `JsonRPCAction.method` 有两种:
//! - **插件自己的方法**(如 `openUrl`)—— 再起一次子进程执行
//! - **Wox 公共 API**(`Wox.ChangeQuery` / `Wox.ShellRun` / `Wox.HideApp` 等)
//!   —— 由我们映射到自己的动作
//!
//! ## 兼容范围
//!
//! 只支持 **Python / JavaScript / 可执行文件** 三类。C# 插件(`.cs`)需要
//! 编译成 DLL 后由 .NET runtime 托管,依赖 Wox 的 `Wox.Plugin.dll`,
//! 当前不兼容 —— 这类插件在列表里标为"不支持"并给出原因,而不是静默失败。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// `plugin.json` 的结构。字段名与 Wox 一致(大小写敏感)。
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Manifest {
    #[serde(rename = "ID", default)]
    pub id: String,
    #[serde(rename = "ActionKeyword", default)]
    pub action_keyword: String,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Description", default)]
    pub description: String,
    #[serde(rename = "Author", default)]
    pub author: String,
    #[serde(rename = "Version", default)]
    pub version: String,
    #[serde(rename = "Language", default)]
    pub language: String,
    #[serde(rename = "Website", default)]
    pub website: String,
    #[serde(rename = "IcoPath", default)]
    pub ico_path: String,
    #[serde(rename = "ExecuteFileName", default)]
    pub execute_file: String,
}

/// 插件运行时类型。
#[derive(Debug, Clone, PartialEq)]
pub enum Runtime {
    Python,
    Node,
    /// 直接执行的二进制(.exe / .sh)
    Native,
    /// 不支持的类型(C#/F#),附带原因
    Unsupported(String),
}

impl Runtime {
    pub fn from_manifest(m: &Manifest) -> Self {
        let lang = m.language.to_ascii_lowercase();
        let file = m.execute_file.to_ascii_lowercase();

        match lang.as_str() {
            "python" | "py" => Runtime::Python,
            "javascript" | "js" | "node" => Runtime::Node,
            "executable" | "exe" | "bash" | "shell" => Runtime::Native,
            "csharp" | "c#" | "fsharp" | "f#" => Runtime::Unsupported(
                "C# 插件需要 Wox.Plugin.dll 托管,当前不兼容。".into(),
            ),
            _ => {
                // Language 缺失时按扩展名猜
                if file.ends_with(".py") {
                    Runtime::Python
                } else if file.ends_with(".js") {
                    Runtime::Node
                } else if file.ends_with(".exe") || file.ends_with(".sh") {
                    Runtime::Native
                } else {
                    Runtime::Unsupported(format!("未知语言 `{}`", m.language))
                }
            }
        }
    }
}

/// 已安装的插件。
#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub runtime: Runtime,
    pub enabled: bool,
}

/// Wox 结果项。
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WoxItem {
    #[serde(rename = "Title", default)]
    pub title: String,
    #[serde(rename = "SubTitle", default)]
    pub subtitle: String,
    #[serde(rename = "IcoPath", default)]
    pub ico_path: String,
    #[serde(rename = "JsonRPCAction", default)]
    pub action: Option<WoxAction>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WoxAction {
    #[serde(rename = "method", default)]
    pub method: String,
    /// Wox 要求参数是数组
    #[serde(rename = "parameters", default)]
    pub parameters: Vec<serde_json::Value>,
    #[serde(rename = "dontHideAfterAction", default)]
    pub dont_hide: bool,
}

#[derive(Debug, Deserialize)]
struct WoxResponse {
    #[serde(default)]
    result: Vec<WoxItem>,
}

/// 插件调用错误。
#[derive(Debug)]
pub enum PluginError {
    /// 插件目录里没有 plugin.json
    NoManifest,
    /// manifest 解析失败
    BadManifest(String),
    /// 这类插件不支持
    Unsupported(String),
    /// 找不到 Python / Node 解释器
    NoInterpreter(String),
    /// 执行超时
    Timeout(u64),
    /// 子进程非零退出
    ExitFailed(i32, String),
    /// 输出不是合法 JSON
    BadOutput(String),
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoManifest => write!(f, "缺少 plugin.json"),
            Self::BadManifest(e) => write!(f, "plugin.json 格式错误: {e}"),
            Self::Unsupported(r) => write!(f, "{r}"),
            Self::NoInterpreter(e) => write!(f, "找不到解释器: {e}"),
            Self::Timeout(ms) => write!(f, "插件执行超时({ms}ms)"),
            Self::ExitFailed(code, msg) => write!(f, "插件退出码 {code}: {msg}"),
            Self::BadOutput(o) => write!(f, "插件输出无法解析: {o}"),
        }
    }
}

/// 把插件的原始 stderr 转成用户能看懂、能行动的一句话。
///
/// ## 为什么要做这个
///
/// 直接把 Python traceback 塞进 UI 是无用的:用户看到的是
/// `Traceback (most recent call last): File "..."` 加上一串栈帧,
/// 真正的信息(缺哪个文件、缺哪个模块)被埋在最下面,而且被截断。
///
/// 实测的真实情况:有道翻译插件没配 `api.json` 时,报的是
/// `FileNotFoundError: [Errno 2] No such file or directory: 'api.json'`,
/// 但用户看到的是"退出码 1: Traceback (most recent call last)..."。
///
/// 这里按常见的失败模式提取关键一行,并给出修复建议。
pub fn diagnose_stderr(stderr: &str, plugin_dir: &std::path::Path) -> String {
    let lower = stderr.to_lowercase();

    // ---- 解释器本身坏了(Xcode 许可 / 安装损坏)----
    //
    // 这条不走"插件写错了"的诊断,因为插件代码一行都没跑到:
    // `/usr/bin/python3` 是 Xcode 的 shim,许可未同意时执行即失败。
    // 用户看到裸的 "退出码 69" 只会以为插件坏了。
    if lower.contains("xcode license")
        || lower.contains("agents, please run 'sudo xcodebuild")
        || lower.contains("you have not agreed")
    {
        return "Python 解释器不可用:系统自带的 /usr/bin/python3 是 Xcode 的命令行工具桩,\
当前 Xcode 许可未同意,执行它直接失败。\n\
做法(二选一):\n\
  1) 运行 `sudo xcodebuild -license accept` 同意许可;\n\
  2) 装一个独立的 Python:`brew install python3` 或 `pip3 install requests`,然后在\
「设置 → 插件」里把解释器指向它,或设置环境变量 OMNILAUNCH_PYTHON。"
            .to_string();
    }

    // 缺配置文件 —— Wox 插件最高频的失败原因
    if lower.contains("filenotfounderror") || lower.contains("no such file") {
        // 提取文件名
        let missing = stderr
            .lines()
            .find(|l| {
                let l = l.to_lowercase();
                l.contains("no such file") || l.contains("filenotfounderror")
            })
            .and_then(|l| {
                // 形如 ...: 'api.json'  或  ...: 'xxx.json'
                let q = l.rfind('\'')?;
                let before = &l[..q];
                let p = before.rfind('\'')?;
                Some(l[p + 1..q].to_string())
            })
            .unwrap_or_default();

        if !missing.is_empty() {
            // 给插件目录里已有的同类文件做提示
            let example = if plugin_dir.join(format!("{missing}.example")).exists() {
                format!(
                    "\n做法:把 `{missing}.example` 复制一份改名为 `{missing}`,填上你自己的配置。"
                )
            } else {
                format!("\n做法:在插件目录里创建 `{missing}`。")
            };
            return format!(
                "缺少配置文件 `{missing}`。{example}\n插件目录: {}",
                plugin_dir.display()
            );
        }
        return format!("插件缺少必需的文件。插件目录: {}", plugin_dir.display());
    }

    // 缺 Python 模块
    if lower.contains("modulenotfounderror") || lower.contains("importerror") {
        let module = stderr
            .lines()
            .find(|l| l.contains("ModuleNotFoundError") || l.contains("ImportError"))
            .and_then(|l| {
                let q = l.rfind('\'')?;
                let before = &l[..q];
                let p = before.rfind('\'')?;
                Some(l[p + 1..q].to_string())
            })
            .unwrap_or_else(|| "未知".into());

        if module == "wox" {
            // 这个我们已经用内置 runtime 解决了,走到这里说明打包缺文件
            return "插件需要 wox.py,但应用内置运行时缺失。请重新安装完整版 OmniLaunch。"
                .into();
        }
        return format!(
            "缺少 Python 模块 `{module}`。\n做法:在该插件目录执行 `pip install {module}`,\
             或装到全局: `python -m pip install {module}`"
        );
    }

    // 语法错误
    if lower.contains("syntaxerror") {
        return "插件代码有语法错误(可能是 Python 2 写的,需要 Python 3)。".into();
    }

    // 权限
    if lower.contains("permission denied") {
        return "没有执行权限。macOS/Linux 下试试 `chmod +x` 插件入口文件。".into();
    }

    // 其他:保留原始信息里最有价值的一行(通常是最后一行)
    let key_line = stderr
        .lines()
        .rev()
        .find(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("File \"") && !t.contains("Traceback")
        })
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| stderr.lines().last().unwrap_or("").trim().to_string());

    if key_line.is_empty() {
        "插件执行失败,没有输出错误信息。".into()
    } else {
        key_line.chars().take(300).collect()
    }
}

/// 扫描插件目录。
///
/// 目录结构(`%APPDATA%\OmniLaunch\plugins\<插件名>\plugin.json`)。
/// 也识别 Wox 自己的 `%APPDATA%\Wox\Plugins\<插件名>\` —— 用户可能
/// 直接把已有插件拷过来,不用重新装。
pub fn scan(plugins_dir: &Path) -> Vec<InstalledPlugin> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(plugins_dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        match load_one(&dir) {
            Ok(p) => out.push(p),
            Err(e) => log::debug!("跳过插件 {}: {e}", dir.display()),
        }
    }
    out.sort_by(|a, b| a.manifest.name.to_lowercase().cmp(&b.manifest.name.to_lowercase()));
    out
}

/// 加载单个插件目录。
pub fn load_one(dir: &Path) -> Result<InstalledPlugin, PluginError> {
    let manifest_path = dir.join("plugin.json");
    if !manifest_path.exists() {
        return Err(PluginError::NoManifest);
    }
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| PluginError::BadManifest(e.to_string()))?;

    // Wox 的 plugin.json 允许尾随逗号和注释(某些插件有),
    // 标准 serde_json 不接受。这里做一次宽松清洗。
    let cleaned = strip_json_noise(&text);
    let manifest: Manifest = serde_json::from_str(&cleaned)
        .map_err(|e| PluginError::BadManifest(e.to_string()))?;

    let runtime = Runtime::from_manifest(&manifest);
    Ok(InstalledPlugin {
        dir: dir.to_path_buf(),
        manifest,
        runtime,
        enabled: true,
    })
}

/// 去掉 JSON 里的注释和尾随逗号。
///
/// 为什么需要:Wox 官方示例的 plugin.json 里经常带 `// 注释`,
/// 而 serde_json 严格拒绝。用户从网上下的插件很可能是这种。
fn strip_json_noise(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }

        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                // 行注释:吃到换行为止
                while let Some(&n) = chars.peek() {
                    if n == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                // 块注释
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }

    // 去掉尾随逗号:`{"a":1,}` → `{"a":1}`
    let mut result = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == ',' {
            // 看后面第一个非空白字符是不是 } 或 ]
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        result.push(chars[i]);
    }
    result
}

/// 执行插件查询。
///
/// 返回 `(items, 耗时毫秒)`。
pub fn query(p: &InstalledPlugin, keyword: &str, timeout_ms: u64) -> Result<Vec<WoxItem>, PluginError> {
    let request = serde_json::json!({
        "method": "query",
        "parameters": [keyword],
        "proxy": {}
    });
    run_rpc(p, &request, timeout_ms)
}

/// 执行插件动作(点击结果后)。
pub fn invoke(p: &InstalledPlugin, action: &WoxAction, timeout_ms: u64) -> Result<Vec<WoxItem>, PluginError> {
    let request = serde_json::json!({
        "method": action.method,
        "parameters": action.parameters,
        "proxy": {}
    });
    run_rpc(p, &request, timeout_ms)
}

fn run_rpc(
    p: &InstalledPlugin,
    request: &serde_json::Value,
    timeout_ms: u64,
) -> Result<Vec<WoxItem>, PluginError> {
    if let Runtime::Unsupported(reason) = &p.runtime {
        return Err(PluginError::Unsupported(reason.clone()));
    }

    // ---- 必须转成绝对路径 ----
    //
    // 下面 spawn 时设了 `current_dir(&p.dir)`,而入口路径是相对该目录解析的。
    // 如果 entry 本身是相对路径(比如插件目录传的是 `.plugin_test/x`),
    // 就会变成 `cur_dir/.plugin_test/x/main.py` —— 双重拼接,文件找不到。
    //
    // 真实报错长这样:
    //   can't open file 'D://...//.plugin_test//test_ydt//.plugin_test//test_ydt//main.py'
    let entry = {
        let raw = p.dir.join(&p.manifest.execute_file);
        if raw.is_absolute() {
            raw
        } else {
            // 相对路径相对**当前工作目录**解析
            std::env::current_dir()
                .map(|cwd| cwd.join(&raw))
                .unwrap_or(raw)
        }
    };
    if !entry.exists() {
        return Err(PluginError::BadManifest(format!(
            "入口文件不存在: {}",
            entry.display()
        )));
    }

    let payload = serde_json::to_string(request)
        .map_err(|e| PluginError::BadOutput(e.to_string()))?;

    // Wox 传的是**单个 argv 参数**(整个 JSON 字符串)
    let (program, args) = match &p.runtime {
        Runtime::Python => (find_python()?, vec![entry.display().to_string(), payload]),
        Runtime::Node => (find_node()?, vec![entry.display().to_string(), payload]),
        Runtime::Native => (entry.display().to_string(), vec![payload]),
        Runtime::Unsupported(r) => return Err(PluginError::Unsupported(r.clone())),
    };

    // 插件报错最难排查的点:不知道宿主到底用了哪个解释器、
    // 哪个脚本路径。这两条日志一次讲清。
    log::debug!("插件执行: {} {:?}  (cwd={})", program, args.first(), p.dir.display());

    let mut cmd = std::process::Command::new(&program);
    cmd.args(&args)
        .current_dir(&p.dir)
        // Wox 插件常在目录里读自己的资源文件,所以 cwd 必须是插件目录
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    // ---- 注入内置的 wox.py ----
    //
    // 绝大多数 Wox 插件**不打包** wox.py(它们的 main.py 第一行是
    // `from wox import Wox`),依赖 Wox 主程序提供的 Python 环境。
    // 用户直接从 GitHub 下插件丢进来会报:
    //     ModuleNotFoundError: No module named 'wox'
    //
    // 解决办法:把内置 runtime 目录加到 PYTHONPATH,插件原样就能跑,
    // 不需要改任何插件代码。
    //
    // 注意:**追加**而非覆盖 —— 用户可能自己配了 PYTHONPATH。
    // ---- macOS:子进程拿不到 PATH ----
    //
    // 双击启动的 .app 由 launchd 拉起,环境变量是个最小集合
    // (PATH 通常只有 /usr/bin:/bin:/usr/sbin:/sbin)。
    // 用户用 Homebrew 装的 python3 在 /opt/homebrew/bin,不在其中。
    //
    // 更麻烦的是:即使我们找到了 /opt/homebrew/bin/python3 并用绝对路径
    // 启动它,插件内部再 spawn 别的程序(如 git、curl)仍然找不到 ——
    // 因为 PATH 没传下去。
    //
    // 所以这里补全 PATH —— 但顺序很关键。
    //
    // ## 顺序必须让父进程的 PATH 优先
    //
    // 之前写的是 `format!("{extra}:{existing}")` —— 固定的 extra 在前面。
    // 而 extra 里有 `/usr/bin`,父进程 PATH 里有 `/opt/anaconda3/bin`。
    // 结果:`python3` 在子进程里先命中 `/usr/bin/python3`(Xcode shim,
    // 退出码 69),而主进程 `find_python` 明明验证过 anaconda 可用。
    //
    // 表现极具迷惑性:同一条命令在本进程里解析到 A,在子进程里解析到 B。
    //
    // 现在改成 **existing 在前、extra 只补缺**:父进程已配置的路径
    // 保序优先,只把父进程没有的目录追加进去(应付 launchd 最小集
    // 那种连 /opt/homebrew/bin 都没有的情况)。
    #[cfg(target_os = "macos")]
    {
        const FALLBACK: &[&str] = &[
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ];
        let existing = std::env::var("PATH").unwrap_or_default();
        let mut parts: Vec<String> = std::env::split_paths(&existing)
            .map(|p| p.display().to_string())
            .collect();

        for f in FALLBACK {
            if !parts.iter().any(|p| p == f) {
                parts.push((*f).to_string());
            }
        }
        cmd.env("PATH", parts.join(":"));
    }

    if matches!(p.runtime, Runtime::Python) {
        if let Some(rt) = runtime_dir() {
            let existing = std::env::var("PYTHONPATH").unwrap_or_default();
            let sep = if cfg!(windows) { ";" } else { ":" };
            let joined = if existing.is_empty() {
                rt.display().to_string()
            } else {
                format!("{}{}{}", rt.display(), sep, existing)
            };
            cmd.env("PYTHONPATH", joined);

            // 顺带设置 UTF-8 输出:Windows 下 Python 默认按 GBK 写 stdout,
            // 插件返回中文会乱码甚至直接 UnicodeEncodeError。
            cmd.env("PYTHONIOENCODING", "utf-8");
            cmd.env("PYTHONUTF8", "1");
        }
    }

    // Windows 下不弹黑框
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| PluginError::NoInterpreter(format!("{program}: {e}")))?;

    // 超时控制:Wox 插件常见问题是网络请求卡住,
    // 没有超时的话整个启动器会挂死。
    let start = std::time::Instant::now();
    let limit = Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|e| PluginError::BadOutput(e.to_string()))?;
                if !status.success() {
                    let raw = String::from_utf8_lossy(&output.stderr);
                    // 先诊断成可读的一句话,再截断。
                    // 直接截 traceback 会把关键信息截在中间。
                    let msg = diagnose_stderr(&raw, &p.dir);
                    log::debug!("插件 {} stderr 原文:\n{raw}", p.manifest.name);
                    return Err(PluginError::ExitFailed(
                        status.code().unwrap_or(-1),
                        msg,
                    ));
                }
                return parse_output(&output.stdout);
            }
            Ok(None) => {
                if start.elapsed() > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PluginError::Timeout(timeout_ms));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(PluginError::BadOutput(e.to_string())),
        }
    }
}

/// 解析插件 stdout。
///
/// 容错要点:
/// - 插件可能先 print 一些调试信息再 print JSON → 逐行找最后一个合法 JSON
/// - 可能输出 `DEBUG:...` (`wox.py` 的 debug 方法) → 跳过
fn parse_output(stdout: &[u8]) -> Result<Vec<WoxItem>, PluginError> {
    let text = String::from_utf8_lossy(stdout);
    let mut last_err = String::new();

    // 从后往前找,取最后一个能解析成功的 JSON
    // (插件可能先打日志再打结果)
    for line in text.lines().rev() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("DEBUG:") || !t.starts_with('{') {
            continue;
        }
        match serde_json::from_str::<WoxResponse>(t) {
            Ok(r) => return Ok(r.result),
            Err(e) => last_err = e.to_string(),
        }
    }

    // 整个输出可能是多行 JSON
    if let Ok(r) = serde_json::from_str::<WoxResponse>(text.trim()) {
        return Ok(r.result);
    }

    Err(PluginError::BadOutput(if last_err.is_empty() {
        text.chars().take(200).collect()
    } else {
        last_err
    }))
}

/// 内置运行时目录(含 `wox.py`)。
///
/// 两种来源:
/// 1. 开发时:`<工程根>/omnilaunch/runtime`
/// 2. 发布后:`<exe 同目录>/runtime`
///
/// 找不到就返回 `None`,插件仍可尝试运行(自己带了 wox.py 的能跑)。
fn runtime_dir() -> Option<std::path::PathBuf> {
    // 发布版。macOS 的 .app 结构特殊:可执行文件在
    // Contents/MacOS/ 下,资源在 Contents/Resources/ 下,
    // 两个位置都要查,否则 macOS 上找不到 wox.py。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in runtime_candidates(dir) {
                if cand.join("wox.py").exists() {
                    return Some(cand);
                }
            }
        }
    }

    // 开发版:源码树里
    let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    if dev.join("wox.py").exists() {
        return Some(dev);
    }

    log::debug!("未找到内置 wox.py,插件需自带");
    None
}

/// 候选 runtime 目录(按优先级)。
fn runtime_candidates(exe_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![exe_dir.join("runtime")];

    #[cfg(target_os = "macos")]
    {
        // OmniLaunch.app/Contents/MacOS/OmniLaunch
        //   → OmniLaunch.app/Contents/Resources/runtime
        if let Some(contents) = exe_dir.parent() {
            v.push(contents.join("Resources").join("runtime"));
        }
    }

    #[cfg(target_os = "linux")]
    {
        // AppImage / 便携包常见布局
        v.push(exe_dir.join("..").join("share").join("omnilaunch").join("runtime"));
    }

    v
}

/// 找 Python 解释器。
///
/// 优先级:环境变量 → Windows 的 `py` 启动器 → `python` → `python3`。
/// `py` 优先是因为 Windows 上 `python` 常被 Microsoft Store 的空壳劫持。
fn find_python() -> Result<String, PluginError> {
    if let Ok(p) = std::env::var("OMNILAUNCH_PYTHON") {
        if Path::new(&p).exists() {
            return Ok(p);
        }
    }

    // 候选顺序按平台不同:
    //
    // - Windows:`py` 启动器优先。Windows 上 `python` 常被
    //   Microsoft Store 的空壳劫持(执行后弹商店),`py` 更可靠。
    // - macOS:`python3` 优先。系统自带的 `python` 早在 Catalina
    //   就被移除,而且没有 `py` 启动器。家酿装的在 /opt/homebrew。
    #[cfg(windows)]
    let candidates: &[&str] = &["py", "python", "python3"];
    #[cfg(not(windows))]
    let candidates: &[&str] = &["python3", "python"];

    // ## 必须返回绝对路径(否则上面那步白做)
    //
    // 这里曾经 `return Ok(cand.to_string())` —— 只返回裸命令名 `"python3"`。
    // 而 `run_rpc` 在 spawn 子进程时会把 PATH **覆盖**成固定前缀:
    //
    //     /opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin
    //
    // 于是虽然在本进程里 `"python3"` 解析到了 `/opt/anaconda3/bin/python3`
    // (launchd 给的 PATH 含 anaconda),到了子进程里却被解析成
    // **`/usr/bin/python3`** —— 那个 Xcode CLI shim,一执行就
    // `退出码 69: You have not agreed to the Xcode license`。
    //
    // 本进程验过的是 A,子进程跑的却是 B,这是最典型的
    // "日志全对、行为全错"。解法:把验证通过的**绝对路径**带出去。
    // 收集所有能跑的候选,而不是"第一个能跑的就用"。
    //
    // 为什么要收全部:第一优先级可能是 WorkBuddy / pyenv 之类
    // 自带的最小 Python,没装 requests。而 Wox 联网插件几乎都
    // `import requests`,用它会报 ModuleNotFoundError ——
    // 比"找不到 Python"更难懂。
    //
    // 所以策略是:能跑的都收下,最后挑一个装了 requests 的;
    // 都没有就退而求其次用第一个能跑的。
    let mut usable: Vec<String> = Vec::new();

    for cand in candidates {
        if let Some(abs) = resolve_abs(cand) {
            if which_in(&abs) {
                log::info!("PATH 中找到可用的 Python: {abs}");
                usable.push(abs);
            }
        }
    }

    // macOS 上还有一种情况:PATH 里没有,但装在常见位置。
    // 双击启动的 .app 拿不到 shell 的 PATH,这是 macOS 的经典坑。
    //
    // ## 为什么 /usr/bin/python3 必须最后、且要真正验一下
    //
    // `/usr/bin/python3` 是 Xcode Command Line Tools 的 shim。
    // Xcode 许可未同意时,执行它直接输出
    //   "You have not agreed to the Xcode license agreements"
    // 并以退出码 69 结束 —— 插件层面看到的就是
    //   `插件 xxx 出错 ... 退出码 69: You have not agreed to the Xcode...`
    // 用户完全猜不到这是 Python 的问题。
    //
    // 所以:候选路径逐个**实际执行 `--version` 验证**(复用 [`which_in`]),
    // 而不是只看 `Path::exists()`。坏的解释器在这一步被淘汰,
    // 继续往下找;全都不行时报出可操作的错误。
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/opt/homebrew/bin/python3",
            "/usr/local/bin/python3",
            // Anaconda / Miniconda:科学计算用户几乎都装了,且自带 requests。
            // 放在 /usr/bin 之前 —— 它至少是能干活的解释器。
            "/opt/anaconda3/bin/python3",
            "/opt/miniconda3/bin/python3",
            "~/anaconda3/bin/python3",
            "~/miniconda3/bin/python3",
            "/usr/bin/python3",
            "/opt/homebrew/bin/python",
            "/usr/local/bin/python",
        ] {
            let expanded = if let Some(rest) = p.strip_prefix("~/") {
                match dirs::home_dir() {
                    Some(h) => h.join(rest).display().to_string(),
                    None => continue,
                }
            } else {
                p.to_string()
            };
            if !Path::new(&expanded).exists() {
                continue;
            }

            // 真正跑一下。之前只看 exists(),于是把 Xcode 的坏 shim
            // 当成了可用解释器 —— 这正是「退出码 69」的根源。
            if which_in(&expanded) {
                log::info!("在固定路径找到可用的 Python: {expanded}");
                usable.push(expanded);
            } else {
                log::warn!(
                    "忽略 {expanded}:`--version` 执行失败\
                    (Xcode 许可未同意 / 安装损坏)"
                );
            }
        }
    }

    // ---- 从可用候选里挑一个 ----
    //
    // 优先装有 requests 的:Wox 联网插件基本都依赖它,
    // 用一个没装的解释器跑,报的是 `ModuleNotFoundError: requests`,
    // 用户很难联想到"解释器选错了"。
    for p in &usable {
        if has_requests(p) {
            log::info!("选中 Python(已装 requests): {p}");
            return Ok(p.clone());
        }
    }
    if let Some(first) = usable.into_iter().next() {
        log::warn!("选中的 Python 未装 requests,联网插件可能报 ModuleNotFoundError: {first}");
        return Ok(first);
    }

    Err(PluginError::NoInterpreter(
        "未找到可用的 Python。装一个并加入 PATH,或设置环境变量 OMNILAUNCH_PYTHON".into(),
    ))
}

fn find_node() -> Result<String, PluginError> {
    if let Ok(p) = std::env::var("OMNILAUNCH_NODE") {
        if Path::new(&p).exists() {
            return Ok(p);
        }
    }
    for cand in ["node", "node.exe"] {
        if which(cand) {
            return Ok(cand.to_string());
        }
    }
    #[cfg(target_os = "macos")]
    {
        // 同上:.app 拿不到 shell PATH
        for p in ["/opt/homebrew/bin/node", "/usr/local/bin/node"] {
            if Path::new(p).exists() {
                return Ok(p.to_string());
            }
        }
    }
    Err(PluginError::NoInterpreter("未找到 Node.js".into()))
}

/// 按**当前进程的 PATH** 把命令名解析成绝对路径。
///
/// 只做路径拼接 + 可执行性检查,**不执行**命令 —— 执行验证由调用方
/// 用 [`which_in`] 做,这样两者的语义不会混淆。
///
/// 为什么不能用 `which` 代替:那个返回 bool,拿不到路径;
/// 而插件子进程的 PATH 会被覆盖,必须把**绝对路径**传过去,
/// 否则本进程验的解释器和子进程实际跑的不是同一份。
fn resolve_abs(cmd: &str) -> Option<String> {
    // 已经是绝对路径就直接用
    if Path::new(cmd).is_absolute() {
        return Some(cmd.to_string());
    }

    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        #[cfg(windows)]
        let cands = {
            let mut v = vec![dir.join(cmd)];
            // Windows 上按 PATHEXT 尝试后缀
            for ext in ["exe", "bat", "cmd"] {
                v.push(dir.join(format!("{cmd}.{ext}")));
            }
            v
        };
        #[cfg(not(windows))]
        let cands = vec![dir.join(cmd)];

        for c in cands {
            if c.is_file() {
                return Some(c.display().to_string());
            }
        }
    }
    None
}

/// 简化版 `which`:执行 `--version` 看是否成功。
///
/// ## 为什么需要超时
///
/// macOS 上有个坑:如果 `python3` 是 Apple 的命令行工具桩(Command Line
/// Tools 未安装),执行它会**弹出一个 GUI 安装对话框**,进程一直挂着不退出。
/// 没有超时的话,这里会把整个插件查询卡死。
///
/// Windows 上的 `python` 被 Microsoft Store 劫持时会弹商店,同理。
fn which(cmd: &str) -> bool {
    probe_version(cmd)
}

/// 按**绝对路径**验证一个解释器能否工作。
///
/// 与 [`which`] 的区别:不查 PATH,直接用给定的路径执行。
/// 用于 `find_python` 的固定路径探测 —— 那些路径必须逐个验,
/// 不能只看文件是否存在(见 `find_python` 里关于 Xcode shim 的说明)。
fn which_in(path: &str) -> bool {
    probe_version(path)
}

/// 探测解释器是否装了 `requests`。
///
/// Wox 的联网插件基本都 `import requests`。选一个没装的解释器,
/// 插件会报 `ModuleNotFoundError: requests` —— 比解释器缺失更难懂。
///
/// 实现:跑一次 `-c "import requests"`,看重定向到 null 后的退出码。
/// 同样要超时,原因见 [`which_in`]。
fn has_requests(python: &str) -> bool {
    let mut c = std::process::Command::new(python);
    c.arg("-c")
        .arg("import requests")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = c.spawn() else {
        return false;
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() > Duration::from_millis(2000) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return false,
        }
    }
}

fn probe_version(cmd: &str) -> bool {
    let mut c = std::process::Command::new(cmd);
    c.arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = c.spawn() else {
        return false;
    };

    // 最多等 1.5 秒。正常 `python --version` 是毫秒级。
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() > Duration::from_millis(1500) {
                    log::debug!("{cmd} --version 超时,可能弹了 GUI 对话框,跳过");
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return false,
        }
    }
}

/// 按触发词索引入口:ActionKeyword → 插件。
///
/// Wox 的 ActionKeyword 支持多个,以 `,` 分隔。
pub fn index_by_keyword(plugins: &[InstalledPlugin]) -> HashMap<String, Vec<usize>> {
    let mut map: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, p) in plugins.iter().enumerate() {
        for kw in p.manifest.action_keyword.split(',') {
            let k = kw.trim().to_ascii_lowercase();
            if !k.is_empty() {
                map.entry(k).or_default().push(i);
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_youdao_plugin() {
        // 真实的有道翻译插件 plugin.json
        let json = r#"{
            "ID":"e3c5fb5002275884d59866bf244ccb17",
            "ActionKeyword":"ydt",
            "Name":"yd_translation",
            "Description":"translation with yd",
            "Author":"junchi",
            "Version":"0.0.3",
            "Language":"python",
            "Website":"https://github.com/wangjunchi",
            "IcoPath": "Images\\app.icon",
            "ExecuteFileName":"main.py"
        }"#;
        let m: Manifest = serde_json::from_str(json).expect("解析失败");
        assert_eq!(m.action_keyword, "ydt");
        assert_eq!(m.name, "yd_translation");
        assert_eq!(m.execute_file, "main.py");
        assert_eq!(Runtime::from_manifest(&m), Runtime::Python);
    }

    #[test]
    fn manifest_tolerates_comments_and_trailing_comma() {
        // 网上插件常见写法
        let json = r#"{
            // 这是注释
            "Name": "test",
            "ActionKeyword": "t",
            "ExecuteFileName": "main.py",
            "Language": "python", /* 块注释 */
        }"#;
        let cleaned = strip_json_noise(json);
        let m: Manifest = serde_json::from_str(&cleaned).expect("清洗后应能解析");
        assert_eq!(m.name, "test");
    }

    #[test]
    fn comment_stripping_preserves_urls() {
        // URL 里的 // 不能被当成注释
        let json = r#"{"Website": "https://github.com/x/y", "Name": "n"}"#;
        let cleaned = strip_json_noise(json);
        assert!(cleaned.contains("https://github.com/x/y"));
        let m: Manifest = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(m.website, "https://github.com/x/y");
    }

    #[test]
    fn multi_keyword_indexed() {
        let plugins = vec![
            InstalledPlugin {
                dir: PathBuf::new(),
                manifest: Manifest {
                    action_keyword: "ydt,trans".into(),
                    name: "翻译".into(),
                    ..Default::default()
                },
                runtime: Runtime::Python,
                enabled: true,
            },
            InstalledPlugin {
                dir: PathBuf::new(),
                manifest: Manifest {
                    action_keyword: "gh".into(),
                    name: "GitHub".into(),
                    ..Default::default()
                },
                runtime: Runtime::Python,
                enabled: true,
            },
        ];
        let idx = index_by_keyword(&plugins);
        assert_eq!(idx.get("ydt").unwrap(), &vec![0]);
        assert_eq!(idx.get("trans").unwrap(), &vec![0]);
        assert_eq!(idx.get("gh").unwrap(), &vec![1]);
        assert!(idx.get("none").is_none());
    }

    #[test]
    fn csharp_is_unsupported_with_reason() {
        let m = Manifest {
            language: "csharp".into(),
            execute_file: "main.cs".into(),
            ..Default::default()
        };
        match Runtime::from_manifest(&m) {
            Runtime::Unsupported(r) => assert!(r.contains("C#")),
            other => panic!("应标记为不支持,实际 {other:?}"),
        }
    }

    #[test]
    fn parses_wox_result_item() {
        let out = br#"{"result":[
            {"Title":"hello","SubTitle":"world","IcoPath":"Images/app.ico",
             "JsonRPCAction":{"method":"openUrl","parameters":["http://x"],"dontHideAfterAction":true}}
        ]}"#;
        let items = parse_output(out).expect("解析失败");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "hello");
        let a = items[0].action.as_ref().unwrap();
        assert_eq!(a.method, "openUrl");
        assert_eq!(a.parameters.len(), 1);
        assert!(a.dont_hide);
    }

    #[test]
    fn skips_debug_lines_before_json() {
        // wox.py 的 debug() 会先 print "DEBUG:xxx" 然后 sys.exit()
        let out = b"DEBUG: hello\n{\"result\":[{\"Title\":\"ok\"}]}";
        let items = parse_output(out).expect("应跳过 DEBUG 行");
        assert_eq!(items[0].title, "ok");
    }

    #[test]
    fn empty_result_is_ok() {
        let items = parse_output(b"{\"result\":[]}").unwrap();
        assert!(items.is_empty());
    }

    /// 缺配置文件时,错误信息必须告诉用户"该做什么"。
    ///
    /// 真实场景:有道插件没 api.json,原始 stderr 是
    /// `FileNotFoundError: ... 'api.json'`,但用户看到的是被截断的
    /// traceback,完全不知道该干什么。
    #[test]
    fn missing_config_error_is_actionable() {
        let stderr = r#"Traceback (most recent call last):
  File "main.py", line 156, in <module>
    f = open("api.json", encoding='utf-8')
FileNotFoundError: [Errno 2] No such file or directory: 'api.json'
"#;
        let dir = std::path::Path::new("/tmp/nonexistent");
        let msg = diagnose_stderr(stderr, dir);

        assert!(msg.contains("api.json"), "必须点名缺哪个文件: {msg}");
        assert!(
            msg.contains("复制") || msg.contains("创建"),
            "必须给出做法: {msg}"
        );
        // 不该把 traceback 原文塞给用户
        assert!(!msg.contains("Traceback"), "不该显示 traceback: {msg}");
    }

    /// 缺 Python 模块时给出 pip 安装命令。
    #[test]
    fn missing_module_suggests_pip() {
        let stderr = "ModuleNotFoundError: No module named 'requests'";
        let msg = diagnose_stderr(stderr, std::path::Path::new("/tmp"));
        assert!(msg.contains("requests"), "{msg}");
        assert!(msg.contains("pip"), "应提示装包: {msg}");
    }

    /// 缺 wox 时指向内置运行时,而不是让用户去 pip install。
    #[test]
    fn missing_wox_points_to_bundled_runtime() {
        let stderr = "ModuleNotFoundError: No module named 'wox'";
        let msg = diagnose_stderr(stderr, std::path::Path::new("/tmp"));
        assert!(
            msg.contains("内置") || msg.contains("重装"),
            "wox 不该让用户 pip install: {msg}"
        );
    }

    /// 无法归类时保留最后一行有价值的信息,不显示栈帧。
    #[test]
    fn unknown_error_keeps_key_line() {
        let stderr = r#"Traceback (most recent call last):
  File "x.py", line 1
ValueError: something went wrong here
"#;
        let msg = diagnose_stderr(stderr, std::path::Path::new("/tmp"));
        assert!(msg.contains("something went wrong"), "{msg}");
        assert!(!msg.contains("Traceback"), "{msg}");
    }

    #[test]
    fn garbage_output_reports_error() {
        let r = parse_output(b"not json at all");
        assert!(matches!(r, Err(PluginError::BadOutput(_))));
    }
}

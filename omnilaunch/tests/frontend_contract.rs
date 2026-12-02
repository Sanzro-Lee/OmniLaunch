//! 前端启动链路的契约测试。
//!
//! 每个断言都对应过一个真实故障:
//! - 顶层解构 `window.__TAURI__.core` → 模块崩溃 → 所有事件监听不注册
//!   → 表现是「标签点不动、Esc 关不掉、整页像死了」
//! - 设置窗口没在 capabilities 里 → invoke 被 ACL 拒绝 → 「点了没反应」
//! - 索引每次启动全量扫描 → 「建立索引建立了很久」

use std::fs;
use std::path::Path;

fn read(p: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(p);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败: {e}", path.display()))
}

/// `withGlobalTauri` 必须为 true。
///
/// 这个 UI 不引打包器,直接靠 `window.__TAURI__` 全局对象调后端。
/// 该开关一旦为 false,Tauri 就不注入这个对象,所有 invoke 恒失败,
/// 但页面照样渲染 —— 表现成「界面在、数据全是 —、点什么都报桥接不可用」。
///
/// 这是真实踩过的坑:配置里写 false,而代码全靠全局对象,
/// 结果整个应用只剩一个空壳。
#[test]
fn global_tauri_enabled_when_ui_uses_it() {
    let cfg = read("../omnilaunch/tauri.conf.json");
    let v: serde_json::Value = serde_json::from_str(&cfg).expect("配置必须是合法 JSON");

    let ui_uses_global = ["../ui/src/launcher.js", "../ui/src/settings.js"]
        .iter()
        .any(|f| read(f).contains("window.__TAURI__"));

    if ui_uses_global {
        assert_eq!(
            v["app"]["withGlobalTauri"], true,
            "UI 依赖 window.__TAURI__,但 withGlobalTauri 不是 true —— 所有后端调用都会失败"
        );
    }
}

/// 前端用的每个命令都必须在后端注册。
///
/// `invoke("xxx")` 打错字或后端漏注册时,Tauri 只会抛一个运行时错误,
/// 编译期完全看不出来。这里做一次对账。
#[test]
fn every_invoked_command_is_registered() {
    let lib = read("../omnilaunch/src/lib.rs");

    // 从 generate_handler![...] 里抠出命令名。
    // 必须按括号配对找结尾:`commands::search` 里的 `[` 会误导简单的 find(']')。
    let start = lib.find("generate_handler![").expect("找不到 generate_handler");
    let open = start + "generate_handler!".len();
    let mut depth = 0usize;
    let mut end = open;
    for (i, ch) in lib[open..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    end = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(end > open, "generate_handler! 括号未闭合");
    let block = &lib[open + 1..end];
    let registered: Vec<String> = block
        .split(',')
        .filter_map(|t| {
            let t = t.trim();
            if t.starts_with("commands::") {
                Some(t.trim_start_matches("commands::").to_string())
            } else {
                None
            }
        })
        .collect();
    assert!(!registered.is_empty(), "未解析到任何已注册命令");

    // 从前端抠出所有 invoke("...")
    let mut invoked: Vec<String> = Vec::new();
    for f in ["../ui/src/launcher.js", "../ui/src/settings.js"] {
        let src = read(f);
        let mut rest = src.as_str();
        while let Some(i) = rest.find("invoke(\"") {
            let after = &rest[i + 8..];
            let Some(j) = after.find('"') else { break };
            let cmd = &after[..j];
            // 跳过 Tauri 插件命令(`plugin:dialog|open` 这类)。
            // 它们由对应插件 crate 注册,不在我们自己的 generate_handler! 里,
            // 检查它们会误报。这些命令是否可用由插件是否在 Cargo.toml 中
            // 启用决定,前端已做了"不可用就降级"的处理。
            if !cmd.is_empty() && !cmd.starts_with("plugin:") {
                invoked.push(cmd.to_string());
            }
            rest = &after[j..];
        }
    }

    for cmd in invoked {
        assert!(
            registered.contains(&cmd),
            "前端调用了 invoke(\"{cmd}\"),但后端 generate_handler! 里没有注册"
        );
    }
}

#[test]
fn no_unguarded_tauri_global_destructuring() {
    // 顶层直接解构是致命的:桥接晚到一步,模块求值抛错,
    // 后面所有 addEventListener 一行都不会执行。
    //
    // 注意:文档注释里会**引用**这个错误写法作为反例,
    // 所以必须剔除注释再判断,否则测试自己会误报。
    for page in ["../ui/src/launcher.js", "../ui/src/settings.js"] {
        let src = read(page);
        let code: String = src
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !(t.starts_with("//") || t.starts_with("/*") || t.starts_with("*"))
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            !code.contains("const { invoke } = window.__TAURI__.core"),
            "{page} 在代码中仍在顶层解构 __TAURI__.core,桥接异常时整页会失去交互"
        );
        assert!(
            !code.contains("const { listen } = window.__TAURI__.event"),
            "{page} 在代码中仍在顶层解构 __TAURI__.event"
        );
        // 必须用安全兜底
        assert!(
            code.contains("window.__TAURI__?.core"),
            "{page} 必须用可选链探测桥接存在性"
        );
    }
}

#[test]
fn capabilities_cover_both_windows() {
    let caps = read("../omnilaunch/capabilities/default.json");
    let v: serde_json::Value = serde_json::from_str(&caps).expect("capabilities 必须是合法 JSON");
    let wins: Vec<&str> = v["windows"]
        .as_array()
        .expect("windows 必须是数组")
        .iter()
        .filter_map(|w| w.as_str())
        .collect();

    // 设置窗口漏授权时,invoke 会被 ACL 静默拒绝,表现为「按钮没反应」
    assert!(wins.contains(&"main"), "缺少 main 窗口授权: {wins:?}");
    assert!(
        wins.contains(&"settings"),
        "缺少 settings 窗口授权,设置页的命令调用会被拒绝: {wins:?}"
    );
}

/// 焦点必须能一次拿到,不能"按两次才正常"。
///
/// 曾经同时监听 `window.blur` 和 `el.q.blur`,两者互相触发形成抖动,
/// 加上 window show() 后 WebView 焦点落地有延迟,导致第一个按键丢失。
#[test]
fn focus_acquired_on_first_show() {
    let src = read("../ui/src/launcher.js");

    // 必须有重试机制
    assert!(
        src.contains("focusRetryTimer") || src.contains("focusInput"),
        "缺少焦点重试"
    );

    // 不能监听 window.blur —— 它会在窗口切换时误触发,和输入框 blur 互踩
    assert!(
        !src.contains("window.addEventListener(\"blur\""),
        "不应监听 window.blur,它会和输入框 blur 互相触发导致焦点抖动"
    );

    // 必须有 visibilitychange 兜底(页面重新可见时立刻补焦点)
    assert!(
        src.contains("visibilitychange"),
        "缺少 visibilitychange 兜底"
    );

    // 必须记录鼠标是否在列表上,避免点击条目时把焦点抢走
    assert!(
        src.contains("pointerOnList"),
        "缺少 pointerOnList 判断,点击结果时焦点会被抢回输入框"
    );
}

/// 结果列表必须有按类型区分的图标。
/// 图标必须能被真正加载:不能从已经被移空的 fragment 里查。
///
/// 真实 bug:`replaceChildren(frag)` 会把 fragment 的子节点移入 DOM,
/// 之后 `frag.querySelectorAll(...)` 返回空列表 ——
/// 图标一个都不会请求,UI 永远是占位符,且没有任何报错。
#[test]
fn icons_loaded_from_dom_not_emptied_fragment() {
    let src = read("../ui/src/launcher.js");

    assert!(
        src.contains("el.results.querySelectorAll(\".glyph[data-path]\")"),
        "必须从 el.results 查询图标节点"
    );
    assert!(
        !src.contains("frag.querySelectorAll(\".glyph"),
        "不能从 frag 查询 —— replaceChildren 之后 fragment 已空"
    );
}

/// 图标提取必须存在,且覆盖图片/视频缩略图。
#[test]
fn thumbnail_extraction_is_implemented() {
    let win = read("../omnilaunch/src/platform/windows_icons.rs");

    // 缩略图优先于类型图标
    assert!(
        win.contains("IShellItemImageFactory") && win.contains("SIIGBF_THUMBNAILONLY"),
        "必须走 IShellItemImageFactory 才能拿到图片/视频的真实缩略图"
    );
    assert!(
        win.contains("SHGetFileInfoW"),
        "必须有类型图标回退路径"
    );

    // COM 初始化是 Shell API 的前置条件
    assert!(
        win.contains("CoInitializeEx"),
        "缺少 COM 初始化,SHCreateItemFromParsingName 会返回 E_INVALIDARG"
    );

    // 路径必须是反斜杠
    assert!(
        win.contains("fn normalize_path"),
        "缺少路径规范化 —— Shell API 不接受正斜杠"
    );

    // 目录不做缩略图
    assert!(
        win.contains("if !p.is_dir()"),
        "目录应跳过缩略图尝试"
    );
}

/// macOS 侧也必须实现图标与缩略图。
#[test]
fn macos_icon_extraction_exists() {
    let mac = read("../omnilaunch/src/platform/macos_icons.rs");

    assert!(
        mac.contains("QLThumbnailGenerator"),
        "macOS 必须用 QuickLook 拿缩略图"
    );
    assert!(
        mac.contains("iconForFile"),
        "macOS 必须有 NSWorkspace 类型图标回退"
    );
    // 目录不该被特殊跳过 —— Finder 会给文件夹生成缩略图
    // (比如带预览内容的文件夹),那也是用户想看的。
    //
    // 真正该有的是"超时兜底":QuickLook 在损坏文件 / 网络卷上
    // 会永久卡住执行器。没有超时,一次搜索就能把图标线程堵死,
    // 之后所有图标都不出来。
    assert!(
        mac.contains("recv_timeout"),
        "macOS 图标提取必须有超时兜底,否则卡死的请求会堵住整个队列"
    );
}

/// PNG 编码必须平台无关(两边共用)。
#[test]
fn png_encoder_is_shared() {
    let png = read("../omnilaunch/src/platform/png.rs");
    assert!(png.contains("pub fn encode"), "缺少共享 PNG 编码");

    // Windows 与 macOS 都必须调用它,不能各写一份
    let win = read("../omnilaunch/src/platform/windows_icons.rs");
    let mac = read("../omnilaunch/src/platform/macos_icons.rs");
    assert!(
        win.contains("crate::platform::png::encode"),
        "Windows 侧应使用共享 PNG 编码"
    );
    assert!(
        mac.contains("crate::platform::png::encode"),
        "macOS 侧应使用共享 PNG 编码"
    );
}

/// 计算器与插件必须真的接进搜索流程。
///
/// 这类功能最容易"写了但没接线":后端实现完整、UI 也有函数,
/// 但 runSearch 里从来没调用,用户永远看不到。
#[test]
fn calc_and_plugin_are_wired_into_search() {
    let src = read("../ui/src/launcher.js");

    // 搜索流程里必须调用 calculate
    assert!(
        src.contains("invoke(\"calculate\""),
        "runSearch 里没有调用 calculate,计算器永远不会显示"
    );

    // 必须调用 query_plugin
    assert!(
        src.contains("invoke(\"query_plugin\""),
        "没有调用 query_plugin"
    );

    // 计算结果必须置顶(拼在文件结果前面)
    assert!(
        src.contains("results = [calc, ...results]"),
        "计算结果必须排在文件结果之前"
    );

    // 点击分派:非文件结果不能走 open_result
    assert!(
        src.contains("r.kind === \"calc\"") && src.contains("r.kind === \"plugin\""),
        "openSelected 必须按 kind 分派,否则计算/插件结果会打开当前目录"
    );
}

/// Wox 插件协议必须是"argv 传 JSON + stdout 读 JSON"。
///
/// 这是 Wox 的真实实现方式(看官方 wox.py:读 sys.argv[1])。
/// 写成 stdin 流式会让所有现有插件失效。
#[test]
fn wox_protocol_is_argv_based() {
    let src = read("../omnilaunch/src/plugin.rs");

    // 请求必须作为一个 argv 参数传
    assert!(
        src.contains("vec![entry.display().to_string(), payload]"),
        "Wox 插件请求必须作为单个命令行参数传入"
    );

    // 必须解析 {"result": [...]}
    assert!(
        src.contains("struct WoxResponse") && src.contains("result"),
        "缺少 Wox 结果结构"
    );

    // 必须有超时(插件常卡在网络请求上)
    assert!(
        src.contains("Timeout") && src.contains("child.kill()"),
        "缺少超时终止,插件卡住会冻住整个启动器"
    );

    // 必须支持 Windows 无窗口启动
    assert!(
        src.contains("CREATE_NO_WINDOW"),
        "缺少 CREATE_NO_WINDOW,每次查询都会闪一个黑框"
    );
}

/// 插件安装路径必须能识别 Wox 自己的目录(零成本兼容)。
#[test]
fn wox_plugin_dir_is_picked_up() {
    let src = read("../omnilaunch/src/commands.rs");
    assert!(
        src.contains("Wox") && src.contains("Plugins"),
        "没有扫描 Wox 的插件目录,用户已有插件无法直接使用"
    );
}

#[test]
fn results_have_typed_icons() {
    let util = read("../ui/src/util.js");
    let launcher = read("../ui/src/launcher.js");
    let css = read("../ui/src/style.css");

    assert!(util.contains("export function fileIcon"), "缺少 fileIcon 函数");
    assert!(
        launcher.contains("fileIcon(r.title, r.is_dir)"),
        "渲染时必须调用 fileIcon"
    );
    assert!(
        launcher.contains("ext-${icon.cls}"),
        "图标必须带类型 class"
    );

    // 每个类别都要有对应样式,否则图标无色
    for cls in [
        "code", "conf", "doc", "sheet", "image", "media", "archive", "exe", "dir",
    ] {
        assert!(
            css.contains(&format!(".glyph.ext-{cls}")),
            "style.css 缺少 .glyph.ext-{cls} 样式"
        );
    }
}

#[test]
fn escape_has_multiple_paths() {
    let src = read("../ui/src/launcher.js");

    // Esc 必须在捕获阶段监听:焦点不在输入框时也能收到
    assert!(
        src.contains("addEventListener(\"keydown\", onKeyDown, true)"),
        "Esc 必须在 window 捕获阶段监听,否则焦点丢失时按键无效"
    );
    assert!(src.contains("case \"Escape\""), "缺少 Escape 处理分支");

    // 必须有焦点重试:窗口 show() 后 WebView 焦点落地有延迟
    assert!(
        src.contains("focusInput"),
        "缺少输入框焦点重试逻辑,窗口可能显示但无法输入"
    );
}

/// 首次呼出不得自己消失。
///
/// 真实的 bug:show_launcher 开头就置 panel_mode=true,
/// 而窗口首次显示时 Windows 会投递 Focused(false)(WebView 还没就绪),
/// 失焦处理器立刻藏窗 → 用户看到"闪一下就没了"。
///
/// 三道防线都必须存在:
/// 1. panel_mode 在抢完焦点之后才置 true;
/// 2. 显示后 600ms 内忽略失焦(WebView 初始化过渡期);
/// 3. 失焦后延迟 350ms 再确认(吃掉远程会话的焦点抖动)。
#[test]
fn launcher_does_not_flash_and_vanish() {
    let lib = read("../omnilaunch/src/lib.rs");

    // 防线 2:过渡期忽略
    assert!(
        lib.contains("since_shown_ms")
            && lib.contains("忽略刚显示时的失焦事件"),
        "缺少启动过渡期保护,首次呼出会闪退"
    );

    // 防线 3:延迟确认
    assert!(
        lib.contains("失焦确认")
            && lib.contains("判定为抖动"),
        "缺少失焦延迟确认,远程会话下窗口会自己消失"
    );

    // panel_mode 必须在 mark_shown 之后、且不早于 set_focus
    let show_fn_start = lib.find("pub fn show_launcher").expect("找不到 show_launcher");
    let show_fn_end = lib[show_fn_start..]
        .find("\n}\n")
        .map(|i| show_fn_start + i)
        .unwrap_or(lib.len());
    let body = &lib[show_fn_start..show_fn_end];

    let focus_pos = body.find("set_focus").expect("show_launcher 里没有 set_focus");
    let panel_pos = body
        .find("set_panel_mode(true)")
        .expect("show_launcher 里没有置 panel_mode");
    assert!(
        panel_pos > focus_pos,
        "panel_mode 必须在 set_focus 之后才置 true,否则首次显示会被当成失焦"
    );
}

/// 热键必须是开关行为:显示中再按一次应收起。
#[test]
fn hotkey_toggles_visibility() {
    let lib = read("../omnilaunch/src/lib.rs");
    let start = lib.find("pub fn show_launcher").expect("找不到 show_launcher");
    let head = &lib[start..(start + 1500).min(lib.len())];

    assert!(
        head.contains("is_visible") && head.contains("is_focused"),
        "show_launcher 必须判断当前可见性与焦点,才能实现开关行为"
    );
    assert!(
        head.contains("hide_launcher(app)") || head.contains("hide_launcher(&app)"),
        "窗口已聚焦时再按热键应调用 hide_launcher"
    );

    // 隐藏后冷却:避免"消失后立刻又弹出"
    assert!(
        lib.contains("since_hidden_ms"),
        "缺少隐藏后冷却,用户点别处后立刻按热键会看到弹窗反复"
    );
}

#[test]
fn windows_uses_foreground_unlock() {
    let lib = read("../omnilaunch/src/lib.rs");
    // Tauri 的 set_focus 会被 Windows 前台锁静默吞掉
    assert!(
        lib.contains("force_foreground"),
        "必须用 AttachThreadInput 绕过前台锁,否则窗口可见但拿不到键盘焦点"
    );
    let focus = read("../omnilaunch/src/win_focus.rs");
    assert!(
        focus.contains("AttachThreadInput"),
        "win_focus 必须使用 AttachThreadInput"
    );
}

#[test]
fn index_uses_disk_cache() {
    let state = read("../omnilaunch/src/state.rs");
    assert!(
        state.contains("index_cache::load"),
        "启动必须先尝试读索引缓存,否则每次都要全量扫描"
    );
    assert!(
        state.contains("index_cache::save"),
        "全量扫描后必须落盘缓存"
    );
    assert!(
        state.contains("force_rebuild_with_progress"),
        "缺少强制重建入口(供「重建索引」按钮使用)"
    );

    // 缓存失效判据必须包含配置指纹
    let cache = read("../omnilaunch-core/src/index/cache.rs");
    assert!(
        cache.contains("config_fingerprint") && cache.contains("fingerprint("),
        "缓存必须按配置指纹校验,否则改了排除项不生效"
    );
    // 损坏/截断必须安全失败,不能 panic
    assert!(
        cache.contains("corrupted_file_returns_none")
            || cache.contains("return None"),
        "缓存损坏时必须返回 None 而不是 panic"
    );
}

#[test]
fn rebuild_button_invalidates_cache() {
    let cmd = read("../omnilaunch/src/commands.rs");
    // 点「重建索引」若命中缓存就什么都不做,用户会觉得按钮坏
    assert!(
        cmd.contains("force_rebuild_with_progress"),
        "重建索引必须先删缓存,否则会立刻命中缓存"
    );
}

/// 触发词必须包含插件动态注册的 ActionKeyword。
///
/// 真实 bug:触发词是硬编码白名单 `["calc","=","g",...]`,
/// 插件装了、ActionKeyword 也写了,但 `ydt 你好` 永远不触发 ——
/// 因为 `ydt` 不在白名单里。
#[test]
fn plugin_triggers_are_not_hardcoded() {
    let src = read("../omnilaunch/src/commands.rs");

    // 必须有动态检查函数
    assert!(
        src.contains("fn plugin_has_trigger"),
        "缺少插件触发词检查,插件 ActionKeyword 不会生效"
    );

    // resolve_trigger_query 必须调用它
    assert!(
        src.contains("plugin_has_trigger(&head_lower)"),
        "resolve_trigger_query 没有调用 plugin_has_trigger"
    );

    // 不能再是"只判断白名单就返回 None"的形状
    let fn_start = src.find("pub fn resolve_trigger_query").expect("找不到函数");
    let fn_end = src[fn_start..]
        .find("\n}\n")
        .map(|i| fn_start + i)
        .unwrap_or(src.len());
    let body = &src[fn_start..fn_end];
    assert!(
        !body.contains("} else {\n        None\n    }\n}") || body.contains("plugin_has_trigger"),
        "resolve_trigger_query 仍只依据硬编码白名单"
    );
}

/// 文件选择器必须在 capabilities 里声明权限。
///
/// 真实 bug:代码调 `plugin:dialog|open` 但 capabilities 里没有
/// `dialog:allow-open`,Tauri 直接 reject,按钮点了没任何反应 ——
/// 连 catch 都只是静默走降级分支。
#[test]
fn dialog_permission_is_declared() {
    let caps = read("../omnilaunch/capabilities/default.json");
    assert!(
        caps.contains("dialog:allow-open") || caps.contains("dialog:default"),
        "capabilities 缺少 dialog 权限,\"选择...\" 按钮会完全失效"
    );
}

/// 解释器查找必须按平台区分。
///
/// macOS 没有 `py` 启动器,而且双击启动的 .app 拿不到 shell PATH,
/// 只靠 `which` 会漏掉家酿装的 Python。
#[test]
fn interpreter_discovery_is_platform_aware() {
    let src = read("../omnilaunch/src/plugin.rs");

    assert!(
        src.contains("#[cfg(windows)]") && src.contains("#[cfg(not(windows))]"),
        "解释器候选顺序未按平台区分"
    );
    assert!(
        src.contains("/opt/homebrew/bin/python3"),
        "缺少 macOS 家酿路径兜底 —— .app 拿不到 shell PATH"
    );
}

/// 解压后必须补可执行位(macOS/Linux)。
#[test]
fn zip_extraction_grants_exec_permission() {
    let src = read("../omnilaunch/src/commands.rs");
    assert!(
        src.contains("grant_exec_permissions"),
        "zip 解压后没补可执行位,macOS 上脚本型插件会 Permission denied"
    );
}

/// 插件配置必须在 UI 里能填,不能要求用户手写 JSON。
///
/// 这是用户直接提出的诉求:"非要我动手写 json?!什么逻辑?"
/// 契约:必须有配置表单 + 保存命令,且前端接线了。
#[test]
fn plugin_config_is_editable_in_ui() {
    let settings = read("../ui/src/settings.js");

    assert!(
        settings.contains("get_plugin_config"),
        "设置页没有读取插件配置,用户只能去改 JSON"
    );
    assert!(
        settings.contains("save_plugin_config"),
        "设置页没有保存配置的入口"
    );
    assert!(
        settings.contains("openPluginConfig"),
        "缺少配置面板"
    );
    // 密钥字段必须是密码框
    assert!(
        settings.contains(r#"type="${fld.secret ? "password" : "text"}""#),
        "密钥字段应该用密码框"
    );
}

/// 配置读写必须由后端处理 JSON,用户不该看到花括号。
#[test]
fn config_json_is_handled_by_backend() {
    let src = read("../omnilaunch/src/plugin_config.rs");

    assert!(src.contains("pub fn discover"), "缺少配置发现");
    assert!(src.contains("pub fn write_config"), "缺少配置写入");

    // 必须做路径穿越防护
    assert!(
        src.contains("非法配置文件名") || src.contains(".."),
        "缺少路径穿越防护"
    );

    // 必须保留数字类型(端口号被写成 8080.0 会被某些 API 拒绝)
    assert!(
        src.contains("is_i64") || src.contains("parse::<i64>"),
        "整数必须保持整数类型"
    );
}

/// "未配置"的判定要看值,不能只看文件是否存在。
///
/// 真实 bug:自动生成 api.json 之后文件一定存在,
/// 但里面还是"你的应用id"——按文件存在性判断就永远不报未配置。
#[test]
fn unconfigured_checks_placeholder_values() {
    let src = read("../omnilaunch/src/plugin_config.rs");
    assert!(
        src.contains("is_unconfigured"),
        "缺少未配置判定"
    );
    assert!(
        src.contains("你的") || src.contains("placeholder"),
        "必须识别占位文本"
    );
}

/// macOS 必须有和 Windows 对等的插件支持。
///
/// 这条契约的意义:每次改 Windows 侧插件逻辑,都要检查 macOS 是否跟上。
/// 之前踩过 entitlements 漏配 —— 配置全对但插件联网被拒,极难排查。
#[test]
fn macos_has_parity_with_windows_plugins() {
    let plugin = read("../omnilaunch/src/plugin.rs");
    let ents = read("../omnilaunch/entitlements.plist");
    let macos_pkg = read("../scripts/package_macos.sh");

    // 1. 运行时目录要按平台找 mac 的 Resources
    assert!(
        plugin.contains("Resources") && plugin.contains(r#"cfg(target_os = "macos")"#),
        "macOS 必须在 Contents/Resources 下找 runtime"
    );

    // 2. 子进程 PATH 要补全(.app 拿不到 shell PATH)
    assert!(
        plugin.contains("/opt/homebrew/bin"),
        "macOS 必须补全 PATH,否则家酿 Python 找不到"
    );

    // 3. entitlements 必须包含插件需要的两项
    assert!(
        ents.contains("com.apple.security.network.client"),
        "缺 network.client → 联网插件报 ConnectionError"
    );
    assert!(
        ents.contains("allow-dyld-environment-variables"),
        "缺 dyld-env → PYTHONPATH 被剥离,wox.py 注入失败"
    );

    // 4. 打包脚本必须复制 runtime 并验证
    assert!(
        macos_pkg.contains("runtime") && macos_pkg.contains("wox.py"),
        "macOS 打包必须复制 runtime/wox.py"
    );
    assert!(
        macos_pkg.contains("entitlements 不完整") || macos_pkg.contains("ENTITLEMENTS_OUT"),
        "打包必须验证 entitlements 真的生效了"
    );
}

/// 打包不能静默降级到无 entitlements 的签名。
///
/// 那是最坏的失败模式:应用能开,但插件全坏,只有一条黄色警告。
#[test]
fn macos_signing_does_not_silently_drop_entitlements() {
    let src = read("../scripts/package_macos.sh");

    // 只看**实际执行的命令**,忽略注释。
    // 注释里可能为了解释背景提到旧写法,那不算违规。
    let code_lines: Vec<&str> = src
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with('#') && !t.is_empty()
        })
        .collect();
    let code = code_lines.join("\n");

    assert!(
        !code.contains("codesign --force --deep --sign -"),
        "不允许静默降级到无 entitlements 的签名 —— 插件会全部失效"
    );
    assert!(
        code.contains("die \"签名失败"),
        "签名失败应该直接中止,而不是继续产出坏包"
    );
}

/// 解释器探测必须有超时。
///
/// macOS 的 python3 在缺 Command Line Tools 时会弹 GUI 对话框并挂住,
/// 没超时会把整个查询卡死。
#[test]
fn interpreter_probe_has_timeout() {
    let src = read("../omnilaunch/src/plugin.rs");
    assert!(
        src.contains("超时") && src.contains("child.kill()"),
        "探测解释器必须有超时,否则可能永久卡住"
    );
}

/// 插件查询必须有后端节流。
///
/// ## 为什么前端去抖不够
///
/// 前端 400ms 去抖只是**减少**请求,挡不住:
/// - 连击回车重试
/// - 切窗口回来状态恢复又触发
/// - 插件结果晚到导致 UI 重渲染
/// - 以后的 CLI / IPC 调用(前端那层根本不在链路上)
///
/// 有道配额约 0.6 次/秒,连发两个就 411。用户看到的是
/// 「错误代码:411」,完全不知道是自己按太快。
#[test]
fn plugin_query_has_backend_throttle() {
    let cmds = read("../omnilaunch/src/commands.rs");
    let throttle = read("../omnilaunch/src/plugin_throttle.rs");

    assert!(
        cmds.contains("plugin_throttle::check"),
        "query_plugin 必须调用后端节流"
    );
    assert!(
        throttle.contains("MIN_INTERVAL"),
        "缺少限流间隔定义"
    );
    assert!(
        throttle.contains("CACHE_TTL"),
        "缺少同词缓存 —— 狂按回车不该重新请求"
    );

    // 必须按插件分别限流:有道被限不该连带其他插件
    assert!(
        throttle.contains("HashMap"),
        "应按插件分开记录状态,而不是全局一个时间戳"
    );
}

/// 翻译结果必须支持回车复制。
#[test]
fn plugin_results_can_be_copied() {
    let cmds = read("../omnilaunch/src/commands.rs");
    let ui = read("../ui/src/launcher.js");

    assert!(
        cmds.contains("copy_text"),
        "PluginResult 必须有 copy_text 字段"
    );
    assert!(
        cmds.contains("is_copyable_result"),
        "需要判断哪些结果值得复制(错误提示不该复制)"
    );
    assert!(
        ui.contains("r.copyText"),
        "前端回车处理必须优先用 copyText"
    );
}

/// 计算器复制值不能带千分位。
///
/// 粘 `1,024` 到 Excel 会被识别成**文本**,求和时直接跳过。
/// 展示要好看,复制要好用 —— 一个字段兼顾不了。
#[test]
fn calc_copy_value_has_no_thousands_separator() {
    let cmds = read("../omnilaunch/src/commands.rs");
    let calc = read("../omnilaunch/src/calc.rs");
    let ui = read("../ui/src/launcher.js");

    assert!(
        cmds.contains("copy_value"),
        "CalcOutput 必须有 copy_value"
    );
    assert!(
        calc.contains("pub fn plain_number"),
        "缺少去千分位的函数"
    );
    // 后端字段叫 copy_value,前端 JSON 里是 copy_value,
    // 但映射成 JS 对象属性叫 copyValue(camelCase 约定)。
    assert!(
        ui.contains("copyValue"),
        "前端应映射 copy_value 为 copyValue"
    );
    assert!(
        ui.contains("r.copy_value || r.display") || ui.contains("r.copy_value"),
        "前端映射时字段名必须是后端返回的 copy_value"
    );
}

/// 两个平台的 tick 定时器都必须**执行** on_tick 的返回值。
///
/// ## 这个 bug 出现过三次
///
/// 1. 最初:`let _ = layer.on_tick(...)` —— 按住 J 只走一格
/// 2. 修好后又合并 macOS 代码被覆盖
/// 3. macOS 侧先写对,Windows 侧又写错
///
/// 单测抓不到:on_tick 确实返回了动作,逻辑全对。
/// 只有真机按住才有症状(光标不动,或按住停不下来)。
///
/// 所以用静态检查兜住:on_tick 的返回值必须被投递。
#[test]
fn tick_timer_dispatches_repeat_actions() {
    for (name, path) in [
        ("windows", "../omnilaunch/src/hotkey/windows_hook.rs"),
        ("macos", "../omnilaunch/src/hotkey/macos_hook.rs"),
    ] {
        let src = read(path);

        // 找 on_tick 调用点。按行定位,避免在中文多字节边界上切字符串
        // (直接用字节下标切 UTF-8 会 panic: "not a char boundary")。
        let lines: Vec<&str> = src.lines().collect();
        // 跳过注释行 —— 文档里会提到 `on_tick(...)` 作为反例,
        // 那是说明文字,不是真实调用。
        let idx = lines
            .iter()
            .position(|l| {
                let t = l.trim_start();
                !t.starts_with("//") && l.contains("on_tick(")
            })
            .unwrap_or_else(|| panic!("{name}: 找不到 on_tick 调用"));

        let lo = idx.saturating_sub(4);
        let hi = (idx + 8).min(lines.len());
        let around = lines[lo..hi].join("\n");

        assert!(
            !around.contains("let _ = layer.on_tick")
                && !around.contains("let _ = st.layer.lock().on_tick"),
            "{name}: on_tick 的返回值被丢弃了 —— 重复动作不会被执行。\n\
             必须写成 `let action = {{ ... on_tick(...) }};` 然后投递。\n\
             这段代码:\n{around}"
        );

        // 必须有投递动作
        assert!(
            src.contains("try_send")
                || src.contains("super::dispatch")
                || src.contains("\n                dispatch(a)"),
            "{name}: 没有找到把重复动作投递出去的代码"
        );
    }
}

/// 按住重复在默认绑定里必须存在,且 N 是下移。
///
/// 用户明确要 `CapsLock + N` 下移(不是 J)。
#[test]
fn default_binding_n_moves_down() {
    let src = read("../omnilaunch/src/hotkey/caps_layer.rs");
    assert!(
        src.contains("(Key::N, sk(Key::Down))"),
        "默认绑定必须有 N → Down"
    );
}

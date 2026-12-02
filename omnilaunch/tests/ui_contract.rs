//! UI 契约测试。
//!
//! 不跑浏览器,只做**静态断言**:检查两个页面的结构约束是否满足。
//! 这些约束每一条都对应过一个真实 bug,所以值得钉死。

use std::fs;
use std::path::Path;

fn read(p: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(p);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败: {e}", path.display()))
}

#[test]
fn hidden_attribute_beats_display_flex() {
    let css = read("../ui/src/style.css");
    // [hidden] 必须带 !important,否则 .panel{display:flex} 会覆盖它,
    // 导致搜索面板和设置页叠在一起渲染(真实复现过的 bug)。
    assert!(
        css.contains("[hidden]") && css.contains("display: none !important"),
        "[hidden] 规则必须使用 !important 才能压过 .panel/.settings 的 display:flex"
    );
}

#[test]
fn launcher_and_settings_are_separate_documents() {
    let index = read("../ui/index.html");
    let settings = read("../ui/settings.html");

    // 启动器页不该包含设置内容
    assert!(
        !index.contains("id=\"settings\""),
        "启动器页不应再内嵌设置面板"
    );
    assert!(
        !index.contains("OmniLaunch 设置"),
        "启动器页不应出现设置标题"
    );

    // 设置页不该包含搜索框
    assert!(!settings.contains("id=\"q\""), "设置页不应包含搜索输入框");

    // 各自引用自己的脚本
    assert!(index.contains("launcher.js"));
    assert!(settings.contains("settings.js"));
}

#[test]
fn window_config_declares_two_windows() {
    let cfg = read("../omnilaunch/tauri.conf.json");
    let v: serde_json::Value = serde_json::from_str(&cfg).expect("配置必须是合法 JSON");
    let wins = v["app"]["windows"].as_array().expect("must be array");

    let labels: Vec<&str> = wins
        .iter()
        .map(|w| w["label"].as_str().unwrap_or(""))
        .collect();
    assert!(labels.contains(&"main"), "缺少主窗口: {labels:?}");
    assert!(labels.contains(&"settings"), "缺少设置窗口: {labels:?}");

    let settings = wins
        .iter()
        .find(|w| w["label"] == "settings")
        .expect("设置窗口配置");
    // 设置窗口必须是正常窗口:有边框、可缩放、不置顶
    assert_eq!(settings["decorations"], true, "设置窗口应有边框");
    assert_eq!(settings["resizable"], true, "设置窗口应可缩放");
    assert_eq!(settings["alwaysOnTop"], false, "设置窗口不应置顶");
    assert_eq!(settings["visible"], false, "设置窗口初始应隐藏");
    assert_eq!(settings["url"], "settings.html");

    // 主窗口仍是无边框浮层
    let main = wins.iter().find(|w| w["label"] == "main").unwrap();
    assert_eq!(main["decorations"], false, "启动器应为无边框浮层");
    assert_eq!(main["alwaysOnTop"], true, "启动器应置顶");
}

#[test]
fn every_script_reference_exists() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui");
    for page in ["index.html", "settings.html"] {
        let html = read(&format!("../ui/{page}"));
        // 抓 src="./x" / href="./x"
        for token in ["src=\"./", "href=\"./"] {
            let mut rest = html.as_str();
            while let Some(pos) = rest.find(token) {
                let after = &rest[pos + token.len()..];
                if let Some(end) = after.find('"') {
                    let rel = &after[..end];
                    let target = ui_dir.join(rel);
                    assert!(
                        target.exists(),
                        "{page} 引用了不存在的资源: {rel} ({})",
                        target.display()
                    );
                }
                rest = after;
            }
        }
    }
}

#[test]
fn backend_emits_progress_events_consumed_by_ui() {
    let lib = read("../omnilaunch/src/lib.rs");
    assert!(
        lib.contains("index:progress"),
        "后端必须发 index:progress,否则界面只有不动的「正在建立索引」"
    );

    let launcher = read("../ui/src/launcher.js");
    assert!(
        launcher.contains("index:progress"),
        "启动器必须监听 index:progress"
    );
    assert!(
        launcher.contains("index:ready"),
        "启动器必须监听 index:ready"
    );
    // 必须主动拉一次 stats:事件可能在我们订阅前就已发出
    assert!(
        launcher.contains("get_stats"),
        "启动器必须主动查询一次索引状态,避免错过已发出的 index:ready"
    );
}

#[test]
fn frontend_escapes_user_visible_text() {
    let util = read("../ui/src/util.js");
    // 文件名可能包含 <>,必须转义
    assert!(util.contains("&amp;") && util.contains("&lt;"), "esc 必须转义 HTML");
    let launcher = read("../ui/src/launcher.js");
    assert!(
        launcher.contains("esc(r.subtitle)") || launcher.contains("esc(r.title)"),
        "渲染结果时必须走 esc()"
    );
}

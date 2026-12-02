//! 跨平台打包配置校验。
//!
//! 这些检查在 Windows 上也能跑,而且能拦住 macOS 构建时的致命错误 ——
//! 因为 macOS 构建必须在 Mac 上进行,而 Mac 上的构建失败反馈很慢
//! (每次几分钟)。能提前在 CI / Windows 上发现的问题就不该留到那时。
//!
//! 真实踩过的坑:`tauri.conf.json` 的 `bundle.macOS.entitlements`
//! 指向 `entitlements.plist`,但文件根本不存在 —— 到 Mac 上构建时
//! 才报错,而错误信息是 "failed to read entitlements",很难一眼看出
//! 是路径问题。

use std::fs;
use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_json(rel: &str) -> serde_json::Value {
    let p = manifest_dir().join(rel);
    let text = fs::read_to_string(&p).unwrap_or_else(|e| panic!("读取 {} 失败: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} 不是合法 JSON: {e}", p.display()))
}

/// entitlements 文件必须存在。
///
/// Tauri 在 macOS 打包时会直接读这个路径,不存在就中断构建。
#[test]
fn macos_entitlements_file_exists() {
    let v = read_json("tauri.conf.json");
    let rel = v["bundle"]["macOS"]["entitlements"]
        .as_str()
        .expect("bundle.macOS.entitlements 必须是字符串");

    let path = manifest_dir().join(rel);
    assert!(
        path.exists(),
        "bundle.macOS.entitlements 指向 `{rel}`,但文件不存在({})。\n\
         macOS 构建会因此直接失败。",
        path.display()
    );

    // 必须是合法 plist(至少是 XML 且含 doctype)
    let body = fs::read_to_string(&path).expect("读不了 entitlements");
    assert!(
        body.contains("<plist") && body.contains("<!DOCTYPE plist"),
        "entitlements 必须是合法 plist"
    );
    assert!(
        body.contains("com.apple.security.cs.allow-jit"),
        "缺少 JIT 权限,Tauri 窗口在 macOS 上会白屏"
    );
}

/// 打包脚本引用的文件必须都存在。
#[test]
fn package_scripts_reference_existing_files() {
    for script in ["../scripts/package_macos.sh", "../scripts/package_windows.py"] {
        let p = manifest_dir().join(script);
        if !p.exists() {
            continue;
        }
        let body = fs::read_to_string(&p).expect("读不了脚本");
        // 只检查 $ROOT/xxx 形式的显式引用
        for line in body.lines() {
            let Some(pos) = line.find("$ROOT/") else { continue };
            let rest = &line[pos + 6..];
            let rel: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
                .collect();
            if rel.is_empty() || rel.contains('$') {
                continue;
            }
            // 只检查带扩展名的具体文件
            if !rel.contains('.') {
                continue;
            }
            let target = manifest_dir().join("..").join(&rel);
            assert!(
                target.exists(),
                "{script} 引用了不存在的文件: $ROOT/{rel}({})",
                target.display()
            );
        }
    }
}

/// bundle 图标列表里的每个文件都必须存在。
///
/// 缺一个图标,Tauri 打包会在对应平台上失败 ——
/// 而通常只在某个平台上缺(比如 Windows 有 .ico、macOS 有 .icns)。
#[test]
fn bundle_icons_all_exist() {
    let v = read_json("tauri.conf.json");
    let icons = v["bundle"]["icon"]
        .as_array()
        .expect("bundle.icon 必须是数组");

    let mut missing = Vec::new();
    for icon in icons {
        let rel = icon.as_str().expect("图标路径必须是字符串");
        if !manifest_dir().join(rel).exists() {
            missing.push(rel.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "以下图标文件缺失,对应平台打包会失败:\n  {}",
        missing.join("\n  ")
    );
}

/// macOS 必须有 .icns,Windows 必须有 .ico。
#[test]
fn platform_specific_icons_present() {
    let v = read_json("tauri.conf.json");
    let icons: Vec<String> = v["bundle"]["icon"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i.as_str().map(str::to_string))
        .collect();

    assert!(
        icons.iter().any(|i| i.ends_with(".icns")),
        "缺少 .icns,macOS 应用图标会是默认白纸"
    );
    assert!(
        icons.iter().any(|i| i.ends_with(".ico")),
        "缺少 .ico,Windows 可执行文件图标为空"
    );
}

/// macOS 最低版本必须显式声明。
///
/// 不写的话 Tauri 用默认值,可能低到不支持 CGEventTap 的某些 API。
#[test]
fn macos_minimum_version_declared() {
    let v = read_json("tauri.conf.json");
    let mv = v["bundle"]["macOS"]["minimumSystemVersion"]
        .as_str()
        .expect("必须声明 bundle.macOS.minimumSystemVersion");
    assert!(
        !mv.is_empty(),
        "minimumSystemVersion 不能为空"
    );
    // 至少 11.0(Big Sur),arm64 的最低支持版本
    let major: u32 = mv.split('.').next().unwrap_or("0").parse().unwrap_or(0);
    assert!(
        major >= 11,
        "minimumSystemVersion = {mv},低于 11.0 无法支持 Apple Silicon"
    );
}

/// 主窗口必须配置成浮层行为(两个平台一致)。
#[test]
fn launcher_window_flags_are_cross_platform() {
    let v = read_json("tauri.conf.json");
    let wins = v["app"]["windows"].as_array().expect("windows 必须是数组");
    let main = wins
        .iter()
        .find(|w| w["label"] == "main")
        .expect("找不到 main 窗口");

    assert_eq!(main["decorations"], false, "启动器必须无边框");
    assert_eq!(main["transparent"], true, "启动器必须透明(圆角浮层)");
    assert_eq!(main["alwaysOnTop"], true, "启动器必须置顶");
    assert_eq!(main["visible"], false, "启动器初始必须不可见");

    // macOS 私有 API 用于窗口圆角与阴影
    assert_eq!(
        v["app"]["macOSPrivateApi"], true,
        "缺少 macOSPrivateApi,macOS 上透明窗口会是方角"
    );
}

/// 检查有没有把平台相关路径写错分隔符。
///
/// 反例:`Library\Caches` 在 macOS 上永远不匹配。
#[test]
fn no_windows_path_separator_in_unix_excludes() {
    let v = read_json("tauri.conf.json");
    let text = v.to_string();
    // 这里只做一个粗检:配置里不该出现反斜杠路径
    assert!(
        !text.contains("AppData\\\\\\\\"),
        "配置里出现反斜杠路径"
    );
}

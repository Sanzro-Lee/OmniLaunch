// 验证内置 wox.py 的双重编码补丁。
//
// ## 为什么这值得单独测
//
// 这是"插件本身有 bug、但用户会觉得是我们在做错"的典型:
// 输入中文返回 errorCode 202(签名检验失败),输入英文正常。
// 用户会一遍遍检查密钥,永远查不出来 —— 因为密钥是对的。
//
// 补丁在 wox.py 里,只能靠真的起 Python 来验。
//
// ## 测试手法
//
// 不去 mock 整个 requests 栈(那样容易测出一堆假失败),
// 而是直接调用 wox.py 导出的 `_wox_fix_encoded` ——
// 补丁内部用的就是它,测它等于测补丁的核心逻辑。
// 再单独确认 `requests.get` 真的被替换过(不是只写了个函数没用上)。

use std::process::Command;

fn runtime_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runtime")
}

fn run_py(body: &str) -> Result<String, String> {
    let script = format!(
        "import sys\nsys.path.insert(0, r'{}')\nimport wox\n{}",
        runtime_dir().display(),
        body
    );

    let out = Command::new("py")
        .args(["-c", &script])
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .or_else(|_| {
            Command::new("python")
                .args(["-c", &script])
                .env("PYTHONIOENCODING", "utf-8")
                .output()
        })
        .map_err(|e| format!("找不到 Python: {e}"))?;

    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// 补丁函数必须能正确解码百分号编码。
#[test]
fn fix_function_decodes_percent_encoding() {
    let body = r#"
print(wox._wox_fix_encoded("测试"))
print(wox._wox_fix_encoded("%E6%B5%8B%E8%AF%95"))
print(wox._wox_fix_encoded("%E6%97%A5%E6%9C%AC%E8%AA%9E"))
"#;
    let out = run_py(body).expect("Python 执行失败");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "测试", "未编码的值应原样返回");
    assert_eq!(lines[1], "测试", "编码过的值应解回原文");
    assert_eq!(lines[2], "日本語", "日文同理");
}

/// 普通文本、数字、None 不能被改动。
#[test]
fn plain_values_untouched() {
    let body = r#"
vals = ["hello", "zh-CHS", "233", "", "a b c", "日本語"]
print("|".join(wox._wox_fix_encoded(v) for v in vals))
print(wox._wox_fix_encoded(None) is None)
print(wox._wox_fix_encoded(123))
"#;
    let out = run_py(body).expect("Python 执行失败");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0], "hello|zh-CHS|233||a b c|日本語",
        "普通值不该被修改"
    );
    assert_eq!(lines[1], "True", "None 应原样返回");
    assert_eq!(lines[2], "123", "数字应原样返回");
}

/// requests.get 确实被包了一层。
///
/// 只验证"函数存在但没人调用"是不够的 ——
/// 补丁最容易出的事就是写好了忘了装上。
#[test]
fn requests_get_is_patched() {
    let body = r#"
import requests
print(requests.get.__module__)
"#;
    let out = run_py(body).expect("Python 执行失败");
    assert_eq!(
        out.trim(),
        "wox",
        "requests.get 应该被 wox 替换过,否则补丁根本没生效"
    );
}

/// wox.py 的公开类必须存在(导入没被补丁搞坏)。
#[test]
fn wox_classes_are_available() {
    let out = run_py("print(wox.Wox is not None and wox.WoxAPI is not None)").expect("执行失败");
    assert_eq!(out.trim(), "True");
}

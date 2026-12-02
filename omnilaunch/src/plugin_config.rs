//! 插件配置的读取与写入。
//!
//! ## 为什么不让用户手写 JSON
//!
//! Wox 插件的配置是散落在插件目录里的 JSON 文件(`api.json`、
//! `config.json` 等),每个插件格式还不一样。让用户自己找文件、
//! 自己照抄模板、自己填引号,这是把实现细节暴露给终端用户。
//!
//! 做法:读 `.example` 模板拿到**键名与默认值**,在 UI 里渲染成表单,
//! 用户填完写回。JSON 的合法性由后端保证,用户永远看不到花括号。
//!
//! ## 键的语义提示
//!
//! 不同插件的键名差别很大,但有些名字能猜出含义:
//! `appID`/`appKey`/`apiKey`/`token`/`secret` 应该用密码框,
//! `url` 应该给个占位提示。这里维护一张小表,命中就优化输入体验。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 一个可编辑的配置项。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigField {
    /// 配置文件里的键名,如 `appID`
    pub key: String,
    /// 当前值(已脱敏的除外)
    pub value: String,
    /// 是否应该用密码框显示
    pub secret: bool,
    /// 输入框占位提示
    pub placeholder: String,
    /// 说明文字
    pub hint: String,
}

/// 一个配置文件的全部字段。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigFile {
    /// 文件名,如 `api.json`
    pub file: String,
    /// 绝对路径
    pub path: String,
    /// 字段列表(顺序与文件里一致)
    pub fields: Vec<ConfigField>,
    /// 该文件是否还没被改过(仍等于模板内容)
    pub is_template: bool,
    /// 字段值的问题(密钥长度不对、还是占位文本等)
    pub issues: Vec<FieldIssue>,
}

/// 判断某个键是不是"机密"。
///
/// 命中就用密码框 + 额外的说明,提醒用户这是密钥。
/// 不命中也没关系,只是输入框类型不同。
fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    // appKey / apiKey / secretKey / accessToken / password / secret / token
    k.contains("key")
        || k.contains("secret")
        || k.contains("token")
        || k.contains("password")
        || k.contains("passwd")
        || k.contains("credential")
}

fn placeholder_for(key: &str, is_secret: bool) -> String {
    let k = key.to_ascii_lowercase();
    if is_secret {
        return "粘贴你的密钥".into();
    }
    if k.contains("url") || k.contains("endpoint") || k.contains("host") {
        return "https://…".into();
    }
    if k.contains("id") && k.contains("app") {
        return "应用 ID".into();
    }
    if k.contains("salt") {
        return "随机字符串,随便填".into();
    }
    String::new()
}

fn hint_for(key: &str, is_secret: bool) -> String {
    let k = key.to_ascii_lowercase();
    if k == "url" {
        return "API 地址,一般不用改".into();
    }
    if k.contains("appid") {
        return "服务商控制台里的「应用 ID」".into();
    }
    if k.contains("appkey") || k.contains("apikey") {
        return "服务商控制台里的「应用密钥」".into();
    }
    if k.contains("salt") {
        return "任意字符串,用于签名,填了就行".into();
    }
    if is_secret {
        return "这是密钥,不要分享给别人".into();
    }
    String::new()
}

/// 扫描插件目录里所有可配置的 JSON 文件。
///
/// 识别规则:存在 `xxx.example` 就说明 `xxx` 是配置文件。
/// 也覆盖"只有 `xxx.json` 没有 example"的情况 —— 有些插件
/// 直接自带空配置。
pub fn discover(plugin_dir: &Path) -> Vec<ConfigFile> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(plugin_dir) else {
        return out;
    };

    let mut names: Vec<String> = Vec::new();
    for entry in rd.flatten() {
        let name = entry
            .file_name()
            .to_string_lossy()
            .to_string();
        names.push(name);
    }
    names.sort();

    for name in &names {
        // 只看 xxx.json.example 形态
        let Some(base) = name.strip_suffix(".example") else {
            continue;
        };
        if !base.ends_with(".json") {
            continue;
        }

        let real_path = plugin_dir.join(base);
        let example_path = plugin_dir.join(name);

        // 实际配置优先;没有就用模板
        let (read_path, is_template) = if real_path.exists() {
            (real_path.clone(), false)
        } else {
            (example_path.clone(), true)
        };

        let Ok(text) = std::fs::read_to_string(&read_path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(obj) = v.as_object() else {
            continue;
        };

        let mut fields = Vec::new();
        for (k, val) in obj {
            let sval = match val {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Null => String::new(),
                // 嵌套对象/数组原样序列化,让用户自己编辑
                other => other.to_string(),
            };
            let secret = is_secret_key(k);
            fields.push(ConfigField {
                key: k.clone(),
                value: sval,
                secret,
                placeholder: placeholder_for(k, secret),
                hint: hint_for(k, secret),
            });
        }

        let issues = validate(base, &fields);
        out.push(ConfigFile {
            file: base.to_string(),
            path: real_path.display().to_string(),
            fields,
            is_template,
            issues,
        });
    }

    out
}

/// 写入配置。
///
/// `values` 是 `键 → 值`。只更新传入的键,文件里其他键保持不变
/// (避免插件自己加的内部字段被抹掉)。
pub fn write_config(
    plugin_dir: &Path,
    file: &str,
    values: &[(String, String)],
) -> Result<(), String> {
    // 防路径穿越:文件名不能带分隔符
    if file.contains('/') || file.contains('\\') || file.contains("..") {
        return Err("非法配置文件名".into());
    }

    let target = plugin_dir.join(file);

    // 以现有内容为基底(没有就从 example 抄)
    let base_text = std::fs::read_to_string(&target)
        .ok()
        .or_else(|| std::fs::read_to_string(plugin_dir.join(format!("{file}.example"))).ok())
        .ok_or_else(|| format!("找不到配置文件 {file}"))?;

    let mut v: serde_json::Value =
        serde_json::from_str(&base_text).map_err(|e| format!("配置格式错误: {e}"))?;

    let obj = v
        .as_object_mut()
        .ok_or_else(|| "配置文件的顶层必须是对象".to_string())?;

    for (k, val) in values {
        // 保留原值的类型:原本是数字就写数字,是字符串就写字符串
        let replaced = match obj.get(k) {
            Some(serde_json::Value::Number(old)) => {
                // 保持原数字的"形态":
                //
                // 原本是整数(如端口 8080)就必须写回整数。
                // 用 f64 中转会把 8080 变成 8080.0 —— 某些服务的 API
                // 会因为"不是整数"直接拒绝,非常难排查。
                let t = val.trim();
                if old.is_i64() || old.is_u64() {
                    match t.parse::<i64>() {
                        Ok(n) => serde_json::Value::Number(n.into()),
                        Err(_) => {
                            // 用户输了个小数,就按小数存
                            match t.parse::<f64>() {
                                Ok(f) => serde_json::Number::from_f64(f)
                                    .map(serde_json::Value::Number)
                                    .unwrap_or_else(|| serde_json::Value::String(t.to_string())),
                                Err(_) => serde_json::Value::String(t.to_string()),
                            }
                        }
                    }
                } else {
                    match t.parse::<f64>() {
                        Ok(f) => serde_json::Number::from_f64(f)
                            .map(serde_json::Value::Number)
                            .unwrap_or_else(|| serde_json::Value::String(t.to_string())),
                        Err(_) => serde_json::Value::String(t.to_string()),
                    }
                }
            }
            Some(serde_json::Value::Bool(_)) => {
                serde_json::Value::Bool(matches!(val.trim(), "true" | "1" | "yes"))
            }
            _ => serde_json::Value::String(val.clone()),
        };
        obj.insert(k.clone(), replaced);
    }

    let pretty = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;

    // 原子写:先写临时文件再 rename,避免写一半崩了留下坏 JSON
    let tmp: PathBuf = target.with_extension("json.tmp");
    std::fs::write(&tmp, pretty.as_bytes()).map_err(|e| format!("写入失败: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("替换失败: {e}"))?;

    log::info!("已保存插件配置: {}", target.display());
    Ok(())
}

/// 配置项的值校验。
///
/// ## 为什么在前端就拦
///
/// 用户填错密钥后,插件会请求失败返回错误码(有道是 `202 签名检验失败`,
/// 这句话对用户毫无信息量 —— 它不告诉你"密钥长度不对")。
/// 一轮下来用户只会觉得"怎么配置都不对"。
///
/// 能本地判断的错误就在这里判断掉:
/// - 有道系:`appKey` 是 32 位,`appID` 是 16 位十六进制
/// - 通用:必填项不能还是占位文本
#[derive(Debug, Clone, Serialize)]
pub struct FieldIssue {
    pub key: String,
    pub level: &'static str,
    /// 给用户看的一句话
    pub message: String,
}

/// 校验一个配置文件的字段值。
pub fn validate(file: &str, fields: &[ConfigField]) -> Vec<FieldIssue> {
    let mut issues = Vec::new();
    let fname = file.to_ascii_lowercase();

    // 是否是有道系配置(api.json + appID/appKey 组合)
    let has_appid = fields.iter().any(|f| f.key.eq_ignore_ascii_case("appID"));
    let has_appkey = fields.iter().any(|f| f.key.eq_ignore_ascii_case("appKey"));
    let is_youdao = fname.contains("api") && has_appid && has_appkey;

    for f in fields {
        let v = f.value.trim();
        let k = f.key.to_ascii_lowercase();

        // 空值
        if v.is_empty() && !k.contains("salt") {
            issues.push(FieldIssue {
                key: f.key.clone(),
                level: "error",
                message: "必填".into(),
            });
            continue;
        }

        // 还是占位文本
        let lower = v.to_ascii_lowercase();
        if lower.contains("你的")
            || lower.contains("your")
            || lower.contains("xxx")
            || lower.contains("示例")
            || lower.starts_with("example")
        {
            issues.push(FieldIssue {
                key: f.key.clone(),
                level: "error",
                message: "这还是模板里的占位文本,请填真实值".into(),
            });
            continue;
        }

        if !is_youdao {
            continue;
        }

        // ---- 有道专属校验 ----
        //
        // 实测踩过:用户把「应用ID」复制到了「应用密钥」,长度 16。
        // 请求返回 202(签名检验失败),用户完全不知道该改什么。
        if k == "appid" && v.len() != 16 {
            issues.push(FieldIssue {
                key: f.key.clone(),
                level: "error",
                message: format!("应用 ID 应为 16 位,当前 {} 位", v.len()),
            });
        }
        if k == "appkey" && v.len() != 32 {
            issues.push(FieldIssue {
                key: f.key.clone(),
                level: "error",
                message: format!(
                    "应用密钥应为 32 位,当前 {} 位。\
                     注意:不是「应用ID」(16 位),也不是「APlkey」——\
                     要在有道控制台「应用总览」里点「应用密钥」的显示按钮复制完整值。",
                    v.len()
                ),
            });
        }
        // appID 必须是十六进制
        if k == "appid" && !v.chars().all(|c| c.is_ascii_hexdigit()) {
            issues.push(FieldIssue {
                key: f.key.clone(),
                level: "error",
                message: "应用 ID 应只含 0-9 和 a-f".into(),
            });
        }
    }
    issues
}

/// 判断配置是否还是模板值(用户没填过)。
///
/// UI 用它决定是否显示"尚未配置"的警告。
pub fn is_unconfigured(plugin_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for cf in discover(plugin_dir) {
        // 有校验问题(密钥长度不对等)也算"没配好"
        if !cf.issues.is_empty() {
            out.push(cf.file);
            continue;
        }
        if !cf.is_template {
            continue;
        }
        // 是模板,再判断值是否还是占位文本
        let has_placeholder = cf.fields.iter().any(|f| {
            let v = f.value.to_ascii_lowercase();
            v.contains("你的")
                || v.contains("your")
                || v.contains("xxx")
                || v.contains("示例")
                || v.contains("example")
                || f.value.trim().is_empty()
        });
        if has_placeholder {
            out.push(cf.file);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_plugin(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("omnil-plugin-cfg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn discovers_config_from_example() {
        let d = tmp_plugin("discover");
        std::fs::write(
            d.join("api.json.example"),
            r#"{"url":"http://openapi.youdao.com/api","appID":"你的应用id","appKey":"你的appkey","salt":"233"}"#,
        )
        .unwrap();

        let files = discover(&d);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file, "api.json");
        assert!(files[0].is_template, "只有 example 时应标记为模板");
        assert_eq!(files[0].fields.len(), 4);

        // appKey 必须被识别为机密
        let key = files[0].fields.iter().find(|f| f.key == "appKey").unwrap();
        assert!(key.secret, "appKey 应该是密码框");
        // url 不是机密
        let url = files[0].fields.iter().find(|f| f.key == "url").unwrap();
        assert!(!url.secret);

        let _ = std::fs::remove_dir_all(&d);
    }

    /// 保存后必须真的能读到,而且格式合法。
    #[test]
    fn write_then_read_roundtrip() {
        let d = tmp_plugin("roundtrip");
        std::fs::write(
            d.join("api.json.example"),
            r#"{"url":"http://x","appID":"placeholder","appKey":"placeholder"}"#,
        )
        .unwrap();

        write_config(
            &d,
            "api.json",
            &[
                ("appID".into(), "real-id-123".into()),
                ("appKey".into(), "real-key-456".into()),
            ],
        )
        .unwrap();

        let text = std::fs::read_to_string(d.join("api.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).expect("必须是合法 JSON");
        assert_eq!(v["appID"], "real-id-123");
        assert_eq!(v["appKey"], "real-key-456");
        // 没传的键要保持原值
        assert_eq!(v["url"], "http://x");

        let _ = std::fs::remove_dir_all(&d);
    }

    /// 填好之后不能再报"未配置"。
    #[test]
    fn configured_plugin_is_not_unconfigured() {
        let d = tmp_plugin("configured");
        std::fs::write(
            d.join("api.json.example"),
            r#"{"appID":"你的应用id","appKey":"你的appkey"}"#,
        )
        .unwrap();

        // 只有模板 → 未配置
        assert_eq!(is_unconfigured(&d), vec!["api.json".to_string()]);

        // 用**符合格式**的值填:appID 16 位十六进制,appKey 32 位。
        // 之前这里用 "abc123" 这种随便的值,配合新的长度校验
        // 会被正确判为"未配好" —— 那是校验在起作用,不是 bug。
        write_config(
            &d,
            "api.json",
            &[
                ("appID".into(), "2559011a769ce1a4".into()),
                ("appKey".into(), "0123456789abcdef0123456789abcdef".into()),
            ],
        )
        .unwrap();

        // 填完之后 → 已配置
        assert!(
            is_unconfigured(&d).is_empty(),
            "填了合法值就不该再报未配置"
        );

        let _ = std::fs::remove_dir_all(&d);
    }

    /// 数字类型的键要保持数字,不能被写成字符串。
    /// 值填了但格式不对,仍要报"未配好"。
    ///
    /// 真实场景:用户把「应用ID」(16 位)复制到了「应用密钥」里,
    /// 请求返回 202(签名检验失败),这句话不告诉用户任何信息。
    #[test]
    fn wrong_length_key_is_still_unconfigured() {
        let d = tmp_plugin("wronglen");
        std::fs::write(
            d.join("api.json.example"),
            r#"{"appID":"2559011a769ce1a4","appKey":"你的appkey"}"#,
        )
        .unwrap();

        write_config(
            &d,
            "api.json",
            &[
                ("appID".into(), "2559011a769ce1a4".into()),
                // 只有 16 位 —— 这是 appID 的长度,不是 appKey
                ("appKey".into(), "2559011a769ce1a4".into()),
            ],
        )
        .unwrap();

        assert!(
            !is_unconfigured(&d).is_empty(),
            "16 位的 appKey 必须被判为未配好"
        );

        // 校验信息里要明确指出长度问题
        let files = discover(&d);
        let issue = files[0]
            .issues
            .iter()
            .find(|i| i.key == "appKey")
            .expect("应有 appKey 的问题");
        assert!(issue.message.contains("32"), "应说明正确长度: {}", issue.message);

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn preserves_numeric_types() {
        let d = tmp_plugin("numeric");
        std::fs::write(d.join("cfg.json.example"), r#"{"port":8080,"name":"x"}"#).unwrap();

        write_config(&d, "cfg.json", &[("port".into(), "9090".into())]).unwrap();

        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("cfg.json")).unwrap()).unwrap();
        assert!(v["port"].is_number(), "port 应该还是数字类型");
        assert_eq!(v["port"], 9090);

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rejects_path_traversal() {
        let d = tmp_plugin("traversal");
        let r = write_config(&d, "../evil.json", &[]);
        assert!(r.is_err(), "必须拒绝路径穿越");
        let _ = std::fs::remove_dir_all(&d);
    }
}

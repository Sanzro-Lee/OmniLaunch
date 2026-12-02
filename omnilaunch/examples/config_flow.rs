// 验证"用户在 UI 里填配置"的完整后端流程。
//
// 模拟真实场景:插件只有 api.json.example,没有任何配置。

use omnilaunch_lib::plugin_config;

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| {
        "C:/Users/Sanzro/AppData/Roaming/OmniLaunch/plugins/yd_translation".into()
    }));

    println!("插件目录: {}", dir.display());
    if !dir.exists() {
        eprintln!("目录不存在");
        std::process::exit(1);
    }

    // 1. 发现配置项(UI 表单的数据来源)
    println!("\n[1] 发现配置项");
    let files = plugin_config::discover(&dir);
    if files.is_empty() {
        println!("  没有可配置项");
        return;
    }
    for f in &files {
        println!("  文件: {} (模板={})", f.file, f.is_template);
        for fld in &f.fields {
            println!(
                "    {:<8} secret={:<5} 当前值={:?}",
                fld.key, fld.secret, fld.value
            );
        }
    }

    // 2. 是否未配置
    println!("\n[2] 未配置检查");
    let un = plugin_config::is_unconfigured(&dir);
    println!("  未配置的文件: {un:?}");

    // 3. 模拟用户在 UI 里填值并保存
    println!("\n[3] 保存(模拟 UI 提交)");
    let values: Vec<(String, String)> = files
        .iter()
        .flat_map(|f| {
            f.fields.iter().map(|fld| {
                let v = match fld.key.as_str() {
                    "appID" => "mock-app-id".to_string(),
                    "appKey" => "mock-app-key".to_string(),
                    _ => fld.value.clone(),
                };
                (fld.key.clone(), v)
            })
        })
        .collect();

    let file = files[0].file.clone();
    match plugin_config::write_config(&dir, &file, &values) {
        Ok(()) => println!("  已保存 {}", file),
        Err(e) => {
            eprintln!("  保存失败: {e}");
            std::process::exit(2);
        }
    }

    // 4. 重新读回确认
    println!("\n[4] 读回验证");
    let after = plugin_config::discover(&dir);
    for f in &after {
        println!("  {} (模板={})", f.file, f.is_template);
        for fld in &f.fields {
            let shown = if fld.secret { "***" } else { &fld.value };
            println!("    {:<8} = {}", fld.key, shown);
        }
    }
    println!("\n  未配置: {:?}", plugin_config::is_unconfigured(&dir));

    // 5. 确认文件是合法 JSON
    let text = std::fs::read_to_string(dir.join(&file)).unwrap();
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(_) => println!("  JSON 合法 ✓"),
        Err(e) => println!("  JSON 非法 ✗: {e}"),
    }
}

// Wox 插件兼容层的独立验证。
//
// 真的起子进程跑插件 —— 单测只能验证 JSON 解析,
// 验证不了"解释器能不能找到""argv 传参对不对""cwd 对不对"。
//
// 用法: plugin_smoke <插件目录> [查询词]

use omnilaunch_lib::plugin::{self, Runtime};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("用法: plugin_smoke <插件目录> [查询词]");
        std::process::exit(1);
    }
    let dir = std::path::Path::new(&args[0]);
    let keyword = args.get(1).cloned().unwrap_or_else(|| "hello".into());

    println!("插件目录: {}", dir.display());

    let p = match plugin::load_one(dir) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("加载失败: {e}");
            std::process::exit(1);
        }
    };

    println!("  名称: {}", p.manifest.name);
    println!("  触发词: {}", p.manifest.action_keyword);
    println!("  语言: {}", p.manifest.language);
    println!("  运行方式: {:?}", p.runtime);

    if let Runtime::Unsupported(r) = &p.runtime {
        eprintln!("  不支持: {r}");
        std::process::exit(2);
    }

    println!();
    println!("查询 `{keyword}` …");
    let t0 = std::time::Instant::now();
    match plugin::query(&p, &keyword, 5000) {
        Ok(items) => {
            let ms = t0.elapsed().as_millis();
            println!("  返回 {} 条,耗时 {ms}ms", items.len());
            for (i, it) in items.iter().enumerate() {
                println!("  [{}] {}", i + 1, it.title);
                if !it.subtitle.is_empty() {
                    println!("      {}", it.subtitle);
                }
                if let Some(a) = &it.action {
                    println!("      动作: {} {:?}", a.method, a.parameters);
                }
            }
            if items.is_empty() {
                println!("  (空结果)");
            }
        }
        Err(e) => {
            eprintln!("  失败: {e}");
            std::process::exit(3);
        }
    }

    // 再测一次动作调用
    if let Ok(items) = plugin::query(&p, &keyword, 5000) {
        if let Some(action) = items.iter().find_map(|i| i.action.clone()) {
            println!();
            println!("执行动作 `{}` …", action.method);
            match plugin::invoke(&p, &action, 5000) {
                Ok(r) => println!("  返回 {} 条", r.len()),
                Err(e) => println!("  动作执行失败: {e}"),
            }
        }
    }
}

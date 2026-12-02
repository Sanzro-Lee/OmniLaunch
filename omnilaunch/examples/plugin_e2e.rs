// 插件与计算器的端到端验证。
//
// 覆盖真实调用路径:扫插件目录 → 按触发词索引 → 起子进程查询 → 解析结果。
// 单测覆盖不到"解释器能不能找到""argv 传参对不对""cwd 对不对"。

use omnilaunch_lib::calc;
use omnilaunch_lib::plugin;

fn main() {
    println!("=== 计算器 ===");
    let cases = [
        "1+2",
        "2*(3+4)",
        "100/4",
        "2^10",
        "0.1+0.2",
        "1,000+2,500",
        "3万+2万",
        "200*15%",
        "sqrt(16)",
        "１＋２",
        "6×7",
        "10%3",
        "1/0",
        "1+",
    ];
    for c in cases {
        match calc::eval(c) {
            Ok(r) => println!("  {:<16} = {}", c, r.display),
            Err(e) => println!("  {:<16} ! {}", c, e.message),
        }
    }

    println!();
    println!("=== 插件扫描 ===");
    let dirs = [
        dirs::config_dir().map(|d| d.join("OmniLaunch").join("plugins")),
        dirs::config_dir().map(|d| d.join("Wox").join("Plugins")),
    ];
    let mut all = Vec::new();
    for d in dirs.iter().flatten() {
        if !d.exists() {
            println!("  {} (不存在)", d.display());
            continue;
        }
        let found = plugin::scan(d);
        println!("  {} → {} 个插件", d.display(), found.len());
        for p in found {
            println!(
                "    {} [{}] 触发词={:?} 运行时={:?}",
                p.manifest.name, p.manifest.version, p.manifest.action_keyword, p.runtime
            );
            all.push(p);
        }
    }

    if all.is_empty() {
        println!("  (没有插件)");
        return;
    }

    println!();
    println!("=== 触发词索引 ===");
    let idx = plugin::index_by_keyword(&all);
    for (kw, ids) in &idx {
        println!("  {kw} → {ids:?}");
    }

    println!();
    println!("=== 真实查询(子进程) ===");
    for p in &all {
        if matches!(p.runtime, plugin::Runtime::Unsupported(_)) {
            continue;
        }
        let kw = "hello";
        match plugin::query(p, kw, 5000) {
            Ok(items) => {
                println!("  [{}] 查询 `{kw}` → {} 条", p.manifest.name, items.len());
                for it in &items {
                    println!("    · {} / {}", it.title, it.subtitle);
                }
            }
            Err(e) => println!("  [{}] 失败: {e}", p.manifest.name),
        }
    }
}

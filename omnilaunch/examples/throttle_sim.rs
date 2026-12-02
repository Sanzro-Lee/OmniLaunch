// 模拟用户快速敲字 + 连按回车,验证后端正版节流是否生效。
//
// 这是 411 报错的直接复现:有道配额约 0.6 次/秒,
// 前端 400ms 去抖挡不住"连击回车"和"切窗口回来"这些路径。

use std::time::Duration;

use omnilaunch_lib::plugin_throttle::{check, record, reset, Throttle, MIN_INTERVAL};

fn main() {
    let plugin = "yd_translation";
    reset();

    println!("=== 节流模拟(插件: {plugin}) ===");
    println!("限流间隔: {:?}\n", MIN_INTERVAL);

    let cases = [
        ("测试", "首次查询"),
        ("测试", "同词重复(狂按回车)"),
        ("测试", "还是同词"),
        ("你好", "改词(间隔太短)"),
        ("人工智能", "再改词"),
    ];

    for (kw, note) in cases {
        match check(plugin, kw) {
            Throttle::Allow => {
                println!("  {kw:<10} → 放行(真实请求)  [{note}]");
                // 模拟真实请求成功
                record(plugin, kw, vec![(format!("{kw} 的译文"), "翻译结果".into(), None)]);
            }
            Throttle::Cached(rows) => {
                println!("  {kw:<10} → 命中缓存({} 条)  [{note}]", rows.len());
            }
            Throttle::TooSoon { retry_after, previous } => {
                println!(
                    "  {kw:<10} → 限流,需等 {:?}(带 {} 条旧结果)  [{note}]",
                    retry_after, previous.len()
                );
            }
        }
    }

    println!("\n=== 等待 {:?} 后 ===", MIN_INTERVAL);
    std::thread::sleep(MIN_INTERVAL + Duration::from_millis(100));
    match check(plugin, "新词") {
        Throttle::Allow => println!("  新词 → 放行(间隔已过)"),
        _ => println!("  新词 → 仍被限流(异常)"),
    }

    // 验证不同插件互不影响
    println!("\n=== 其他插件不受影响 ===");
    match check("github_search", "rust") {
        Throttle::Allow => println!("  github_search → 放行(独立限流)"),
        _ => println!("  github_search → 被限流(异常:不该受影响)"),
    }
}

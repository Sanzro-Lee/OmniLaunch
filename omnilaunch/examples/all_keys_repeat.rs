// 逐个验证**所有** CapsLock 组合键的按住重复。
//
// 不要只测一个键 —— 重复走的是同一条 on_tick 路径,
// 一处坏了所有键都坏。这个例子把所有可重复键跑一遍。

use std::time::{Duration, Instant};

use omnilaunch_lib::hotkey::caps_layer::{
    Action, CapsLayer, Disposition, Key, KeyEvent, REPEAT_DELAY, REPEAT_INTERVAL, TAP_TIMEOUT,
};

fn down(k: Key) -> KeyEvent {
    KeyEvent { key: k, down: true, injected: false }
}
fn up(k: Key) -> KeyEvent {
    KeyEvent { key: k, down: false, injected: false }
}

/// 按住某个键 hold_ms,返回(首次是否执行, 重复次数, 实际动作名)
fn hold(layer: &mut CapsLayer, key: Key, hold_ms: u64) -> (bool, u32, String) {
    let t0 = Instant::now();

    // 长按 CapsLock 进入修饰模式
    layer.handle(down(Key::CapsLock), t0);
    let mut t = t0;
    while t.duration_since(t0) < TAP_TIMEOUT + Duration::from_millis(20) {
        t += Duration::from_millis(10);
        layer.on_tick(t);
    }

    let press = t;
    let d = layer.handle(down(key), press);
    let (first, name) = match d {
        Disposition::Emit(a) => (true, format!("{a:?}")),
        _ => (false, String::from("-")),
    };

    let mut repeats = 0u32;
    let mut tt = press;
    let deadline = press + Duration::from_millis(hold_ms);
    let mut last = String::new();
    while tt < deadline {
        tt += Duration::from_millis(10);
        if let Some(a) = layer.on_tick(tt) {
            repeats += 1;
            last = format!("{a:?}");
        }
    }

    // 松开,验证停止
    layer.handle(up(key), deadline);
    let after = layer.on_tick(deadline + Duration::from_secs(1));
    if after.is_some() {
        repeats = u32::MAX; // 标记为"松手还在跑"
    }

    let shown = if name == "-" { last } else { name };
    (first, repeats, shown)
}

/// 从 Debug 输出里提取可读的键名
fn short(debug: &str) -> String {
    if let Some(i) = debug.find("key: ") {
        let rest = &debug[i + 5..];
        let end = rest.find(',').unwrap_or(rest.len());
        return rest[..end].trim().to_string();
    }
    // 非 SendKey 的动作
    let s = debug.trim_start_matches("Emit(").trim_end_matches(')');
    s.split(' ')
        .next()
        .unwrap_or(s)
        .to_string()
}

fn main() {
    let keys = [
        // 行内
        ("A", Key::A, "Home"),
        ("E", Key::E, "End"),
        ("B", Key::B, "Left"),
        ("F", Key::F, "Right"),
        // 行间
        ("N", Key::N, "Down"),
        ("P", Key::P, "Up"),
        // Vim 四方向
        ("H", Key::H, "Left"),
        ("J", Key::J, "Down"),
        ("K", Key::K, "Up"),
        ("L", Key::L, "Right"),
        // 按词
        ("W", Key::W, "Right(ctrl)"),
        ("Q", Key::Q, "Left(ctrl)"),
        // 文档边界
        ("U", Key::U, "Home"),
        ("I", Key::I, "End"),
        // 翻页
        (",", Key::Comma, "PageUp"),
        (".", Key::Period, "PageDown"),
        ("O", Key::O, "PageUp"),
        // 删除
        ("D", Key::D, "Delete"),
        ("Backspace", Key::Backspace, "DeleteLine"),
    ];

    println!("按住 1000ms 实测(REPEAT_DELAY={REPEAT_DELAY:?}, INTERVAL={REPEAT_INTERVAL:?})");
    println!("{}", "=".repeat(72));
    println!(
        "{:<12} {:<8} {:<14} {:>6} {:>7}  {}",
        "键", "期望", "实际", "首次", "重复", "判定"
    );
    println!("{}", "-".repeat(72));

    let mut fails = Vec::new();

    for (label, key, expect) in keys {
        let mut layer = CapsLayer::with_defaults();
        let (first, repeats, action) = hold(&mut layer, key, 1000);

        let actual = short(&action);
        let ok_action = actual.eq_ignore_ascii_case(expect)
            || actual.starts_with(&expect[..expect.len().min(4)]);
        let ok_first = first;
        let ok_repeat = repeats != u32::MAX && repeats >= 15;
        let ok = ok_action && ok_first && ok_repeat;

        if !ok {
            fails.push((label, actual.clone(), repeats, first));
        }

        let repeat_str = if repeats == u32::MAX {
            "松手仍跑".to_string()
        } else {
            repeats.to_string()
        };

        println!(
            "{:<12} {:<8} {:<14} {:>6} {:>7}  {}",
            label,
            expect,
            actual,
            if first { "是" } else { "否" },
            repeat_str,
            if ok { "OK" } else { "失败" }
        );
    }

    println!("{}", "=".repeat(72));
    if fails.is_empty() {
        println!("全部 {} 个键:按下即执行 + 按住持续重复 + 松开即停", keys.len());
    } else {
        println!("{} 个键有问题:", fails.len());
        for (label, action, repeats, first) in &fails {
            println!(
                "  {label}: 实际={action} 重复={repeats} 首次={first}"
            );
        }
        std::process::exit(1);
    }
}

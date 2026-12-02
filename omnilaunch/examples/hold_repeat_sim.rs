// 按住 CapsLock+J 的重复行为实测。
//
// ## 为什么需要真机测试
//
// 单测只能验证 `on_tick` 返回了动作。验证不了:
//   - 定时器线程有没有真的在跑
//   - 返回值有没有被丢(这就是修复前的 bug:`let _ = on_tick(...)`)
//   - SendInput 产生的 Down 事件会不会被自己的钩子再拦一次
//
// ## 做法
//
// 不用真键盘。直接调 `CapsLayer::handle` 喂事件,自己驱动 `on_tick`,
// 统计 1 秒内产生了多少个动作 —— 等价于钩子线程实际会发生什么。
// 唯一不做的是真的发按键,因为那会往当前窗口乱打字。
//
// 用法: hold_repeat_sim [按住时长ms]

use std::time::{Duration, Instant};

use omnilaunch_lib::hotkey::caps_layer::{
    CapsLayer, Disposition, Key, KeyEvent, REPEAT_DELAY, REPEAT_INTERVAL, TAP_TIMEOUT,
};

fn down(k: Key) -> KeyEvent {
    KeyEvent {
        key: k,
        down: true,
        injected: false,
    }
}
fn up(k: Key) -> KeyEvent {
    KeyEvent {
        key: k,
        down: false,
        injected: false,
    }
}

fn main() {
    let hold_ms: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000);

    println!("=== 模拟按住 CapsLock+J 共 {hold_ms}ms ===");
    println!(
        "    延迟 {:?} / 间隔 {:?}",
        REPEAT_DELAY, REPEAT_INTERVAL
    );

    let mut layer = CapsLayer::with_defaults();
    let t0 = Instant::now();

    // 1. 长按 CapsLock 超过阈值
    let d = layer.handle(down(Key::CapsLock), t0);
    println!("  CapsLock down → {d:?}");

    // 驱动 tick 直到进入修饰模式
    let mut t = t0;
    while t.duration_since(t0) < TAP_TIMEOUT + Duration::from_millis(20) {
        t += Duration::from_millis(10);
        layer.on_tick(t);
    }
    println!("  修饰模式已激活: {}", layer.modifier_active());

    // 2. 按下 J
    let press_at = t;
    let d = layer.handle(down(Key::J), press_at);
    let mut total = match d {
        Disposition::Emit(_) => 1,
        _ => 0,
    };
    println!("  J down → {d:?}(计数 {total})");

    // 3. 模拟定时器以 10ms 轮询,直到 hold_ms
    let deadline = press_at + Duration::from_millis(hold_ms);
    let mut repeat_at: Vec<Duration> = Vec::new();

    let mut tick_t = press_at;
    while tick_t < deadline {
        tick_t += Duration::from_millis(10);
        if let Some(_a) = layer.on_tick(tick_t) {
            total += 1;
            repeat_at.push(tick_t.duration_since(press_at));
        }
    }

    println!();
    println!("  按住期间共产生 {total} 次动作");
    println!("  重复次数(不含首次按下): {}", repeat_at.len());
    if let Some(first) = repeat_at.first() {
        println!("  首次重复延迟: {}ms", first.as_millis());
        let ok = *first >= REPEAT_DELAY;
        println!(
            "    期望 >= {}ms → {}",
            REPEAT_DELAY.as_millis(),
            if ok { "OK" } else { "FAIL" }
        );
    }
    if repeat_at.len() >= 2 {
        let gaps: Vec<u128> = repeat_at
            .windows(2)
            .map(|w| (w[1] - w[0]).as_millis())
            .collect();
        let avg = gaps.iter().sum::<u128>() / gaps.len() as u128;
        println!("  平均间隔: {avg}ms(期望约 {})", REPEAT_INTERVAL.as_millis());
    }

    // 4. 松开 J
    let d = layer.handle(up(Key::J), deadline);
    println!();
    println!("  J up → {d:?}");
    println!("  仍在按住: {}", layer.is_holding());

    // 5. 松开后确认不再重复
    let after = layer.on_tick(deadline + Duration::from_secs(1));
    println!(
        "  松开后再 tick: {}",
        match after {
            None => "无动作 OK",
            Some(_) => "仍在重复 FAIL",
        }
    );

    // 6. 理论值对比
    //
    // 按住 T 毫秒:首次在 REPEAT_DELAY 后触发,之后每 REPEAT_INTERVAL 一次。
    // 理论次数 = 1(按下) + floor((T - DELAY) / INTERVAL)
    let expect = if hold_ms > REPEAT_DELAY.as_millis() as u64 {
        1 + (hold_ms - REPEAT_DELAY.as_millis() as u64) / REPEAT_INTERVAL.as_millis() as u64
    } else {
        1
    };
    println!();
    println!("  理论值约 {expect} 次,实际 {total} 次");
    let diff = (total as i64 - expect as i64).abs();
    if diff <= 2 {
        println!("  偏差 {diff},合理(10ms 轮询粒度)");
    } else {
        println!("  偏差 {diff},超出预期");
        std::process::exit(1);
    }

    // 7. 额外验证:窗口管理动作不该重复
    println!();
    println!("=== 对照:按住 CapsLock+F1(左半屏)===");
    let mut l2 = CapsLayer::with_defaults();
    l2.handle(down(Key::CapsLock), t0);
    let mut t = t0;
    while t.duration_since(t0) < TAP_TIMEOUT + Duration::from_millis(20) {
        t += Duration::from_millis(10);
        l2.on_tick(t);
    }
    let d = l2.handle(down(Key::F1), t);
    println!("  F1 down → {d:?}");
    println!("  进入按住状态: {} (期望 false)", l2.is_holding());

    let mut f1_repeats = 0;
    let mut tt = t;
    while tt < t + Duration::from_millis(hold_ms) {
        tt += Duration::from_millis(10);
        if l2.on_tick(tt).is_some() {
            f1_repeats += 1;
        }
    }
    println!("  重复 {f1_repeats} 次(期望 0)");
    if f1_repeats != 0 {
        std::process::exit(1);
    }
}

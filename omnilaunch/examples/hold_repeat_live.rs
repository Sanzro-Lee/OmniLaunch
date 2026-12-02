// 真机验证:按住 CapsLock+J 时光标是否持续移动。
//
// 这个例子不发按键(会往当前窗口乱打字),而是**计数**:
// 把真实的 SendInput 调用换成一个计数器,验证钩子线程
// 确实在按节奏产出动作。
//
// 与 hold_repeat_sim 的区别:那个是自己驱动 on_tick,
// 这个用真实的后台线程 + 真实时间,验证定时器线程活着。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use omnilaunch_lib::hotkey::caps_layer::{
    CapsLayer, Disposition, Key, KeyEvent, REPEAT_DELAY, REPEAT_INTERVAL, TAP_TIMEOUT,
};

fn main() {
    let hold_ms: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1500);

    println!("=== 真实线程 + 真实时间:按住 CapsLock+J {hold_ms}ms ===");

    let layer = Arc::new(parking_lot::Mutex::new(CapsLayer::with_defaults()));
    let fired = Arc::new(AtomicU32::new(0));

    // 复刻生产环境的定时器线程:10ms 轮询
    let l2 = layer.clone();
    let f2 = fired.clone();
    let stop = Arc::new(AtomicU32::new(0));
    let s2 = stop.clone();

    let ticker = std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(10));
            if s2.load(Ordering::Relaxed) == 1 {
                return;
            }
            let action = {
                let mut g = l2.lock();
                g.on_tick(Instant::now())
            };
            if action.is_some() {
                f2.fetch_add(1, Ordering::Relaxed);
            }
        }
    });

    let down = |k| KeyEvent { key: k, down: true, injected: false };
    let up = |k| KeyEvent { key: k, down: false, injected: false };

    // 长按 CapsLock
    layer.lock().handle(down(Key::CapsLock), Instant::now());
    std::thread::sleep(TAP_TIMEOUT + Duration::from_millis(50));

    let active = layer.lock().modifier_active();
    println!("  修饰模式: {active}");
    if !active {
        eprintln!("  FAIL: 进入修饰模式失败");
        stop.store(1, Ordering::Relaxed);
        std::process::exit(1);
    }

    // 按下 J
    let t0 = Instant::now();
    let d = layer.lock().handle(down(Key::J), t0);
    let first = matches!(d, Disposition::Emit(_));
    println!("  首次按下执行: {first}");

    // 真实等待 hold_ms
    std::thread::sleep(Duration::from_millis(hold_ms));

    let repeats = fired.load(Ordering::Relaxed);
    let total = repeats + if first { 1 } else { 0 };

    // 松开
    layer.lock().handle(up(Key::J), Instant::now());
    std::thread::sleep(Duration::from_millis(200));
    let after_release = fired.load(Ordering::Relaxed);

    stop.store(1, Ordering::Relaxed);
    ticker.join().ok();

    println!();
    println!("  按住期间动作总数: {total}(首次 1 + 重复 {repeats})");
    println!("  松开后 200ms 内新增: {}", after_release - repeats);

    let expect = 1 + (hold_ms.saturating_sub(REPEAT_DELAY.as_millis() as u64))
        / REPEAT_INTERVAL.as_millis() as u64;
    println!("  理论值: {expect}");
    println!(
        "  实际速率: {:.1} 次/秒(期望 {:.1})",
        total as f64 / (hold_ms as f64 / 1000.0),
        1000.0 / REPEAT_INTERVAL.as_millis() as f64
    );

    let diff = (total as i64 - expect as i64).abs();
    println!();
    if diff <= 3 && after_release == repeats && first {
        println!("  通过");
    } else {
        println!("  失败(偏差 {diff},松开后新增 {})", after_release - repeats);
        std::process::exit(1);
    }
}

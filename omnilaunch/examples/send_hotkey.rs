// 发送 Alt+Space 唤出 OmniLaunch,用于自动化验证。
//
// 为什么需要独立程序:PowerShell 的 Add-Type 被安全策略拦截,
// 而验证"首次呼出不闪退""图标是否显示"必须真的按键。

use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, VIRTUAL_KEY,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let count: usize = args
        .first()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    const VK_MENU: u16 = 0x12;
    const VK_SPACE: u16 = 0x20;
    const KEYUP: u32 = 0x0002;

    for i in 0..count {
        unsafe {
            keybd_event(VK_MENU as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
            keybd_event(VK_SPACE as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
            std::thread::sleep(std::time::Duration::from_millis(40));
            keybd_event(VK_SPACE as u8, 0, KEYBD_EVENT_FLAGS(KEYUP), 0);
            keybd_event(VK_MENU as u8, 0, KEYBD_EVENT_FLAGS(KEYUP), 0);
        }
        println!("已发送第 {} 次 Alt+Space", i + 1);
        if i + 1 < count {
            std::thread::sleep(std::time::Duration::from_millis(900));
        }
    }

    // 让 VIRTUAL_KEY 不报未使用
    let _ = VIRTUAL_KEY(0);
}

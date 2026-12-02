//! 强制前台激活。
//!
//! ## 为什么 Tauri 的 `set_focus()` 不够
//!
//! Windows 有「前台锁」(foreground lock):只有**当前拥有前台窗口的进程**,
//! 或刚收到用户输入的进程,才能调用 `SetForegroundWindow` 把别的窗口提到前台。
//! 其余进程的调用会被**静默忽略**——不报错,只是没效果。
//!
//! 启动器正好踩这个坑:它是托盘/热键唤起的,那个瞬间我们的进程
//! 没有前台权限,`set_focus()` 返回 Ok 但窗口其实没拿到键盘焦点。
//! 结果就是:**搜索框显示了,打不了字,Esc 也没反应**。
//!
//! ## 绕过方式
//!
//! 微软官方给的合法手段是 `AttachThreadInput`:把当前线程的输入队列
//! 临时挂到前台窗口所属线程上,此时我们「共享」了对方的前台权限,
//! `SetForegroundWindow` 就能生效。用完立刻 detach。
//!
//! 这不是破解什么,是 Windows 文档里明确记载的 API 用法
//! (参见 `SetForegroundWindow` 文档的 Remarks 段)。
//! 输入法、屏幕取词、截图工具都用这一套。

#[cfg(windows)]
pub fn force_foreground(hwnd_raw: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);

    unsafe {
        // 已最小化先恢复,否则 SetForegroundWindow 对它是无效的
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }

        let fg = GetForegroundWindow();
        let fg_thread = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let our_thread = GetCurrentThreadId();
        let target_thread = GetWindowThreadProcessId(hwnd, None);

        // 挂到前台线程的输入队列,继承它的前台权限
        let attached_fg = if fg_thread != 0 && fg_thread != our_thread {
            AttachThreadInput(our_thread, fg_thread, true).as_bool()
        } else {
            false
        };
        // 同时挂到目标窗口线程,保证 SetFocus 能落到它的输入队列
        let attached_target = if target_thread != 0 && target_thread != our_thread {
            AttachThreadInput(our_thread, target_thread, true).as_bool()
        } else {
            false
        };

        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        if attached_target {
            let _ = AttachThreadInput(our_thread, target_thread, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(our_thread, fg_thread, false);
        }
    }
}

#[cfg(not(windows))]
pub fn force_foreground(_hwnd_raw: isize) {}

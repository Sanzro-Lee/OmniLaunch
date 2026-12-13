//! OmniLaunch 应用外壳。
//!
//! 三层结构:
//! - [`state`]:全局状态(索引、搜索器、插件表、配置)
//! - [`commands`]:前端通过 `invoke` 调用的命令
//! - 本文件:启动流程、托盘、窗口管理、热键接线

pub mod calc;
pub mod plugin;
pub mod plugin_throttle;
pub mod plugin_config;
pub mod commands;
pub mod win_focus;
pub mod config;
pub mod hotkey;
pub mod platform;
pub mod state;

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use state::AppState;

/// 统一错误/结果类型(供各模块 `crate::Result` 使用)。
pub use omnilaunch_core::{Error, Result};

/// 主窗口标签
pub const MAIN_WINDOW: &str = "main";
pub const SETTINGS_WINDOW: &str = "settings";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            // 第二个实例被启动时,把已有窗口调出来
            show_launcher(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // 必须在 setup 里调用 global_shortcut() 之前注册插件,否则
        // `state() called before manage()` panic。
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();

            // ---- 0. 不占 Dock ----
            //
            // Info.plist 里已有 `LSUIElement = true`,但 Tauri 在创建
            // 窗口 / 激活应用时会把 activation policy 拉回 `Regular`,
            // 于是 Dock 里冒出图标 —— 这对一个常驻后台的启动器来说是
            // 明显干扰(用户以为多开了一个 App)。
            //
            // `Accessory` 是 macOS 原生语义:"有 UI 但不算普通应用",
            // 不出现在 Dock、不出现在 Cmd+Tab,但能正常显示窗口和
            // 接收键盘输入。必须显式设置,不能只靠 plist。
            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            // ---- 1. 状态 ----
            let cfg = config::load_or_default();
            let state = Arc::new(AppState::new(cfg)?);
            app.manage(state.clone());

            if state.config.read().clipboard.enabled {
                let st = state.clone();
                std::thread::Builder::new().name("omnilaunch-clipboard".into()).spawn(move || {
                    let mut last = String::new();
                    loop {
                        if let Ok(mut clipboard) = arboard::Clipboard::new() {
                            if let Ok(text) = clipboard.get_text() {
                                if !text.is_empty() && text != last {
                                    last = text.clone();
                                    let limit = st.config.read().clipboard.max_items.max(1);
                                    let mut history = st.clipboard_history.write();
                                    history.push_front(text);
                                    history.truncate(limit);
                                }
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(800));
                    }
                })?;
            }

            // Align the OS login entry with the persisted preference on every launch.
            use tauri_plugin_autostart::ManagerExt;
            if state.config.read().general.launch_at_login {
                if let Err(e) = app.autolaunch().enable() {
                    log::warn!("启用开机自启失败: {e}");
                }
            } else if let Err(e) = app.autolaunch().disable() {
                log::debug!("清理开机自启项失败: {e}");
            }

            // ---- 2. 索引构建(后台,不阻塞首帧)----
            {
                let st = state.clone();
                let h = handle.clone();
                std::thread::Builder::new()
                    .name("omnilaunch-index-build".into())
                    .spawn(move || {
                        let h_prog = h.clone();
                        let res = st.build_index_with_progress(&|msg| {
                            let _ = h_prog.emit("index:progress", msg);
                        });
                        if let Err(e) = res {
                            log::error!("索引构建失败: {e}");
                            let _ = h.emit("index:error", e.to_string());
                            return;
                        }
                        let _ = h.emit("index:ready", st.stats());
                    })?;
            }

            // Periodic reconciliation keeps changes visible on every platform
            // and repairs events missed by native watchers, including USN Journal.
            {
                let st = state.clone();
                let h = handle.clone();
                std::thread::Builder::new()
                    .name("omnilaunch-index-refresh".into())
                    .spawn(move || loop {
                        let interval = st.config.read().index.watch_interval_ms.max(30_000);
                        std::thread::sleep(std::time::Duration::from_millis(interval));
                        match st.refresh_index() {
                            Ok(()) => { let _ = h.emit("index:ready", st.stats()); }
                            Err(e) => log::warn!("后台索引刷新失败: {e}"),
                        }
                    })?;
            }

            // ---- 3. 托盘 ----
            build_tray(&handle)?;

            // ---- 4. 全局热键(Alt+Space / Cmd+Space 冲突时回退)----
            hotkey::register_global(&handle)?;

            // ---- 5. CapsLock 层 ----
            // 失败不致命:用户可能没给 mac 的辅助功能权限,或被 Wayland 拒绝。
            // 必须把原因告诉前端,不能静默。
            //
            // 关键:CapsRuntime 句柄**必须保活**。它的 Drop 会摘掉键盘钩子,
            // 所以存到 AppState 里(而不是让它作为局部变量被立即丢弃——
            // 那样钩子装上就立刻摘,日志里会看到「已安装」紧跟「已摘除」)。
            {
                let h = handle.clone();
                // 从配置读取绑定表,而不是用硬编码默认值。
                // 曾经硬编码导致用户改 config.toml 完全不生效。
                let bindings = state.config.read().caps.bindings.clone();
                match hotkey::install_caps_layer(&bindings, move |action| {
                    let _ = h.emit("caps:action", &action);
                }) {
                    Ok(guard) => {
                        state.keep_caps_alive(guard);
                        log::info!("CapsLock 层已启用");
                        let _ = handle.emit("caps:ready", true);
                    }
                    Err(e) => {
                        log::warn!("CapsLock 层不可用: {e}");
                        let _ = handle.emit("caps:unavailable", e.to_string());
                    }
                }
            }

            // ---- 6. 主窗口:失焦即隐藏(Wox/Spotlight 的标准手感)----
            if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
                let h = handle.clone();
                win.on_window_event(move |event| {
                    if let WindowEvent::Focused(false) = event {
                        // 只在「作为启动器弹出」时自动隐藏;
                        // 用户在设置页操作时不该被打断。
                        if let Some(st) = h.try_state::<Arc<AppState>>() {
                            if !st.panel_mode() {
                                return;
                            }
                            // 刚显示的 250ms 内忽略失焦。
                            //
                            // 窗口从 show() 到真正成为前台窗口之间,
                            // Windows 可能先投递一次 Focused(false)
                            // (WebView 子窗口尚未就绪)。这期间藏窗会让
                            // 用户看到"闪一下就没了"。
                            // 600ms:首次 WebView2 初始化实测会拖到 500ms 上下,
                            // 250ms 不够(真实复现过)。再长就影响手感了。
                            if st.since_shown_ms() < 600 {
                                log::debug!("忽略刚显示时的失焦事件(启动过渡期)");
                                return;
                            }

                            // ---- 延迟确认失焦 ----
                            //
                            // 不能立刻隐藏:远程桌面(UU/ToDesk/向日葵)和
                            // 部分输入法会周期性抢占前台,产生短暂的真实
                            // Focused(false)。立刻隐藏就表现为
                            // 「刚弹出来自己又没了」。
                            //
                            // 容忍期 350ms:期间焦点回来了就不隐藏。
                            // 足够吃掉远程会话的抖动,又短到点别处时仍然跟手。
                            let h2 = h.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(350));
                                let a = h2.clone();
                                let _ = h2.run_on_main_thread(move || {
                                    let Some(st) = a.try_state::<Arc<AppState>>() else { return };
                                    if !st.panel_mode() {
                                        return;
                                    }
                                    if let Some(w) = a.get_webview_window(MAIN_WINDOW) {
                                        if w.is_focused().unwrap_or(false) {
                                            log::debug!("失焦后焦点已恢复,判定为抖动,不隐藏");
                                            return;
                                        }
                                        log::info!("失焦确认,隐藏启动器");
                                        let _ = a.emit("launcher:should-hide", ());
                                    }
                                });
                            });
                        }
                    }
                });
            }

            log::info!("OmniLaunch 启动完成");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::search,
            commands::get_plugin_config,
            commands::save_plugin_config,
            commands::list_triggers,
            commands::calculate,
            commands::query_plugin,
            commands::invoke_plugin,
            commands::install_plugin,
            commands::uninstall_plugin,
            commands::set_plugin_enabled,
            commands::file_icon,
            commands::open_result,
            commands::reveal_in_folder,
            commands::get_stats,
            commands::get_clipboard_history,
            commands::copy_clipboard_history,
            commands::check_for_updates,
            commands::install_update,
            commands::rebuild_index,
            commands::get_config,
            commands::save_config,
            commands::list_plugins,
            commands::set_panel_mode,
            commands::hide_launcher,
            commands::resolve_trigger_query,
            commands::get_env_info,
            commands::wayland_xkb_path,
            commands::set_caps_paused,
            commands::caps_paused,
        ])
        .run(tauri::generate_context!())
        .expect("OmniLaunch 启动失败");
}

fn init_logging() {
    // 日志写 stderr;发布版用户可以 `OMNILAUNCH_LOG=debug omnilaunch` 看细节
    let mut builder = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,omnilaunch=debug"),
    );
    builder.format_timestamp_millis();
    let _ = builder.try_init();
}

/// 构建托盘图标与菜单。
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "打开搜索 (Alt+Space)", true, None::<&str>)?;
    let rebuild = MenuItem::with_id(app, "rebuild", "重建索引", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", "暂停 CapsLock 层", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "设置…", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "退出 OmniLaunch", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &rebuild, &pause, &sep, &settings, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("OmniLaunch")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_launcher(app),
            "rebuild" => {
                if let Some(st) = app.try_state::<Arc<AppState>>() {
                    let st = st.inner().clone();
                    let h = app.clone();
                    std::thread::spawn(move || {
                        let _ = st.rebuild_index();
                        let _ = h.emit("index:ready", st.stats());
                    });
                }
            }
            "pause" => {
                if let Some(st) = app.try_state::<Arc<AppState>>() {
                    let now = !st.caps_paused();
                    st.set_caps_paused(now);
                    hotkey::set_caps_paused(now);
                    let _ = app.emit("caps:paused", now);
                }
            }
            "settings" => open_settings(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键单击托盘 = 打开搜索
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_launcher(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

/// 唤出搜索框。
///
/// 关键:Windows 上必须 `set_focus` 才能拿到键盘输入;
/// macOS 上非激活窗口拿不到焦点,需要 `app.set_activation_policy` 或
/// `NSApp.activate`。Tauri 的 `set_focus` 已封装,这里直接用。
pub fn show_launcher(app: &AppHandle) {
    // ---- 开关行为:已显示则隐藏 ----
    //
    // 标准启动器手感(Spotlight / Alfred / Wox 一致):
    // 第一次按唤出,再按一次收起。不做 toggle 的话,
    // 窗口开着时按热键会"重新显示一次"(视觉上闪动,且状态被重置)。
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let visible = w.is_visible().unwrap_or(false);
        let focused = w.is_focused().unwrap_or(false);
        if visible && focused {
            log::info!("启动器已显示且聚焦,按热键 → 隐藏");
            hide_launcher(app);
            return;
        }
    }

    // ---- 隐藏后冷却 ----
    //
    // `失焦确认` 到 `用户下次按键` 之间没有互斥:用户点别处让窗口消失,
    // 紧接着(或在远程会话里延迟地)按下热键,会出现"刚消失又弹出来",
    // 手感上像是按了两次。
    //
    // 200ms 冷却:隐藏后这么短时间内到达的热键视为同一次交互的尾巴,忽略。
    // 只对「隐藏」方向生效 —— 正常呼出不受影响。
    if let Some(st) = app.try_state::<Arc<AppState>>() {
        if st.since_hidden_ms() < 200 {
            log::debug!("隐藏后 {}ms 内的热键,忽略", st.since_hidden_ms());
            return;
        }
    }

    // 注意顺序:`panel_mode` 不能在这里置 true。
    //
    // 首次呼出时窗口从未显示过,`ShowWindow` 之后 Windows 会投递一个
    // `Focused(false)`(窗口还没真正激活)。若那一刻 `panel_mode` 已是 true,
    // 失焦处理器会立刻发 `should-hide` 把窗口藏起来 ——
    // 用户看到的就是"闪现一下就消失",第二次才正常(此时已有焦点缓存)。
    //
    // 所以改为:先显示并抢焦点,确认拿到焦点后才打开 panel_mode。
    // 见本函数末尾。
    let win = match app.get_webview_window(MAIN_WINDOW) {
        Some(w) => w,
        None => {
            // 窗口被关掉了(用户点了 X),重建一个
            match WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App("index.html".into()))
                .title("OmniLaunch")
                .inner_size(720.0, 460.0)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .resizable(false)
                .shadow(true)
                .center()
                .visible(false)
                .build()
            {
                Ok(w) => w,
                Err(e) => {
                    log::error!("重建主窗口失败: {e}");
                    return;
                }
            }
        }
    };

    // 每次弹出都重新居中,适应多显示器与分辨率变化
    let _ = win.center();
    let _ = win.show();
    let _ = win.unminimize();

    // 关键:仅靠 Tauri 的 set_focus() 在 Windows 上**经常无效**。
    // 前台锁会静默吞掉 SetForegroundWindow,结果是窗口可见但拿不到键盘焦点,
    // 用户表现为「能看见搜索框但打不了字、Esc 也关不掉」。
    // 这里用 AttachThreadInput 绕过前台锁(Windows 文档记载的合法用法),
    // 再叠一次 WebView 层的 focus(),两条路都走一遍。
    #[cfg(windows)]
    {
        if let Ok(h) = win.hwnd() {
            win_focus::force_foreground(h.0 as isize);
        }
    }
    let _ = win.set_focus();

    if let Some(st) = app.try_state::<Arc<AppState>>() {
        // 记录显示时刻:给失焦处理器一个"刚显示,先别急着藏"的依据
        st.mark_shown();
        st.set_panel_mode(true);
    }

    // ---- 延迟再抢一次前台 ----
    //
    // 首次呼出时,上面那次 force_foreground 往往**抢不到**:
    // 那一刻 WebView2 子窗口还在初始化,激活请求被它随后的
    // 初始化流程冲掉,窗口最终停在"可见但非前台"的状态。
    // 系统于是在 ~1 秒后补发 Focused(false),被当成"用户点了别处"
    // → 隐藏。这就是"第一次闪一下就消失"。
    //
    // 所以在窗口稳定后再抢一次。用 `run_on_main_thread` 排到
    // 消息循环里执行 —— 直接在新线程调用会有 HWND 线程亲和性问题。
    //
    // 三次:60ms(WebView 刚建好)、180ms(布局完成)、400ms(兜底)。
    // 窗口在中间被隐藏时,后续几次是空操作,无副作用。
    let app2 = app.clone();
    std::thread::spawn(move || {
        for delay in [60u64, 180, 400] {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let a = app2.clone();
            let r = app2.run_on_main_thread(move || {
                let Some(st) = a.try_state::<Arc<AppState>>() else {
                    log::debug!("延迟抢焦点: 无 AppState");
                    return;
                };
                // 已被用户关掉就别再抢(否则「Esc 关闭」后窗口又冒出来)
                if !st.panel_mode() {
                    log::debug!("延迟抢焦点: panel_mode 已关,跳过");
                    return;
                }
                let Some(w) = a.get_webview_window(MAIN_WINDOW) else {
                    log::debug!("延迟抢焦点: 找不到窗口");
                    return;
                };
                let vis = w.is_visible().unwrap_or(false);
                if !vis {
                    log::debug!("延迟抢焦点: 窗口不可见,跳过");
                    return;
                }
                let _ = w.set_focus();
                #[cfg(windows)]
                {
                    if let Ok(h) = w.hwnd() {
                        win_focus::force_foreground(h.0 as isize);
                    }
                }
                log::debug!("延迟抢焦点: 已执行 focus + force_foreground");
            });
            if let Err(e) = r {
                log::warn!("延迟抢焦点调度失败: {e}");
            }
        }
    });

    let _ = win.emit("launcher:shown", ());
    log::info!("启动器已显示");
}

/// 打开(或聚焦)设置窗口。
///
/// 设置页是**独立窗口**,不是塞进启动器浮层。原因:
/// - 启动器窗口 720×460 且无边框,放表单会挤成一团;
/// - 启动器有「失焦即隐藏」逻辑,在设置页点一下别处就消失了;
/// - 设置需要可缩放、可最小化,这是普通窗口的行为。
pub fn open_settings(app: &AppHandle) {
    if let Some(st) = app.try_state::<Arc<AppState>>() {
        // 设置窗口打开期间,启动器不再因失焦自动隐藏
        st.set_panel_mode(false);
    }

    if let Some(win) = app.get_webview_window(SETTINGS_WINDOW) {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }

    // 窗口可能被用户关掉了,重新建一个
    match WebviewWindowBuilder::new(app, SETTINGS_WINDOW, WebviewUrl::App("settings.html".into()))
        .title("OmniLaunch 设置")
        .inner_size(800.0, 660.0)
        .min_inner_size(700.0, 500.0)
        .resizable(true)
        .decorations(true)
        .center()
        .build()
    {
        Ok(win) => {
            let _ = win.set_focus();
        }
        Err(e) => log::error!("创建设置窗口失败: {e}"),
    }
}

pub fn hide_launcher(app: &AppHandle) {
    if let Some(st) = app.try_state::<Arc<AppState>>() {
        st.set_panel_mode(false);
        st.mark_hidden();
    }
    if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
        let _ = win.hide();
    }
    log::info!("启动器已隐藏");
}

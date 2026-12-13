//! 前端可调用的命令。
//!
//! 命名约定:`snake_case`(前端 `invoke("get_stats")`),
//! 返回 `Result<T, String>` —— Tauri 要求错误可序列化,`anyhow::Error` 不行。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

static ACTIVE_PLUGIN_RUNS: AtomicUsize = AtomicUsize::new(0);
const MAX_CONCURRENT_PLUGIN_RUNS: usize = 4;

fn reserve_plugin_slot(active: &AtomicUsize, maximum: usize) -> bool {
    active
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < maximum).then_some(n + 1)
        })
        .is_ok()
}

fn acquire_plugin_run() -> Result<PluginRunPermit<'static>, String> {
    try_acquire_plugin_run(&ACTIVE_PLUGIN_RUNS, MAX_CONCURRENT_PLUGIN_RUNS)
        .ok_or_else(|| "插件正在忙，请稍后重试".to_string())
}

fn try_acquire_plugin_run(active: &AtomicUsize, maximum: usize) -> Option<PluginRunPermit<'_>> {
    reserve_plugin_slot(active, maximum).then(|| PluginRunPermit { active })
}

use serde::Serialize;
use tauri::{AppHandle, State};

use omnilaunch_core::search::Ranked;
use omnilaunch_core::Source;

use crate::config::Config;
use crate::state::AppState;

type St<'a> = State<'a, Arc<AppState>>;

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub results: Vec<Ranked>,
    /// 本次查询耗时(微秒),UI 可以显示出来当彩蛋
    pub elapsed_us: u128,
    /// 是否走的是插件触发词路径
    pub plugin_mode: bool,
}

/// 执行搜索。
///
/// 前端每次输入变化都会调,所以这个函数必须**极快**。
/// 索引是只读快照,搜索路径无任何分配/加锁以外的开销。
#[tauri::command]
pub async fn search(state: St<'_>, query: String) -> Result<SearchResponse, String> {
    let st = state.inner().clone();
    // Tauri 的同步命令跑在 IPC 线程上,100ms 以上会卡 UI。
    // 用 spawn_blocking 移到线程池。
    let out = tokio_spawn_blocking(move || {
        let t0 = std::time::Instant::now();
        let q = query.trim();
        if q.is_empty() {
            return SearchResponse {
                results: Vec::new(),
                elapsed_us: 0,
                plugin_mode: false,
            };
        }
        let mut results = st.engine.search_index(&st.index, q);
        let mut app_results = st.engine.search_index(&st.apps, q);
        for result in &mut app_results { result.source = omnilaunch_core::Source::App; }
        results.extend(app_results);
        results.sort_by(|a, b| b.score.cmp(&a.score));
        results.truncate(200);
        #[cfg(target_os = "windows")]
        if results.is_empty() {
            if let Ok(raw) = crate::platform::everything_query(q, 200) {
                let fallback = omnilaunch_core::index::FileIndex::new(omnilaunch_core::index::IndexConfig::default());
                fallback.rebuild(raw);
                results = st.engine.search_index(&fallback, q);
            }
        }
        SearchResponse {
            results,
            elapsed_us: t0.elapsed().as_micros(),
            plugin_mode: false,
        }
    })
    .await
    .map_err(|e| format!("搜索线程失败: {e}"))?;

    Ok(out)
}

/// 极简的 spawn_blocking 包装。
///
/// 不引 tokio 作为直接依赖:tauri 已经带 tokio runtime,
/// 用一个独立线程 + channel 就够了,代码更直观。
async fn tokio_spawn_blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new()
        .name("omnilaunch-search".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| e.to_string())?;
    // 在 async 上下文里阻塞等待:单次搜索 <20ms,可接受。
    // 若未来要真正并发,换成 tauri::async_runtime::spawn_blocking。
    rx.recv().map_err(|e| e.to_string())
}

/// 打开结果。文件用系统默认程序打开,目录在资源管理器中定位。
#[tauri::command]
pub fn open_result(path: String, is_dir: bool) -> Result<(), String> {
    if !std::path::Path::new(&path).exists() {
        return Err(format!("路径不存在: {path}"));
    }

    // `.app` 在文件系统里是目录,但语义是"可启动的应用"。
    // 按 is_dir 走 reveal_in_folder 只会打开 Finder 定位,
    // 用户回车后什么都没发生 —— 这是"搜到了但用不了"的典型症状。
    let is_app_bundle = path.to_lowercase().ends_with(".app");

    #[cfg(target_os = "linux")]
    if path.to_ascii_lowercase().ends_with(".desktop") {
        return std::process::Command::new("gio")
            .arg("launch")
            .arg(&path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("启动桌面应用失败: {e}"));
    }

    if is_dir && !is_app_bundle {
        reveal_in_folder(path)
    } else {
        open::that(&path).map_err(|e| format!("打开失败: {e}"))
    }
}

/// 在文件管理器中定位。
#[tauri::command]
pub fn reveal_in_folder(path: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err(format!("路径不存在: {path}"));
    }

    #[cfg(windows)]
    {
        // Explorer 的 /select 需要 Windows 格式的路径;反斜杠并去掉引号
        let arg = format!(r#"/select,"{}""#, p.display().to_string().replace('/', "\\"));
        std::process::Command::new("explorer")
            .arg(arg)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(p)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // 没有统一的「选中文件」标准;退化为打开父目录
        let parent = p.parent().unwrap_or(p);
        std::process::Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[tauri::command]
pub fn get_stats(state: St<'_>) -> omnilaunch_core::index::IndexStats {
    state.stats()
}

#[tauri::command]
pub fn get_clipboard_history(state: St<'_>) -> Vec<String> {
    state.clipboard_history.read().iter().cloned().collect()
}

#[tauri::command]
pub fn copy_clipboard_history(_state: St<'_>, text: String) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    clipboard.set_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn rebuild_index(state: St<'_>) -> Result<omnilaunch_core::index::IndexStats, String> {
    let st = state.inner().clone();
    // 用户点「重建索引」的语义是「我怀疑索引不对,给我重来一遍」。
    // 所以必须先删磁盘缓存,否则会立刻命中缓存、什么都不做。
    std::thread::Builder::new()
        .name("omnilaunch-rebuild".into())
        .spawn(move || {
            st.force_rebuild_with_progress(&|_| {}).map(|_| st.stats())
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "重建线程 panic".to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_config(state: St<'_>) -> Config {
    state.config.read().clone()
}

#[tauri::command]
pub async fn check_for_updates(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    Ok(update.map(|u| u.version))
}

#[tauri::command]
pub async fn install_update(app: AppHandle, expected_version: String) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?
        .ok_or_else(|| "没有可安装的更新".to_string())?;
    if update.version != expected_version {
        return Err("更新版本已变化，请重新检查".into());
    }
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_config(app: AppHandle, state: St<'_>, config: Config) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();
    if config.general.launch_at_login {
        autolaunch.enable().map_err(|e| format!("启用开机自启失败: {e}"))?;
    } else {
        autolaunch.disable().map_err(|e| format!("关闭开机自启失败: {e}"))?;
    }
    crate::config::save(&config).map_err(|e| e.to_string())?;
    *state.config.write() = config;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub triggers: Vec<String>,
    pub enabled: bool,
    /// 插件目录绝对路径。设置页用它做"打开所在目录"。
    pub path: String,
    /// 缺少的配置文件(如 `api.json`)。非空时 UI 要提示用户先配置。
    pub missing_config: Vec<String>,
    /// 不兼容原因(C# 插件等)。`Some` 时标红显示。
    pub unsupported: Option<String>,
}

#[tauri::command]
pub fn list_plugins(state: St<'_>) -> Vec<PluginInfo> {
    let mut out = vec![PluginInfo {
        id: "com.omnilaunch.builtin.calc".into(),
        name: "计算器".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        description: "直接输入算式即可,如 `2*(3+4)`。支持 + - * / % ^、括号、"
            .to_string()
            + "百分号、sin/cos/sqrt 等函数、万/亿单位。内置,无需插件。",
        author: "OmniLaunch".into(),
        triggers: vec!["=".into(), "calc".into()],
        enabled: true,
        path: String::new(),
        missing_config: vec![],
        unsupported: None,
    }];

    // Wox 插件:扫两个目录
    for dir in plugin_dirs() {
        for p in crate::plugin::scan(&dir) {
            let (status, ok) = match &p.runtime {
                crate::plugin::Runtime::Unsupported(r) => (Some(r.clone()), false),
                _ => (None, true),
            };
            out.push(PluginInfo {
                id: p.manifest.id.clone(),
                name: if p.manifest.name.is_empty() {
                    p.dir
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default()
                } else {
                    p.manifest.name.clone()
                },
                version: p.manifest.version.clone(),
                description: p.manifest.description.clone(),
                author: p.manifest.author.clone(),
                triggers: p
                    .manifest
                    .action_keyword
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                enabled: ok && state.is_plugin_enabled(&p.manifest.id),
                path: p.dir.display().to_string(),
                // 用"值还是占位文本"判断,而不是"文件在不在"。
                // 自动生成 api.json 之后文件一定存在,但里面还是
                // "你的应用id" 这种占位值 —— 那不叫配好了。
                missing_config: crate::plugin_config::is_unconfigured(&p.dir),
                unsupported: status,
            });
        }
    }
    out
}

/// 插件搜索目录。
///
/// 两个来源:
/// 1. `<配置目录>/plugins` —— 自己管的
/// 2. Wox 的插件目录 —— 用户装了 Wox 的话可以直接复用,不用重装
///
/// 后者是"零成本兼容"的关键:用户已有的插件直接可用。
pub fn plugin_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = vec![crate::config::config_dir().join("plugins")];
    #[cfg(windows)]
    {
        if let Some(roaming) = dirs::config_dir() {
            let wox = roaming.join("Wox").join("Plugins");
            if wox.exists() {
                dirs.push(wox);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // macOS 上 Wox 本身没有官方发行版,但有两个兼容来源:
        // 1. 用户手动放 `~/.wox/Plugins`(老版本移植)
        // 2. **Flow Launcher** 的各种移植版 —— 插件格式与 Wox 一致
        // 3. Alfred / Raycast 的插件格式完全不同,不在这里兼容
        if let Some(home) = dirs::home_dir() {
            for rel in [".wox/Plugins", ".config/wox/Plugins", "Library/Application Support/Wox/Plugins"] {
                let p = home.join(rel);
                if p.exists() {
                    dirs.push(p);
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux:Wox 无官方版,但社区移植版放这里
        if let Some(home) = dirs::home_dir() {
            for rel in [".wox/Plugins", ".config/wox/Plugins", ".local/share/wox/Plugins"] {
                let p = home.join(rel);
                if p.exists() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs
}

/// 安装插件:把 zip 或目录复制到插件目录。
///
/// 返回安装后的插件名。
#[tauri::command]
pub async fn install_plugin(source: String) -> Result<String, String> {
    let src = std::path::PathBuf::from(&source);
    if !src.exists() {
        return Err(format!("路径不存在: {source}"));
    }

    let target_root = crate::config::config_dir().join("plugins");
    std::fs::create_dir_all(&target_root).map_err(|e| e.to_string())?;

    tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        if src.is_file() {
            // zip:解压到临时目录,找到含 plugin.json 的层,再移过去
            install_from_zip(&src, &target_root)
        } else if src.is_dir() {
            install_from_dir(&src, &target_root)
        } else {
            Err("只支持插件目录或 .zip 文件".into())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

fn install_from_dir(
    src: &std::path::Path,
    target_root: &std::path::Path,
) -> Result<String, String> {
    // 目录本身必须含 plugin.json;否则往下找一层(用户可能选中了外层目录)
    let plugin_dir = if src.join("plugin.json").exists() {
        src.to_path_buf()
    } else {
        let found = std::fs::read_dir(src)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.join("plugin.json").exists());
        match found {
            Some(p) => p,
            None => return Err("目录里没有 plugin.json,不是 Wox 插件".into()),
        }
    };

    let name = plugin_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or("无法确定插件名")?;

    // 校验 manifest
    crate::plugin::load_one(&plugin_dir).map_err(|e| e.to_string())?;

    let dst = target_root.join(&name);
    if dst.exists() {
        return Err(format!("插件 `{name}` 已存在,请先卸载"));
    }
    copy_dir(&plugin_dir, &dst).map_err(|e| e.to_string())?;

    // 自动从 .example 生成配置文件。用户装完就能跑,
    // 只需要去改里面的值(比如填 API 密钥)。
    let created = seed_config_files(&dst);
    if !created.is_empty() {
        log::info!("已生成配置模板: {created:?}");
    }

    log::info!("插件已安装: {name} → {}", dst.display());
    Ok(format!(
        "{}{}",
        name,
        if created.is_empty() {
            String::new()
        } else {
            format!(
                "\n已生成配置模板: {}\n请填好里面的值(如 API 密钥)后再使用。",
                created.join(", ")
            )
        }
    ))
}

fn install_from_zip(
    zip_path: &std::path::Path,
    target_root: &std::path::Path,
) -> Result<String, String> {
    // 用系统自带的解压(Windows 有 Expand-Archive,但更可靠的是走 zip crate)。
    // 这里不引 zip crate:直接调用平台的解压能力。
    let tmp = std::env::temp_dir().join(format!("omnilaunch-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        let status = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                    zip_path.display(),
                    tmp.display()
                ),
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("解压失败(需要 PowerShell)".into());
        }
    }
    #[cfg(not(windows))]
    {
        let status = std::process::Command::new("unzip")
            .args(["-o", "-q"])
            .arg(zip_path)
            .arg("-d")
            .arg(&tmp)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("解压失败(需要 unzip)".into());
        }

        // macOS/Linux:zip 不保存可执行位(取决于打包方式),
        // 用户如果是装"可执行文件型"插件,解压后就没法运行。
        // 这里给 .sh / 无扩展名的脚本补上 +x。
        grant_exec_permissions(&tmp);
    }

    let r = install_from_dir(&tmp, target_root);
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

/// 给解压出来的脚本补上可执行位(macOS/Linux)。
///
/// 为什么需要:zip 格式本身不保证保存 Unix 权限位。
/// 很多插件作者在 Windows 上打包,解压出来的 `main.sh` 没有 +x,
/// 直接 spawn 会报 "Permission denied"。
#[cfg(not(windows))]
fn grant_exec_permissions(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            grant_exec_permissions(&p);
            continue;
        }
        let name = p.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        // 只给明显的脚本补权限,不要把 .json / .png 变成可执行
        let is_script = name.ends_with(".sh")
            || name.ends_with(".py")
            || name.ends_with(".command")
            || name.ends_with(".js")
            || !name.contains('.');
        if !is_script {
            continue;
        }
        if let Ok(meta) = std::fs::metadata(&p) {
            let mut perm = meta.permissions();
            let mode = perm.mode();
            // 加 u+x g+x
            perm.set_mode(mode | 0o110);
            if let Err(e) = std::fs::set_permissions(&p, perm) {
                log::debug!("设置 {} 可执行权限失败: {e}", p.display());
            }
        }
    }
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)?.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 安装后补齐插件缺的配置文件。
///
/// ## 为什么需要
///
/// Wox 插件普遍有个约定:`.example` 文件是模板,用户要手工复制成真正的
/// 配置文件再填值。这在 Wox 里有文档引导,但对我们来说等于"装完不能用":
///
/// 有道翻译插件没 `api.json` 时直接崩:
///     FileNotFoundError: [Errno 2] No such file or directory: 'api.json'
///
/// 这里自动把所有 `*.example` 复制成去掉 `.example` 的文件,
/// 用户只需要去改里面的值,而不是先搞明白"为什么装完就报错"。
///
/// 只复制不覆盖:已存在的配置绝不能被模板盖掉。
fn seed_config_files(plugin_dir: &std::path::Path) -> Vec<String> {
    let mut created = Vec::new();
    let Ok(rd) = std::fs::read_dir(plugin_dir) else {
        return created;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let Some(base) = name.strip_suffix(".example") else {
            continue;
        };
        if base.is_empty() {
            continue;
        }
        let target = plugin_dir.join(base);
        if target.exists() {
            continue; // 别覆盖用户已有配置
        }
        match std::fs::copy(&p, &target) {
            Ok(_) => {
                log::info!("已从模板生成配置: {}", target.display());
                created.push(base.to_string());
            }
            Err(e) => log::debug!("复制 {} 失败: {e}", p.display()),
        }
    }
    created
}

/// 检查插件是否缺关键配置(用于安装后提示)。
fn missing_configs(plugin_dir: &std::path::Path) -> Vec<String> {
    let mut missing = Vec::new();
    let Ok(rd) = std::fs::read_dir(plugin_dir) else {
        return missing;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        // 模板存在但真配置不存在
        if let Some(base) = name.strip_suffix(".example") {
            if !base.is_empty() && !plugin_dir.join(base).exists() {
                missing.push(base.to_string());
            }
        }
    }
    missing
}

/// 读取插件的可配置项(给 UI 渲染表单)。
///
/// 用户不该看到 JSON —— 这里把键/值/是否机密整理好,
/// 前端直接渲染成输入框。
#[tauri::command]
pub fn get_plugin_config(id: String) -> Result<Vec<crate::plugin_config::ConfigFile>, String> {
    let dir = find_plugin_dir(&id).ok_or_else(|| format!("找不到插件 {id}"))?;
    Ok(crate::plugin_config::discover(&dir))
}

/// 保存插件配置。
///
/// `values` 是若干组 `[键, 值]`。只更新传入的键,
/// 插件自己写的其他字段保持不变。
#[tauri::command]
pub fn save_plugin_config(
    id: String,
    file: String,
    values: Vec<(String, String)>,
) -> Result<(), String> {
    let dir = find_plugin_dir(&id).ok_or_else(|| format!("找不到插件 {id}"))?;
    crate::plugin_config::write_config(&dir, &file, &values)
}

/// 按 id 或插件名找目录。
fn find_plugin_dir(id: &str) -> Option<std::path::PathBuf> {
    for dir in plugin_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Ok(plug) = crate::plugin::load_one(&p) else {
                continue;
            };
            if plug.manifest.id == id || plug.manifest.name == id {
                return Some(p);
            }
        }
    }
    None
}

/// 卸载插件(移动到回收目录,不直接删)。
#[tauri::command]
pub fn uninstall_plugin(id: String) -> Result<(), String> {
    for dir in plugin_dirs() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                if let Ok(plug) = crate::plugin::load_one(&p) {
                    if plug.manifest.id == id {
                        // 不真删:移到 .trash,用户反悔能找回
                        let trash = dir.join(".trash");
                        std::fs::create_dir_all(&trash).map_err(|e| e.to_string())?;
                        let dst = trash.join(
                            p.file_name().unwrap_or_default(),
                        );
                        std::fs::rename(&p, &dst).map_err(|e| e.to_string())?;
                        log::info!("插件已卸载: {id} → {}", dst.display());
                        return Ok(());
                    }
                }
            }
        }
    }
    Err(format!("找不到插件 {id}"))
}

/// 开关插件。
#[tauri::command]
pub fn set_plugin_enabled(state: St<'_>, id: String, enabled: bool) {
    state.set_plugin_enabled(&id, enabled);
}

/// 计算表达式。
///
/// 返回 `None` 表示"这段文字不是算术表达式" —— 前端据此决定是否展示结果。
#[tauri::command]
pub fn calculate(expr: String) -> Option<CalcOutput> {
    if !crate::calc::looks_like_math(&expr) {
        return None;
    }
    match crate::calc::eval(&expr) {
        Ok(r) => Some(CalcOutput {
            display: r.display.clone(),
            copy_value: crate::calc::plain_number(&r.display),
            value: r.value,
            error: None,
        }),
        Err(e) => Some(CalcOutput {
            display: String::new(),
            copy_value: String::new(),
            value: 0.0,
            error: Some(e.to_string()),
        }),
    }
}

#[derive(Debug, Serialize)]
pub struct CalcOutput {
    /// 展示文本。大数带千分位(1,024),看着舒服。
    pub display: String,
    /// 复制用的纯数字文本。**不带千分位**。
    ///
    /// 为什么单独给一个:展示要好看,复制要好用。
    /// 把 `1,024` 粘到 Excel / 计算器 / 命令行会被当文本或报错,
    /// 而 `1024` 到处都能用。一个字段兼顾不了两种需求。
    pub copy_value: String,
    pub value: f64,
    pub error: Option<String>,
}

/// 通过触发词调用 Wox 插件。
///
/// 返回的条目已经是 OmniLaunch 的结果格式,前端直接渲染。
#[tauri::command]
pub async fn query_plugin(trigger: String, keyword: String) -> Result<Vec<PluginResult>, String> {
    let permit = acquire_plugin_run()?;
    let idx = trigger.to_ascii_lowercase();
    let plugins: Vec<(std::path::PathBuf, String)> = plugin_dirs()
        .iter()
        .flat_map(|d| crate::plugin::scan(d))
        .filter(|p| {
            p.manifest
                .action_keyword
                .split(',')
                .any(|k| k.trim().eq_ignore_ascii_case(&idx))
        })
        .map(|p| (p.dir.clone(), p.manifest.name.clone()))
        .collect();

    if plugins.is_empty() {
        return Err(format!("没有插件响应触发词 `{trigger}`"));
    }

    // ---- 后端节流 ----
    //
    // 前端有 400ms 去抖,但那只是减少请求,挡不住所有路径:
    // 连击回车、切窗口回来、结果晚到重渲染、以后的 CLI 调用。
    //
    // 有道配额约 0.6 次/秒,连发两个就 411。一旦触发,
    // 用户看到的是「错误代码:411」,完全不知道是自己按太快。
    //
    // 这里按插件名分别限流:有道被限不该连带别的插件。
    let throttle_key = plugins
        .first()
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| trigger.clone());

    match crate::plugin_throttle::check(&throttle_key, &keyword) {
        crate::plugin_throttle::Throttle::Cached(rows) => {
            log::debug!("插件 {throttle_key} 命中缓存: {keyword}");
            return Ok(rows
                .into_iter()
                .map(|(title, subtitle, icon)| PluginResult {
                    title,
                    subtitle,
                    icon: icon.unwrap_or_default(),
                    plugin: throttle_key.clone(),
                    action: None,
                    copy_text: None,
                })
                .collect());
        }
        crate::plugin_throttle::Throttle::TooSoon {
            retry_after,
            previous,
        } => {
            log::debug!("插件 {throttle_key} 被限流,还需 {:?}", retry_after);
            let mut out: Vec<PluginResult> = previous
                .into_iter()
                .map(|(title, subtitle, icon)| PluginResult {
                    title,
                    subtitle,
                    icon: icon.unwrap_or_default(),
                    plugin: throttle_key.clone(),
                    action: None,
                    copy_text: None,
                })
                .collect();
            // 附一条提示。比冷冰冰的 411 有用 ——
            // 用户至少知道"是我按太快了",而不是"这软件坏了"。
            out.push(PluginResult {
                title: "查询太频繁,稍候再试".into(),
                subtitle: format!(
                    "插件有调用频率限制,请等 {} 秒",
                    retry_after.as_secs().max(1)
                ),
                icon: String::new(),
                plugin: throttle_key.clone(),
                action: None,
                copy_text: None,
            });
            return Ok(out);
        }
        crate::plugin_throttle::Throttle::Allow => {}
    }

    // 闭包要 move 走 plugins,但节流记录还需要这两个值。
    // 先克隆一份留外面用。
    let throttle_key_clone = throttle_key.clone();
    let keyword_clone = keyword.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let mut out = Vec::new();
        for (dir, plugin_name) in plugins {
            let Ok(p) = crate::plugin::load_one(&dir) else {
                continue;
            };
            // 插件超时。原来 4000ms 太紧:跨境翻译 + 有道限流重试
            // (插件侧 411 后会等 3 秒再试一次)很容易超过 4 秒,
            // 用户看到的是「连接超时」而不是真实结果。
            //
            // 8 秒是折中:足够完成一次限流重试,又不至于让启动器
            // 卡住太久(查询是异步的,UI 不会冻结)。
            match crate::plugin::query(&p, &keyword, 8000) {
                Ok(items) => {
                    for it in items {
                        // 判断这条结果是否"可复制"。
                        //
                        // 只认翻译类结果:subtitle 是「翻译结果」。
                        // 错误提示(错误代码:411)、操作项(打开网页)
                        // 都不该复制 —— 复制个错误码对用户毫无价值,
                        // 反而会把有用的内容覆盖掉。
                        let copy_text = if is_copyable_result(&it) {
                            Some(it.title.trim().to_string())
                        } else {
                            None
                        };
                        out.push(PluginResult {
                            title: it.title,
                            subtitle: it.subtitle,
                            icon: it.ico_path,
                            plugin: plugin_name.clone(),
                            copy_text,
                            action: it.action.map(|a| PluginAction {
                                method: a.method,
                                parameters: a.parameters,
                                dont_hide: a.dont_hide,
                            }),
                        });
                    }
                }
                Err(e) => {
                    // 插件失败不该让整个搜索崩掉,只返回一条提示
                    out.push(PluginResult {
                        title: format!("插件 {plugin_name} 出错"),
                        subtitle: e.to_string(),
                        icon: String::new(),
                        plugin: plugin_name.clone(),
                        action: None,
                        copy_text: None,
                    });
                }
            }
        }

        // 记录这次真实查询,供下次节流判断。
        //
        // 只缓存"正常结果"(含 copy_text 的那些),
        // 错误提示不缓存 —— 否则用户修正问题后按回车,
        // 还会看到旧的错误信息。
        let cacheable: Vec<(String, String, Option<String>)> = out
            .iter()
            .filter(|r| r.copy_text.is_some() || r.action.is_some())
            .map(|r| (r.title.clone(), r.subtitle.clone(), Some(r.icon.clone())))
            .collect();
        if !cacheable.is_empty() {
            crate::plugin_throttle::record(&throttle_key_clone, &keyword_clone, cacheable);
        }

        out
    })
    .await
    .map_err(|e| e.to_string())
}

struct PluginRunPermit<'a> {
    active: &'a AtomicUsize,
}
impl Drop for PluginRunPermit<'_> {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod plugin_run_limit_tests {
    use super::*;

    #[test]
    fn caps_all_plugin_runs_at_the_configured_limit() {
        let active = AtomicUsize::new(0);
        let mut permits = Vec::new();
        for _ in 0..MAX_CONCURRENT_PLUGIN_RUNS {
            permits.push(try_acquire_plugin_run(&active, MAX_CONCURRENT_PLUGIN_RUNS).unwrap());
        }
        assert!(try_acquire_plugin_run(&active, MAX_CONCURRENT_PLUGIN_RUNS).is_none());
        assert_eq!(active.load(Ordering::Acquire), MAX_CONCURRENT_PLUGIN_RUNS);
        drop(permits.pop());
        assert_eq!(active.load(Ordering::Acquire), MAX_CONCURRENT_PLUGIN_RUNS - 1);
        let replacement = try_acquire_plugin_run(&active, MAX_CONCURRENT_PLUGIN_RUNS).unwrap();
        assert_eq!(active.load(Ordering::Acquire), MAX_CONCURRENT_PLUGIN_RUNS);
        drop(permits);
        drop(replacement);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }
}

/// 判断一条插件结果是否值得复制。
///
/// ## 为什么不能无条件复制 Title
///
/// Wox 插件返回的东西五花八门:
/// - 翻译结果 → Title 是译文,**该复制**
/// - 错误提示 → Title 是「错误代码:411」,**不该复制**
/// - 操作项   → Title 是「在浏览器中打开」,**不该复制**
/// - 搜索结果 → Title 是文件名,复制了也没用
///
/// 判据用 SubTitle:Wox 插件的约定是把它当"类型标签"。
/// 翻译类固定写「翻译结果」/「Translation」。
/// 这比猜插件名可靠 —— 任何人写翻译插件都会这么标。
fn is_copyable_result(it: &crate::plugin::WoxItem) -> bool {
    let sub = it.subtitle.trim();
    if sub.is_empty() {
        // 没有副标题:可能是纯文本结果,但风险大,不复制
        return false;
    }

    // 明确排除错误/操作类
    let bad_markers = ["错误代码", "错误", "出错", "error", "打开", "Open", "点击"];
    if bad_markers.iter().any(|m| sub.contains(m)) {
        return false;
    }

    // 翻译结果的明确标记
    let good = ["翻译结果", "译文", "Translation", "translation", "释义", "发音"];
    if good.iter().any(|m| sub.contains(m)) {
        return true;
    }

    // 其他情况:标题看起来像一句可用的文本(非空、不太长、不含明显 UI 词)
    // 保守起见返回 false —— 宁可少复制,不要复制错东西。
    false
}

#[derive(Debug, Serialize)]
pub struct PluginResult {
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub plugin: String,
    pub action: Option<PluginAction>,
    /// 按回车时复制到剪贴板的文本。
    ///
    /// Wox 协议里没有"复制"这个概念 —— 插件只给 Title/SubTitle。
    /// 但翻译类插件的结果本身就是用户想要的文本(译文),
    /// 所以这里把 Title 填进来,回车即复制。
    ///
    /// `None` 表示这条不该被复制(比如错误提示、操作项)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_text: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct PluginAction {
    pub method: String,
    pub parameters: Vec<serde_json::Value>,
    pub dont_hide: bool,
}

/// 执行插件动作。
#[tauri::command]
pub async fn invoke_plugin(
    plugin: String,
    method: String,
    parameters: Vec<serde_json::Value>,
) -> Result<(), String> {
    let target = plugin_dirs()
        .iter()
        .flat_map(|d| crate::plugin::scan(d))
        .find(|p| p.manifest.name == plugin || p.manifest.id == plugin)
        .ok_or_else(|| format!("找不到插件 {plugin}"))?;
    let permit = acquire_plugin_run()?;

    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let action = crate::plugin::WoxAction {
            method: method.clone(),
            parameters,
            dont_hide: false,
        };
        crate::plugin::invoke(&target, &action, 8000).map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn set_panel_mode(state: St<'_>, on: bool) {
    state.set_panel_mode(on);
}

#[tauri::command]
pub fn hide_launcher(app: AppHandle) {
    crate::hide_launcher(&app);
}

/// 取文件图标 / 缩略图,返回 base64 PNG。
///
/// ## 返回 `Option<String>` 而不是 `Result`
///
/// 拿不到图标是**正常情况**,不是错误:
/// - 文件刚被删除(索引还没更新)
/// - 扩展名没有关联程序
/// - 图片损坏,解码失败
///
/// 返回 `Err` 会让前端每次都要写 catch,而且日志里刷满"错误"。
/// 返回 `None` 时前端保留几何符号占位,体验更连贯。
/// 只有真正的异常(参数非法)才走 `Err`。
///
/// ## 为什么编码成 base64 而不用 asset 协议
///
/// Tauri 的 `asset://` 需要提前把文件注册到 scope,
/// 而我们面对的是任意磁盘路径(索引里可能有 200 万条)。
/// 把每条都加进 scope 不现实。base64 内联虽然多 33% 体积,
/// 但一次 32×32 的 PNG 只有几 KB,完全可以接受。
#[tauri::command]
pub async fn file_icon(path: String, size: Option<u32>) -> Result<Option<String>, String> {
    let size = size.unwrap_or(32).clamp(16, 256);
    if path.is_empty() {
        return Err("path 不能为空".into());
    }

    // Shell / QuickLook 的提取是**阻塞且可能很慢**的
    // (视频要抽帧,大图要解码)。必须放到阻塞线程池,
    // 否则会卡住 Tauri 的 async runtime,整个 UI 冻结。
    let path_for_log = path.clone();
    let out = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows_icons::icon_png(&path, size)
        }
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos_icons::icon_png(&path, size)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = (&path, size);
            None
        }
    })
    .await
    .map_err(|e| format!("图标提取任务失败: {e}"))?;

    // 图标是"静默失败"重灾区:拿不到时前端只显示占位符,没有任何提示。
    // 这里留一条可观测的日志,排错时 `RUST_LOG=debug` 就能看到
    // 是"后端返回 null"还是"前端没请求"。
    match &out {
        Some(png) => log::debug!("file_icon {path_for_log}: {} 字节 PNG", png.len()),
        None => log::warn!("file_icon {path_for_log}: 提取失败,返回 null"),
    }

    Ok(out.map(|png| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(&png)
    }))
}

#[derive(Debug, Serialize)]
pub struct TriggerQuery {
    pub trigger: String,
    pub rest: String,
}

/// 判断输入是否命中了插件触发词。UI 用它决定是否显示"插件模式"提示。
#[tauri::command]
pub fn resolve_trigger_query(query: String) -> Option<TriggerQuery> {
    let (head, rest) = query.split_once(' ')?;

    // ---- 触发词必须包含已安装插件的 ActionKeyword ----
    //
    // 之前这里是硬编码白名单 `["calc","=","g",...]`,插件装了也不会生效,
    // 因为它的触发词(如 `ydt`)永远进不了白名单。
    // 用户看到的就是"插件装了、触发词也写了,但没反应"。
    let head_lower = head.to_ascii_lowercase();
    let is_builtin = matches!(
        head_lower.as_str(),
        "calc" | "=" | "g" | "youtube" | "wiki" | "shell" | ">"
    );

    let is_plugin = !is_builtin && plugin_has_trigger(&head_lower);

    if is_builtin || is_plugin {
        Some(TriggerQuery {
            trigger: head.to_string(),
            rest: rest.trim_start().to_string(),
        })
    } else {
        None
    }
}

/// 检查是否有插件注册了这个触发词。
///
/// 只读 plugin.json 不启动解释器,代价是若干次文件读取。
/// 而且只在输入**含空格**时才被调用(见 resolve_trigger_query),
/// 频率很低。
fn plugin_has_trigger(trigger: &str) -> bool {
    for dir in plugin_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Ok(plug) = crate::plugin::load_one(&p) else {
                continue;
            };
            if plug
                .manifest
                .action_keyword
                .split(',')
                .any(|k| k.trim().eq_ignore_ascii_case(trigger))
            {
                return true;
            }
        }
    }
    false
}

/// 列出所有可用触发词,给 UI 做提示。
#[tauri::command]
pub fn list_triggers() -> Vec<TriggerInfo> {
    let mut out = vec![];
    for (t, d) in [
        ("calc", "计算器"),
        ("=", "计算器(简写)"),
        ("g", "Google 搜索"),
        ("wiki", "维基百科"),
        ("youtube", "YouTube 搜索"),
        ("shell", "执行命令"),
        (">", "执行命令(简写)"),
    ] {
        out.push(TriggerInfo {
            trigger: t.into(),
            description: d.into(),
            plugin: None,
        });
    }
    for dir in plugin_dirs() {
        for p in crate::plugin::scan(&dir) {
            for kw in p.manifest.action_keyword.split(',') {
                let k = kw.trim();
                if k.is_empty() {
                    continue;
                }
                out.push(TriggerInfo {
                    trigger: k.to_string(),
                    description: p.manifest.description.clone(),
                    plugin: Some(p.manifest.name.clone()),
                });
            }
        }
    }
    out
}

#[derive(Debug, Serialize)]
pub struct TriggerInfo {
    pub trigger: String,
    pub description: String,
    pub plugin: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EnvInfo {
    pub os: String,
    pub arch: String,
    pub backend: String,
    /// CapsLock 层是否可用
    pub caps_available: bool,
    /// 不可用时的原因(面向用户的中文说明)
    pub caps_reason: Option<String>,
    pub config_path: String,
    pub version: String,
}

#[tauri::command]
pub fn get_env_info(state: St<'_>) -> EnvInfo {
    let (caps_available, caps_reason) = caps_capability();

    EnvInfo {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        backend: state.backend_name(),
        caps_available,
        caps_reason,
        config_path: crate::config::config_path().display().to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// 平台能力探测。这是「诚实告知」的关键 —— 不要在 Wayland 上假装能用。
fn caps_capability() -> (bool, Option<String>) {
    #[cfg(windows)]
    {
        (true, None)
    }
    #[cfg(target_os = "macos")]
    {
        if crate::hotkey::macos_hook::has_accessibility_permission() {
            (true, None)
        } else {
            (
                false,
                Some(
                    "需要「辅助功能」权限:系统设置 → 隐私与安全性 → 辅助功能,勾选 OmniLaunch 后重启应用。"
                        .into(),
                ),
            )
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match crate::platform::linux::session_type() {
            crate::platform::linux::SessionType::X11 => (true, None),
            crate::platform::linux::SessionType::Wayland => (
                false,
                Some(
                    "Wayland 不允许应用拦截全局按键。请在设置里生成 XKB 配置,把 CapsLock 映射为 Hyper 键。"
                        .into(),
                ),
            ),
            crate::platform::linux::SessionType::Headless => {
                (false, Some("未检测到图形会话。".into()))
            }
        }
    }
}

/// Wayland 下的 XKB 配置路径(其他平台返回 None)。
#[tauri::command]
pub fn wayland_xkb_path() -> Option<String> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = dirs::config_dir()?.join("xkb").join("symbols");
        Some(dir.join("omnilaunch").display().to_string())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        None
    }
}

#[tauri::command]
pub fn set_caps_paused(state: St<'_>, paused: bool) -> bool {
    state.set_caps_paused(paused);
    crate::hotkey::set_caps_paused(paused);
    paused
}

#[tauri::command]
pub fn caps_paused(state: St<'_>) -> bool {
    state.caps_paused()
}

/// 让未使用的 `Source` 导入不报警(将来插件结果会用到)。
#[allow(dead_code)]
fn _assert_source_used(s: Source) -> bool {
    matches!(s, Source::File | Source::App | Source::Plugin)
}

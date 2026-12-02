fn main() {
    watch_frontend();
    check_global_tauri();
    tauri_build::build()
}

/// 声明 `ui/` 下所有文件为构建依赖。
///
/// ## 为什么必须这么做
///
/// `frontendDist` 指向 `../ui`,Tauri 在编译期把整个目录
/// **内嵌进二进制**。但 cargo 不知道这层关系 —— 它只跟踪
/// Rust 源码和 build.rs 里 `rerun-if-changed` 显式声明的路径。
///
/// 结果:改了 CSS 或 JS,`cargo build` 判定"没有 Rust 变更",
/// 直接跳过编译,产出的二进制里还是**旧前端**。
///
/// 这是本项目踩过的真实问题:改了图标相关样式并打包,
/// 用户装上后发现"图标、缩略图又不显示了",而源码明明是对的。
/// 排查成本极高 —— 因为产物和源码不一致,但不报任何错。
///
/// ## 为什么手动遍历而不是列几个文件
///
/// UI 是原生 JS,文件会增删。写死 `index.html`、`style.css`
/// 这类清单,新增文件就会漏。遍历整个目录最稳。
fn watch_frontend() {
    let ui = std::path::Path::new("../ui");
    println!("cargo:rerun-if-changed=../ui");

    // 目录级的 rerun-if-changed 在某些平台/版本上不够可靠,
    // 逐个文件声明更保险。
    fn walk(dir: &std::path::Path, depth: usize) {
        if depth > 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, depth + 1);
            } else {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
    }

    walk(ui, 0);
}

/// 构建期检查:`withGlobalTauri` 必须为 true。
///
/// 这个 UI 不引打包器(没有 node_modules / vite),直接靠
/// `window.__TAURI__` 全局对象调后端。而该开关正是 Tauri 是否注入
/// 这个全局对象的开关。
///
/// 设成 false 的后果非常隐蔽:
/// - 页面 HTML/CSS 全部正常渲染,看起来"软件启动了";
/// - 所有 invoke 恒失败,数据全是 `—`,点什么都没反应;
/// - 前端把异常吞进空 catch,界面永远停在"加载中",用户完全无从判断。
///
/// 这种"静默失败伪装成加载中"是最坏的一类 bug。
/// 所以放在构建期直接 panic —— 配置错就根本编译不出产物,
/// 不可能再流到用户手里。
fn check_global_tauri() {
    let conf = std::path::Path::new("tauri.conf.json");
    println!("cargo:rerun-if-changed=tauri.conf.json");

    let Ok(text) = std::fs::read_to_string(conf) else {
        return; // 让 tauri_build 去报更准确的错
    };

    // 不引 serde,用最朴素的方式找字段。目标是"能被误配拦住",不是写解析器。
    let Some(pos) = text.find("\"withGlobalTauri\"") else {
        // 缺省值是 false,等同于关闭 —— 所以必须显式写 true
        panic!(
            "\n\n[构建失败] tauri.conf.json 缺少 app.withGlobalTauri。\n\
             UI 依赖 window.__TAURI__ 调用后端,缺省值 false 会让所有 invoke 失败,\n\
             但界面照常渲染 —— 表现为「数据全是 - 、点什么都没反应」。\n\
             请在 app 段加上:\"withGlobalTauri\": true\n"
        );
    };

    let after = &text[pos..];
    let value = after
        .split(':')
        .nth(1)
        .unwrap_or("")
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>();

    if value != "true" {
        panic!(
            "\n\n[构建失败] app.withGlobalTauri 当前为 `{value}`,必须为 true。\n\
             本项目的 UI 不使用打包器,直接依赖 window.__TAURI__ 全局对象。\n\
             设为 false 会让所有后端调用静默失败(界面能显示,但没有任何数据)。\n"
        );
    }
}

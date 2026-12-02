// 图标提取的独立验证程序。
//
// 为什么不靠 UI 看:UI 里图标是 28px 的小方块,
// 拿到的到底是"真缩略图"还是"白纸通用图标"肉眼分不清。
// 这里直接把提取结果写成 PNG,再打印尺寸与"是否缩略图"的判定。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("用法: icon_smoke <文件或目录> [更多路径...]");
        std::process::exit(1);
    }

    let out_dir = std::path::Path::new("icon_out");
    std::fs::create_dir_all(out_dir).ok();

    println!("{:<42} {:>8} {:>9} {:>8}", "文件", "字节", "尺寸", "类型");
    println!("{}", "-".repeat(72));

    let (mut ok, mut thumb, mut fail) = (0, 0, 0);

    for path in &args {
        let short: String = {
            let v: Vec<char> = path.chars().rev().take(40).collect();
            v.into_iter().rev().collect()
        };

        match omnilaunch_lib::platform::windows_icons::extract(path, 32) {
            Ok(img) => {
                let png =
                    omnilaunch_lib::platform::png::encode(&img.rgba, img.width, img.height)
                        .expect("PNG 编码失败");

                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "unknown".into());
                std::fs::write(out_dir.join(format!("{name}.png")), &png).ok();

                if img.is_thumbnail {
                    thumb += 1;
                }
                ok += 1;

                println!(
                    "{:<42} {:>8} {:>9} {:>8}",
                    short,
                    png.len(),
                    format!("{}x{}", img.width, img.height),
                    if img.is_thumbnail { "缩略图" } else { "图标" }
                );
            }
            Err(e) => {
                fail += 1;
                println!("{short:<42} {:>8}        {e:?}", "-");
            }
        }
    }

    println!("{}", "-".repeat(72));
    println!("成功 {ok}(其中缩略图 {thumb}) / 失败 {fail}");
    println!("产物: icon_out/");
}

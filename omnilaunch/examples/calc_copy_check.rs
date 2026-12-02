// 验证计算器结果的复制值。
//
// 展示 `1,024` 好看,但粘到 Excel 会被当文本。
// 复制必须用纯数字 `1024`。

use omnilaunch_lib::calc;

fn main() {
    println!("{:<16} {:>14} {:>14}  Excel 可求和", "输入", "展示", "复制");
    println!("{}", "-".repeat(58));

    let cases = [
        "1000+24", "2^10", "999*999", "1,000+2,500",
        "3万+2万", "200*15%", "1/3", "-1234-1", "22/7",
    ];

    let mut all_ok = true;
    for c in cases {
        match calc::eval(c) {
            Ok(r) => {
                let plain = calc::plain_number(&r.display);
                // 关键:纯数字必须能被解析
                let ok = plain.parse::<f64>().is_ok();
                all_ok = all_ok && ok;
                println!(
                    "{:<16} {:>14} {:>14}  {}",
                    c, r.display, plain,
                    if ok { "✓" } else { "✗" }
                );
            }
            Err(e) => println!("{:<16} 错误: {e}", c),
        }
    }

    println!();
    println!("{}", if all_ok { "全部可解析为数字" } else { "有值无法解析" });
}

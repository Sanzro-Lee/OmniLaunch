// 验证触发词解析:内置触发词 + 插件动态触发词。
//
// 真实 bug 的回归测试:之前 `ydt 你好` 不触发,因为白名单硬编码。

fn main() {
    let cases = [
        ("ydt hello", true, "插件触发词"),
        ("ydt 你好", true, "插件触发词 + 中文"),
        ("calc 1+2", true, "内置"),
        ("= 1+2", true, "内置简写"),
        ("g rust", true, "内置"),
        ("hello world", false, "普通查询,不该触发"),
        ("ydt", false, "没有空格,不触发"),
        ("nosuchplugin x", false, "未知触发词"),
    ];

    println!("{:<18} {:>6} {:>6}  说明", "输入", "实际", "期望");
    println!("{}", "-".repeat(60));
    let mut fail = 0;
    for (input, expect, note) in cases {
        let r = omnilaunch_lib::commands::resolve_trigger_query(input.to_string());
        let got = r.is_some();
        let ok = got == expect;
        if !ok {
            fail += 1;
        }
        println!(
            "{:<18} {:>6} {:>6}  {} {}",
            input,
            if got { "触发" } else { "-" },
            if expect { "触发" } else { "-" },
            if ok { "OK " } else { "FAIL" },
            note
        );
        if let Some(t) = r {
            println!("{:<18} → trigger={:?} rest={:?}", "", t.trigger, t.rest);
        }
    }
    println!("{}", "-".repeat(60));
    if fail == 0 {
        println!("全部通过");
    } else {
        println!("{fail} 项失败");
        std::process::exit(1);
    }
}

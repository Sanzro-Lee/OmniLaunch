// macOS 打包脚本的静态契约。
//
// 这些检查在 Windows 上就能跑 —— 不需要 macOS,只验证脚本
// "该有的东西都有,不该有的都没了"。真机行为靠 diagnose_macos.sh。
//
// 为什么值得测:打包脚本出错是最贵的错误 —— 用户拿到包才发现
// 插件跑不起来,而我们在 Windows 上完全看不到。

fn read(rel: &str) -> String {
    std::fs::read_to_string(rel).unwrap_or_else(|e| panic!("读不到 {rel}: {e}"))
}

/// dmg 脚本必须存在且包含关键步骤。
#[test]
fn dmg_script_has_required_steps() {
    let src = read("../scripts/package_dmg.sh");

    // 四个阶段:hdiutil create → attach → convert → verify
    for step in [
        "hdiutil create",
        "hdiutil attach",
        "hdiutil convert",
        "hdiutil verify",
    ] {
        assert!(src.contains(step), "dmg 脚本缺少 `{step}`");
    }

    // Applications 快捷方式 —— 没有它用户不知道往哪拖
    assert!(
        src.contains("/Applications") && src.contains("ln -s"),
        "缺少 Applications 符号链接"
    );

    // UDZO:bzip2 老系统兼容差,只读未压缩体积太大
    assert!(
        src.contains("UDZO"),
        "必须用 UDZO 格式(zlib 压缩)"
    );
}

/// 临时 dmg 不能放在会被打进镜像的目录里。
///
/// 真实 bug:`-srcfolder STAGE` 会把 STAGE 里所有东西打进镜像。
/// tmp.dmg 如果也在 STAGE 里,等于"正在创建的镜像包含它自己",
/// hdiutil 会报错或产出畸形镜像(体积暴涨、挂载后看不到 app)。
#[test]
fn temp_dmg_is_outside_stage() {
    let src = read("../scripts/package_dmg.sh");

    assert!(
        src.contains("STAGE=") && src.contains("WORK="),
        "必须有独立的暂存目录和工作目录"
    );
    assert!(
        src.contains(r#"TMP_DMG="$WORK/tmp.dmg""#),
        "临时 dmg 必须放在 WORK 而不是 STAGE,否则会自我包含"
    );
    assert!(
        !src.contains(r#"TMP_DMG="$STAGE/"#),
        "临时 dmg 不能放在 STAGE 里"
    );
}

/// dmg 脚本必须在打包前校验 entitlements 与 runtime。
///
/// 这两项缺了,dmg 用户装完插件就全坏 —— 而 zip 用户可能因为
/// 自己解压反而"看起来正常",问题被掩盖。
#[test]
fn dmg_preflight_checks_plugin_prerequisites() {
    let src = read("../scripts/package_dmg.sh");

    assert!(
        src.contains("runtime/wox.py"),
        "dmg 打包前必须确认 runtime/wox.py 在包里"
    );
    assert!(
        src.contains("network.client"),
        "dmg 打包前必须确认 network.client entitlement"
    );
    assert!(
        src.contains("allow-dyld-environment-variables"),
        "dmg 打包前必须确认 dyld 环境变量 entitlement"
    );
}

/// 主打包脚本要产出 dmg,并且架构标签要传对。
#[test]
fn main_package_script_produces_dmg() {
    let src = read("../scripts/package_macos.sh");

    assert!(
        src.contains("package_dmg.sh"),
        "主脚本没有调用 dmg 打包"
    );

    // --universal 时文件名应该是 universal,不能固定用 HOST_ARCH
    assert!(
        src.contains(r#"echo universal || echo "$HOST_ARCH""#),
        "架构标签必须区分 universal 与主机架构"
    );
}

/// macOS 插件链路自检脚本要覆盖关键项。
#[test]
fn diagnose_script_covers_plugin_chain() {
    let src = read("../scripts/diagnose_macos.sh");

    for check in [
        "wox.py",
        "network.client",
        "allow-dyld-environment-variables",
        "_wox_fix_encoded",
        "PYTHONPATH",
    ] {
        assert!(
            src.contains(check),
            "自检脚本缺少对 `{check}` 的检查"
        );
    }
}

/// 三个脚本都必须有可执行位。
///
/// 没有 +x,用户 `./scripts/xxx.sh` 会报 Permission denied。
#[test]
fn scripts_are_executable() {
    #[cfg(not(windows))]
    {
        for f in [
            "../scripts/package_macos.sh",
            "../scripts/package_dmg.sh",
            "../scripts/diagnose_macos.sh",
        ] {
            let meta = std::fs::metadata(f).expect("文件不存在");
            use std::os::unix::fs::PermissionsExt;
            assert!(
                meta.permissions().mode() & 0o111 != 0,
                "{f} 缺少可执行位"
            );
        }
    }
    // Windows 上没有 unix 权限位,靠 git update-index 加 +x。
    // 这里只确认文件存在。
    #[cfg(windows)]
    {
        for f in [
            "../scripts/package_macos.sh",
            "../scripts/package_dmg.sh",
            "../scripts/diagnose_macos.sh",
        ] {
            assert!(std::path::Path::new(f).exists(), "{f} 不存在");
        }
    }
}

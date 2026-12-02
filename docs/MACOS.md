# macOS 构建与使用

## 快速开始(在 Mac 上)

```bash
# 前置
xcode-select --install
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 构建
chmod +x scripts/package_macos.sh
./scripts/package_macos.sh

# 产物
#   dist/OmniLaunch.app
#   dist/OmniLaunch-0.1.0-macos-arm64.zip
```

要同时支持 Intel 与 Apple Silicon:

```bash
./scripts/package_macos.sh --universal
```

## 首次启动必做:辅助功能授权

**不做这一步,CapsLock 组合键完全无反应,而且不会有任何报错。**

```
系统设置 → 隐私与安全性 → 辅助功能 → 勾选 OmniLaunch
```

原因:`CGEventTapCreate` 在没有辅助功能权限时返回 `NULL`,
且**不设置错误码**。这是 Apple 的设计 —— 防止恶意程序探测权限状态。

应用会在日志里明确写 `缺少辅助功能权限,CapsLock 层不可用`,
设置页也会显示红字提示。

## 与 Windows 版的行为差异

| 项目 | Windows | macOS |
|---|---|---|
| 唤出热键 | `Alt+Space` | `Option+Space` |
| CapsLock 层 | `WH_KEYBOARD_LL` 低级钩子 | `CGEventTap`(HID 层) |
| 索引来源 | NTFS 遍历 + USN 增量 | `mdfind` + FSEvents |
| 窗口失焦隐藏 | 有 | 有 |
|  Dock 图标 | 仅托盘 | `LSUIElement=true`,只在菜单栏 |

功能完全对齐:CapsLock 组合键、图标、索引缓存、搜索全部一致。

### 为什么 macOS 上 CapsLock 层容易失效

macOS 的 CapsLock 是**锁定键**,不是普通修饰键。它的 `CGEvent`
类型是 `kCGEventFlagsChanged` 而不是 `kCGEventKeyDown`,
所以判定"按下/松开"只能看 `kCGEventFlagMaskAlphaShift` 位是否翻转。

代码里这一处(`macos_hook.rs` 的 callback)是最容易写错的,
改动时务必对照 Apple 文档。

## 已知限制

### 1. `Option+Space` 可能被系统占用

macOS 默认把 `Option+Space` 绑定为"插入不换行空格"。如果热键不响应:

```
系统设置 → 键盘 → 键盘快捷键 → 输入法
取消勾选"选择上一个输入法"(或类似占用 Option+Space 的项)
```

应用会自动回落到 `Ctrl+Option+Space`。

### 2. 输入法可能拦截 CapsLock

某些第三方输入法(搜狗、Rime)会自己接管 CapsLock(中英切换)。
此时钩子收不到事件。解决办法是在输入法设置里关闭 CapsLock 相关功能。

### 3. Wayland / Linux 不在此文档范围

Linux 走 X11 XRecord;Wayland 需要 XKB 配置,见 `--wayland-setup`。

## 从源码验证(不构建 .app)

```bash
# 核心库跨平台检查(最重的一块,含拼音索引)
cargo check -p omnilaunch-core --target aarch64-apple-darwin

# 全部测试
cargo test --workspace
```

注意:**在 Windows/Linux 上无法完整构建 macOS 版**。
`tauri` 的 C 依赖需要 macOS SDK,交叉编译需要 osxcross 之类工具链,
不值得为此维护。macOS 构建必须在 Mac 上做。

不过 `omnilaunch/src/hotkey/macos_keys.rs`(keycode 映射)
和 `omnilaunch/tests/cross_platform.rs`(打包配置校验)
**刻意不门控平台**,在 Windows 上就能跑 —— 这样 macOS 特有的
映射错误和配置错误能在提 PR 阶段就被发现,不用等到 Mac 上构建失败。

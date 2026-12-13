"""打包 Windows 发布版。

为什么用 MSVC 而不是默认的 GNU 工具链:
    x86_64-pc-windows-gnu 的 release 构建会动态引用
    api-ms-win-core-winrt-l1-1-0.dll,而这个转发 DLL 在部分 Windows
    安装上不在默认搜索路径里,结果双击直接报 STATUS_DLL_NOT_FOUND
    (0xC0000135)。debug 构建因为不剥离调试信息碰巧能跑,所以这个坑
    只在 release 才暴露。

    MSVC 构建把 CRT 静态链接,依赖只剩系统 DLL,复制即用。

用法:
    python scripts/package_windows.py
产物:
    dist/OmniLaunch/OmniLaunch.exe
    dist/OmniLaunch/README.txt
"""

from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def read_version() -> str:
    """从 Cargo.toml 读工作区版本。

    不要在脚本里硬编码版本号 —— 改 Cargo.toml 忘了改脚本,
    产出的 zip 名字和实际版本对不上,发出去才发现。
    """
    import re

    with open(os.path.join(ROOT, "Cargo.toml"), encoding="utf-8") as f:
        text = f.read()
    # 找 [workspace.package] 段里的 version
    m = re.search(r"\[workspace\.package\][\s\S]*?^version\s*=\s*\"([^\"]+)\"", text, re.M)
    if not m:
        raise SystemExit("无法从 Cargo.toml 解析版本号")
    return m.group(1)


VERSION = read_version()
DIST = os.path.join(ROOT, "dist", "OmniLaunch")
EXE = os.path.join(ROOT, "target", "release", "omnilaunch.exe")
TOOLCHAIN = "stable-x86_64-pc-windows-msvc"

README = f"""OmniLaunch {VERSION} - Windows x64

运行: 双击 OmniLaunch.exe,无需安装。

前置依赖: 只有 WebView2 Runtime(Windows 11 自带;Win10 缺失时从微软官网装)。
不需要 Wox / Everything / CapsLock+ —— 索引、搜索、热键、CapsLock 层
全部自建,与其他启动器完全独立,装了也不冲突。

唤起:
  Alt+Space        唤出 / 隐藏搜索框
  Ctrl+Alt+Space   备选唤出键(Alt+Space 被占用时)
  Alt+Shift+V      打开文本剪贴板历史，回车复制

搜索框内:
  Enter            打开选中的文件或目录
  Tab              在资源管理器中定位
  上下方向键        在结果间移动
  Esc              关闭

CapsLock 层:
  短按             切换大小写
  按住 350ms 以上   进入修饰键模式,松开退出

  光标移动(核心):
    Caps + A       行首
    Caps + E       行尾
    Caps + B       左移一字符
    Caps + F       右移一字符
    Caps + N       下一行
    Caps + P       上一行
    Caps + W / Q   按词右移 / 左移
    Caps + H/J/K/L 方向键(Vim 风格)
    Caps + U / I   Home / End

  翻页:
    Caps + ,       上一页 (PageUp)
    Caps + .       下一页 (PageDown)

  编辑:
    Caps + Backspace  删除整行(光标在行内任意位置都有效)
    Caps + D          删除一个字符
    Caps + V          粘贴纯文本

  窗口管理:
    Caps + F1 / F2    左半屏 / 右半屏
    Caps + F3 / F4    最大化 / 居中

  其他:
    Caps + Space      唤出搜索框

托盘图标右键:
  打开搜索 / 重建索引 / 暂停 CapsLock 层 / 设置 / 退出

配置文件:
  %APPDATA%\\OmniLaunch\\config.toml
  也可在「设置 -> CapsLock+」里改绑定。改完需重启生效。

远程桌面提示:
  若在 UU / ToDesk / 向日葵 等远程会话下 CapsLock 组合键无反应,
  通常是权限级别不匹配 —— Windows 的 UIPI 会静默拦截低权限进程
  向高权限窗口发送的合成按键。让 OmniLaunch 与目标程序处于
  同一权限级别(都以管理员运行,或都以普通用户运行)即可。
"""


def build() -> None:
    print(f"[1/3] 用 {TOOLCHAIN} 编译 release…")
    os.makedirs(os.path.join(ROOT, "dist"), exist_ok=True)
    r = subprocess.run(
        ["cargo", f"+{TOOLCHAIN}", "build", "-p", "omnilaunch", "--release"],
        cwd=ROOT,
    )
    if r.returncode != 0:
        sys.exit("编译失败")
    if not os.path.exists(EXE):
        sys.exit(f"找不到产物: {EXE}")
    print("[1b/3] 生成 NSIS 更新安装包…")
    r = subprocess.run(
        ["cargo", "+" + TOOLCHAIN, "tauri", "build", "--target", "x86_64-pc-windows-msvc", "--bundles", "nsis", "--ci"],
        cwd=ROOT,
        env={**os.environ, **({"TAURI_SIGNING_PRIVATE_KEY": os.environ["TAURI_SIGNING_PRIVATE_KEY_PATH"]} if os.environ.get("TAURI_SIGNING_PRIVATE_KEY_PATH") else {})},
    )
    if r.returncode != 0:
        sys.exit("NSIS 更新安装包构建失败")
    updater = os.path.join(ROOT, "target", "x86_64-pc-windows-msvc", "release", "bundle", "nsis", f"OmniLaunch_{VERSION}_x64-setup.exe")
    if not os.path.isfile(updater):
        sys.exit("Tauri 未生成 NSIS updater 安装包")
    signature = updater + ".sig"
    if not os.path.isfile(signature):
        sys.exit("NSIS updater 安装包未签名，请设置 TAURI_SIGNING_PRIVATE_KEY_PATH")
    shutil.copy2(updater, os.path.join(ROOT, "dist", "OmniLaunch-windows-x86_64-nsis.exe"))
    shutil.copy2(signature, os.path.join(ROOT, "dist", "OmniLaunch-windows-x86_64-nsis.exe.sig"))


def package() -> None:
    print("[2/3] 组装 dist…")
    os.makedirs(DIST, exist_ok=True)
    shutil.copy2(EXE, os.path.join(DIST, "OmniLaunch.exe"))

    # 插件运行时:内置的 wox.py。插件通过 PYTHONPATH 找它,
    # 缺了的话所有 `from wox import Wox` 的插件都会 ModuleNotFoundError。
    runtime_src = os.path.join(ROOT, "omnilaunch", "runtime")
    runtime_dst = os.path.join(DIST, "runtime")
    os.makedirs(runtime_dst, exist_ok=True)
    shutil.copy2(os.path.join(runtime_src, "wox.py"), runtime_dst)
    with open(os.path.join(DIST, "README.txt"), "w", encoding="utf-8", newline="\r\n") as f:
        f.write(README)


def zipit() -> None:
    print("[3/3] 打 zip…")
    out = os.path.join(ROOT, "dist", f"OmniLaunch-{VERSION}-windows-x64.zip")
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in ("OmniLaunch.exe", "README.txt", "runtime/wox.py"):
            z.write(Path(DIST) / name, arcname=f"OmniLaunch/{name}")
    size = os.path.getsize(out) / 1024 / 1024
    print(f"\n完成:\n  {DIST}\\OmniLaunch.exe  ({os.path.getsize(os.path.join(DIST,'OmniLaunch.exe'))/1024/1024:.1f} MB)")
    print(f"  {out}  ({size:.1f} MB)")


if __name__ == "__main__":
    build()
    package()
    zipit()

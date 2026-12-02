#!/usr/bin/env bash
# 生成 macOS DMG 安装镜像。
#
# ## 为什么用 hdiutil 而不是第三方工具
#
# `hdiutil` 是 macOS 自带的,不需要 create-dmg、brew 之类。
# 它做的正是 Apple 官方分发形式:一个可挂载的磁盘映像,
# 里面是 .app 加一个 Applications 快捷方式,用户拖进去就装完。
#
# ## 为什么用 UDZO 而不是 UDBZ / UDRO
#
# - UDZO:zlib 压缩,兼容所有 macOS 版本,文件最小
# - UDBZ:bzip2 压缩,略小一点,但解压慢、老系统兼容性差
# - UDRO:只读未压缩,体积巨大
#
# 分发包选 UDZO 是标准做法。
#
# ## 为什么要临时调整窗口大小
#
# 挂载后的 Finder 窗口布局存在 .DS_Store 里。要做得像样
# (大图标、背景图、app 与快捷方式左右并排),必须先用
# AppleScript 设定窗口属性,再保存 .DS_Store 进镜像。
# 这一步是"锦上添花",失败不影响安装可用性。
#
# 用法:
#   ./scripts/package_dmg.sh                          # 用 dist/OmniLaunch.app
#   ./scripts/package_dmg.sh /path/to/App.app         # 指定 .app
#   ./scripts/package_dmg.sh /path/to/App.app universal  # 指定架构标签

set -euo pipefail

# 从 zip 解压常见可执行位丢失。顺手补上,免得用户以为脚本坏了。
SELF="${BASH_SOURCE[0]:-}"
if [ -n "$SELF" ] && [ -f "$SELF" ] && [ ! -x "$SELF" ]; then
  printf '\033[1;33m[提示]\033[0m 补上可执行位: chmod +x %s\n' "$SELF"
  chmod +x "$SELF" 2>/dev/null || true
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$ROOT/dist"

APP_NAME="OmniLaunch"
# 版本号:omnilaunch/Cargo.toml 里写的是 `version.workspace = true`,
# 真正的值在根 Cargo.toml 的 [workspace.package] 段。
# 直接把 `version.workspace = true` 当版本号会产出
# `OmniLaunch-version.workspace = true-macos-arm64.dmg` 这种畸形文件名。
read_version() {
  local v
  # 只认带引号的字面版本;`version.workspace = true` 没有引号,自然被排除
  v="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "$ROOT/omnilaunch/Cargo.toml" | head -1)"
  if [ -z "$v" ]; then
    v="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "$ROOT/Cargo.toml" | head -1)"
  fi
  printf '%s' "${v:-0.0.0}"
}
VERSION="$(read_version)"
HOST_ARCH="$(uname -m)"

APP="${1:-$DIST/$APP_NAME.app}"
# 第二个参数是架构标签(universal / arm64 / x86_64)。
# 主打包脚本用 --universal 时要传 universal,否则文件名对不上。
ARCH_LABEL="${2:-$HOST_ARCH}"
DMG_NAME="$APP_NAME-$VERSION-macos-$ARCH_LABEL"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[注意]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[失败]\033[0m %s\n' "$*" >&2; exit 1; }

# ---------- 0. 前置检查 ----------
say "检查输入"
[ -d "$APP" ] || die "找不到 .app: $APP
先运行 ./scripts/package_macos.sh 生成它。"
[ -x "$APP/Contents/MacOS/$APP_NAME" ] || die ".app 结构不对,主程序缺失"

# 插件运行时必须在包里,否则打出来的 dmg 装完插件跑不起来
[ -f "$APP/Contents/Resources/runtime/wox.py" ] || die \
"包里缺 Contents/Resources/runtime/wox.py。
所有 Python 插件都会 ModuleNotFoundError。先重新运行 package_macos.sh。"

# entitlements 必须带上联网与 dyld 注入
ENT="$(codesign -d --entitlements :- "$APP" 2>/dev/null || true)"
for key in \
  "com.apple.security.network.client" \
  "com.apple.security.cs.allow-dyld-environment-variables"; do
  case "$ENT" in
    *"$key"*) : ;;
    *) die "缺少 entitlement: $key
不带它打包,用户装完后插件联网/PYTHONPATH 注入会静默失效。" ;;
  esac
done
say "前置检查通过"

# ---------- 1. 准备暂存目录 ----------
say "准备暂存目录"
# 两个独立目录:
#   STAGE  —— 只有 app 和 Applications 链接,会被整个塞进镜像
#   WORK   —— 放临时 dmg
#
# 为什么必须分开:`hdiutil create -srcfolder STAGE` 会把 STAGE 里
# **所有东西**打进镜像。如果 tmp.dmg 也在 STAGE 里面,就等于
# "把正在创建的镜像打进它自己",hdiutil 会报错或产出畸形镜像。
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/omnilaunch-stage.XXXXXX")"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/omnilaunch-work.XXXXXX")"
VOL_NAME="$APP_NAME"
MOUNT_POINT="/Volumes/$VOL_NAME"

cleanup() {
  # 卸载可能残留的挂载点
  if mount | grep -q "on $MOUNT_POINT "; then
    hdiutil detach "$MOUNT_POINT" -force -quiet 2>/dev/null || true
  fi
  rm -rf "$STAGE" "$WORK"
}
trap cleanup EXIT

# 拷贝 .app(ditto 保留权限、扩展属性、符号链接;
# cp -R 会丢签名所需的元数据)
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"

say "暂存内容:"
ls -la "$STAGE" | sed 's/^/    /'

# ---------- 2. 创建可写临时镜像 ----------
#
# 分两步:先做可写镜像(能在里面摆布局),再转成压缩的只读镜像。
# 一步到位的话没法写 .DS_Store。
say "创建可写镜像"
TMP_DMG="$WORK/tmp.dmg"

# 用 -srcfolder 让 hdiutil 自己算容量,不显式指定 -size。
#
# 为什么:早先写 `-size 140m` 配合 -srcfolder,hdiutil 会先建一个
# 140MB 的空卷再把内容拷进去,而 .app 一旦超过这个值就直接
# "no space left"。让它自己估容量更稳。
#
# -fs HFS+:DMG 的标准文件系统。不要用 APFS —— 老系统挂不上。
hdiutil create -srcfolder "$STAGE" \
  -volname "$VOL_NAME" \
  -fs HFS+ \
  -format UDRW \
  -ov \
  "$TMP_DMG" -quiet

# ---------- 3. 挂载并设置窗口布局 ----------
say "设置窗口布局"
# 先卸载可能存在的同名卷(用户之前挂过)
if [ -d "$MOUNT_POINT" ]; then
  hdiutil detach "$MOUNT_POINT" -force -quiet 2>/dev/null || true
fi

hdiutil attach "$TMP_DMG" -readwrite -noverify -noautoopen -quiet \
  -mountpoint "$MOUNT_POINT"

# 用 AppleScript 把窗口调成"左边 app、右边 Applications"的经典布局。
# 失败不致命 —— 用户照样能拖,只是窗口布局是默认的。
apply_layout() {
  osascript <<APPLESCRIPT 2>/dev/null || return 1
tell application "Finder"
    tell disk "$VOL_NAME"
        open
        set current view of container window to icon view
        set toolbar visible of container window to false
        set statusbar visible of container window to false
        set the bounds of container window to {200, 120, 800, 520}
        set theViewOptions to the icon view options of container window
        set arrangement of theViewOptions to not arranged
        set icon size of theViewOptions to 120
        set position of item "$APP_NAME.app" of container window to {150, 190}
        set position of item "Applications" of container window to {450, 190}
        close
        open
        update without registering applications
        delay 1
        close
    end tell
end tell
APPLESCRIPT
}

if apply_layout; then
  say "窗口布局已设置"
else
  warn "AppleScript 布局设置失败(不影响安装,只是窗口布局是默认的)"
  warn "常见原因:终端没有「自动化 → Finder」权限"
fi

# 确保 .DS_Store 落盘
sync
sleep 1

hdiutil detach "$MOUNT_POINT" -force -quiet 2>/dev/null || true

# ---------- 4. 转成压缩只读镜像 ----------
say "压缩为最终 dmg"
FINAL_DMG="$DIST/$DMG_NAME.dmg"
rm -f "$FINAL_DMG"

hdiutil convert "$TMP_DMG" -format UDZO -imagekey zlib-level=9 \
  -o "$FINAL_DMG" -quiet

# ---------- 5. 签名镜像 ----------
#
# DMG 本身也能签名。用户下载后 Gatekeeper 会检查,
# 没签名的话某些系统版本会提示"镜像已损坏"。
SIGN_ID="${OMNILAUNCH_SIGN_ID:--}"
if [ "$SIGN_ID" = "-" ]; then
  warn "ad-hoc 签名 dmg。用户首次打开仍需在「隐私与安全性」里点「仍要打开」。"
else
  say "签名 dmg"
  codesign --force --sign "$SIGN_ID" "$FINAL_DMG" 2>/dev/null \
    || warn "dmg 签名失败(不影响挂载安装)"
fi

# ---------- 6. 验证 ----------
say "验证镜像"
hdiutil verify "$FINAL_DMG" -quiet && say "镜像完整" || die "镜像校验失败"

SIZE="$(du -h "$FINAL_DMG" | cut -f1)"
echo ""
echo "完成:"
echo "  $FINAL_DMG  ($SIZE)"
echo ""
echo "用户操作:双击 dmg → 把 $APP_NAME 拖进 Applications → 推出镜像"
echo ""
echo "首次打开若提示「无法验证开发者」:"
echo "  系统设置 → 隐私与安全性 → 找到 $APP_NAME 点「仍要打开」"

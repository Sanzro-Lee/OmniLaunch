#!/usr/bin/env bash
# macOS 打包脚本。在 Mac 上运行:
#
#   chmod +x scripts/package_macos.sh
#   ./scripts/package_macos.sh
#
# 产物:
#   dist/OmniLaunch.app        可直接双击
#   dist/OmniLaunch-<ver>-macos-<arch>.zip   分发包
#
# ## 为什么需要这个脚本而不是一行 cargo build
#
# 1. **签名与公证**:macOS 15 (Sequoia) 起未签名的 .app 双击会被拦,
#    需要 ad-hoc 签名至少(`codesign --sign -`)。
# 2. **辅助功能权限**:CapsLock 层依赖 CGEventTap,没有这个权限
#    整个功能静默失效。脚本会打印引导。
# 3. **架构**:Apple Silicon 出 arm64,M 系列之前的 Intel 机出 x86_64。
#    要同时支持就出 universal binary。
#
# ## 前置
#
#   xcode-select --install          # Xcode 命令行工具
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

APP_NAME="OmniLaunch"
BUNDLE_ID="com.omnilaunch.desktop"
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
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[注意]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[失败]\033[0m %s\n' "$*" >&2; exit 1; }

# ---------- 0. 环境检查 ----------
say "检查构建环境"
command -v cargo >/dev/null || die "找不到 cargo。先装 Rust: https://rustup.rs"
xcode-select -p >/dev/null 2>&1 || die "缺少 Xcode 命令行工具。运行: xcode-select --install"

HOST_ARCH="$(uname -m)"   # arm64 或 x86_64
say "主机架构: $HOST_ARCH"

# ---------- 1. 决定目标架构 ----------
# 默认只出本机架构(快);传 --universal 出双架构
TARGETS=()
UNIVERSAL=0
for arg in "$@"; do
  case "$arg" in
    --universal) UNIVERSAL=1 ;;
    --help|-h)
      echo "用法: $0 [--universal]"
      echo "  --universal  同时构建 arm64 与 x86_64 并合并为通用二进制"
      exit 0 ;;
  esac
done

if [ "$UNIVERSAL" = "1" ]; then
  TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
  say "通用二进制模式: ${TARGETS[*]}"
else
  if [ "$HOST_ARCH" = "arm64" ]; then
    TARGETS=(aarch64-apple-darwin)
  else
    TARGETS=(x86_64-apple-darwin)
  fi
  say "单架构模式(加 --universal 可出通用二进制): ${TARGETS[*]}"
fi

for t in "${TARGETS[@]}"; do
  rustup target list --installed | grep -qx "$t" || {
    say "安装 target $t"
    rustup target add "$t"
  }
done

# ---------- 2. 编译 ----------
BINARIES=()
for t in "${TARGETS[@]}"; do
  say "编译 $t (release)"
  cargo build -p omnilaunch --release --target "$t"
  BINARIES+=("$ROOT/target/$t/release/omnilaunch")
done

# ---------- 3. 组装 .app ----------
say "组装 $APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

if [ "${#BINARIES[@]}" -gt 1 ]; then
  say "合并为通用二进制"
  lipo -create -output "$APP/Contents/MacOS/$APP_NAME" "${BINARIES[@]}"
else
  cp "${BINARIES[0]}" "$APP/Contents/MacOS/$APP_NAME"
fi
chmod +x "$APP/Contents/MacOS/$APP_NAME"

# 插件运行时:内置的 wox.py。
# 插件通过 PYTHONPATH 找它 —— 缺了的话所有 `from wox import Wox`
# 的插件都会报 ModuleNotFoundError(Python/JS 插件几乎都这样写)。
RUNTIME_SRC="$ROOT/omnilaunch/runtime"
RUNTIME_DST="$APP/Contents/Resources/runtime"
if [ -d "$RUNTIME_SRC" ]; then
  say "复制插件运行时"
  mkdir -p "$RUNTIME_DST"
  cp "$RUNTIME_SRC"/*.py "$RUNTIME_DST"/ 2>/dev/null || true
else
  warn "未找到 $RUNTIME_SRC,Python 插件可能无法导入 wox"
fi

# 图标:Tauri 在构建时已把图标嵌进二进制,
# 但 Finder 里显示的是 .icns,需要单独放
ICNS="$ROOT/omnilaunch/icons/icon.icns"
if [ -f "$ICNS" ]; then
  cp "$ICNS" "$APP/Contents/Resources/icon.icns"
else
  warn "未找到 $ICNS,应用将使用默认图标"
fi

# Info.plist
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$APP_NAME</string>
    <key>CFBundleDisplayName</key><string>$APP_NAME</string>
    <key>CFBundleExecutable</key><string>$APP_NAME</string>
    <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>icon.icns</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>

    <!-- 启动器不该出现在 Dock 里:它是热键唤出的浮层,常驻会占一个 Dock 位 -->
    <key>LSUIElement</key><true/>

    <!-- 辅助功能:CGEventTap 拦截 CapsLock 组合键必需。
         用户仍需在「系统设置 → 隐私与安全性 → 辅助功能」里手动勾选,
         这个键的作用是让系统在首次使用时正确地把本应用列进去。 -->
    <key>NSAppleEventsUsageDescription</key>
    <string>OmniLaunch 需要此权限以拦截 CapsLock 组合键。</string>

    <!-- 除非用户主动点击,否则不请求自动化权限 -->
    <key>NSAccessibilityUsageDescription</key>
    <string>用于把 CapsLock 变成修饰键(方向键、窗口管理等)。</string>
</dict>
</plist>
PLIST

# ---------- 4. 签名 ----------
say "签名(ad-hoc)"
# 有开发者证书就用,没有就 ad-hoc。ad-hoc 签名能让 macOS 不把它当损坏文件,
# 但首次打开仍会提示"无法验证开发者",需要在「隐私与安全性」里点"仍要打开"。
SIGN_ID="${OMNILAUNCH_SIGN_ID:--}"
if [ "$SIGN_ID" = "-" ]; then
  warn "使用 ad-hoc 签名。首次打开需在「系统设置 → 隐私与安全性」点「仍要打开」。"
  warn "有开发者证书的话:OMNILAUNCH_SIGN_ID=\"Developer ID Application: ...\" $0"
fi

# 注意:这里**不允许**静默降级。
#
# 之前的写法是"带 entitlements 签名失败就退回无 entitlements 的 ad-hoc"。
# 那是最坏的失败模式:应用照样能双击打开,但插件全部失效 ——
#   - 没有 network.client        → 有道翻译报 ConnectionError
#   - 没有 allow-dyld-env        → PYTHONPATH 被剥离,内置 wox.py 注入失败
#   - 没有 apple-events          → 打开文件/定位静默失败
# 用户会以为是我们功能没做,而不是打包漏了权限。
#
# 所以:签不上就失败,让人立刻看到。
if ! codesign --force --deep --sign "$SIGN_ID" \
     --options runtime \
     --entitlements "$ROOT/omnilaunch/entitlements.plist" \
     "$APP"; then
  die "签名失败。若用 Developer ID,检查证书是否有效;\
ad-hoc 签名失败通常是 Info.plist 或资源有问题。\
不要跳过 entitlements —— 少了它插件功能会全部失效。"
fi

say "验证签名"
codesign -dv "$APP" 2>&1 | head -5 || warn "签名验证有告警(ad-hoc 属正常)"

# ---------- 4b. 验证 entitlements 真的带上了 ----------
#
# 这一步是关键:签名"成功"不代表 entitlements 生效。
# 把实际生效的权限打出来,缺任何一项就失败。
say "验证 entitlements"
ENTITLEMENTS_OUT="$(codesign -d --entitlements :- "$APP" 2>/dev/null || true)"
MISSING=""
for key in \
  "com.apple.security.automation.apple-events" \
  "com.apple.security.cs.allow-jit" \
  "com.apple.security.network.client" \
  "com.apple.security.cs.allow-dyld-environment-variables"; do
  case "$ENTITLEMENTS_OUT" in
    *"$key"*) : ;;
    *) MISSING="$MISSING $key" ;;
  esac
done

if [ -n "$MISSING" ]; then
  warn "缺少以下 entitlement:$MISSING"
  warn "后果:插件联网/PYTHONPATH 注入/打开文件 会静默失效。"
  echo "$ENTITLEMENTS_OUT" | head -30
  die "entitlements 不完整,拒绝产出这个包"
fi
say "entitlements 完整"

# ---------- 4c. 验证 runtime 真的在包里 ----------
if [ ! -f "$APP/Contents/Resources/runtime/wox.py" ]; then
  die "包里缺 Resources/runtime/wox.py。\
所有 \`from wox import Wox\` 的插件都会 ModuleNotFoundError。"
fi
say "插件运行时已就位"

# ---------- 5. 打包 DMG ----------
#
# DMG 是 macOS 的标准分发格式:用户双击挂载,把 app 拖进
# Applications 就装完。比 zip 友好得多(zip 要用户自己解压、
# 自己找位置、自己处理"从 Downloads 直接运行"的权限问题)。
say "打包 dmg"
DMG_OUT="$DIST/$APP_NAME-$VERSION-macos-$([ "$UNIVERSAL" = "1" ] && echo universal || echo "$HOST_ARCH").dmg"
if "$ROOT/scripts/package_dmg.sh" "$APP" "$([ "$UNIVERSAL" = "1" ] && echo universal || echo "$HOST_ARCH")" > /dev/null 2>&1; then
  say "dmg 已生成"
else
  warn "dmg 生成失败,继续出 zip 兜底。单独运行看原因:"
  warn "  ./scripts/package_dmg.sh $APP"
fi

# ---------- 6. 打包 zip(兜底) ----------
#
# 仍然保留 zip:有些用户/CI 环境不方便挂载镜像。
say "打包 zip"
cd "$DIST"
ZIP_NAME="$APP_NAME-$VERSION-macos-$([ "$UNIVERSAL" = "1" ] && echo universal || echo "$HOST_ARCH").zip"
rm -f "$ZIP_NAME"
# ditto 保留资源分支和权限,macOS 分发必须用它(cp/zip 会丢属性)
ditto -c -k --sequesterRsrc --keepParent "$APP_NAME.app" "$ZIP_NAME"
# Tauri updater consumes a signed tarball containing the .app bundle.
UPDATE_ARCH="$HOST_ARCH"
[ "$UPDATE_ARCH" = "arm64" ] && UPDATE_ARCH="aarch64"
UPDATE_ARCHIVE="$DIST/OmniLaunch-darwin-$UPDATE_ARCH.app.tar.gz"
tar -czf "$UPDATE_ARCHIVE" "$APP_NAME.app"
if [ -n "${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" ]; then
  cargo tauri signer sign --private-key-path "$TAURI_SIGNING_PRIVATE_KEY_PATH" \
    --app-version "$VERSION" "$UPDATE_ARCHIVE"
else
  warn "未设置 TAURI_SIGNING_PRIVATE_KEY_PATH,自动更新包不会生成"
fi
cd "$ROOT"

SIZE=$(du -sh "$APP" | cut -f1)
say "完成"
echo
echo "  $APP                       ($SIZE)"
[ -f "$DMG_OUT" ] && echo "  $DMG_OUT  ($(du -h "$DMG_OUT" | cut -f1))  ← 分发给用户用这个"
echo "  $DIST/$ZIP_NAME"
echo
echo "下一步:"
echo "  1. 双击 dmg,把 $APP_NAME 拖进 Applications"
echo "  2. 首次启动后,在「系统设置 → 隐私与安全性 → 辅助功能」里勾选 $APP_NAME"
echo "     (没有这一步,CapsLock 组合键完全无反应,且不会有任何报错)"
echo "  3. 按 Alt+Space 呼出搜索框"
echo "  4. 跑 ./scripts/diagnose_macos.sh 确认插件链路正常"

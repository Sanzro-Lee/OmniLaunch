#!/usr/bin/env bash
# 在 GitHub 发布 Release 并上传两平台的安装包。
#
# ## 前置
#
# 需要一个有 `repo` 权限的 GitHub Personal Access Token。
# 创建:https://github.com/settings/tokens
#     → Generate new token (classic) → 勾选 `repo`
#
# ## 用法
#
#   export GH_TOKEN=ghp_xxxxxxxxxxxx
#   ./scripts/publish_release.sh
#
# 或者传参:
#
#   ./scripts/publish_release.sh ghp_xxxxxxxxxxxx
#
# ## 为什么不用 gh release create
#
# 用纯 git + curl 实现,不依赖 gh CLI 装在哪。
# 逻辑等价,而且能精确控制上传顺序与失败重试。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

REPO="Sanzro-Lee/OmniLaunch"
# 版本从 Cargo.toml 读,不硬编码 ——
# 改版本忘了改脚本,会发出名字和内容不符的包。
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/p' Cargo.toml \
  | grep -m1 '^version' \
  | sed -E 's/^version[[:space:]]*=[[:space:]]*"([^"]*)".*/\1/')"

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] \
  || { echo "无法从 Cargo.toml 解析版本号(得到 '$VERSION')"; exit 1; }

TAG="v$VERSION"
NAME="OmniLaunch $VERSION"

# 产物路径。都从本仓库 dist/ 取 —— 跨平台构建产出的包先拷进来。
WIN_ZIP="$ROOT/dist/OmniLaunch-$VERSION-windows-x64.zip"
MAC_ZIP="$ROOT/dist/OmniLaunch-$VERSION-macos-arm64.zip"
MAC_DMG="$ROOT/dist/OmniLaunch-$VERSION-macos-arm64.dmg"
WIN_UPDATER="$ROOT/dist/OmniLaunch-windows-x86_64-nsis.exe"
MAC_UPDATER="$ROOT/dist/OmniLaunch-darwin-aarch64.app.tar.gz"
UPDATER_MANIFEST="$ROOT/dist/latest.json"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[失败]\033[0m %s\n' "$*" >&2; exit 1; }

TOKEN="${1:-${GH_TOKEN:-}}"
[ -n "$TOKEN" ] || die "缺少 GH_TOKEN。
创建一个有 repo 权限的 token: https://github.com/settings/tokens
然后: export GH_TOKEN=ghp_xxxx && $0"

[ -f "$WIN_ZIP" ] || die "找不到 Windows 包: $WIN_ZIP"
[ -f "$MAC_ZIP" ] || die "找不到 macOS 包: $MAC_ZIP"
[ -f "$WIN_UPDATER" ] || die "缺少已签名 Windows updater 包。运行 scripts/package_windows.py 并设置 TAURI_SIGNING_PRIVATE_KEY_PATH"
[ -f "$WIN_UPDATER.sig" ] || die "缺少 Windows updater 签名"
[ -f "$MAC_UPDATER" ] || die "缺少 macOS updater tarball。运行 scripts/package_macos.sh 并设置 TAURI_SIGNING_PRIVATE_KEY_PATH"
[ -f "$MAC_UPDATER.sig" ] || die "缺少 macOS updater 签名"
python3 "$ROOT/scripts/generate_updater_manifest.py" "$ROOT/dist" "$VERSION"

# dmg 可选:macOS 用户更习惯拖 app,但 zip 也能用。
# 没有 dmg 就只发 zip,不阻断发布。
if [ -f "$MAC_DMG" ]; then
  say "检测到 dmg,一并上传"
else
  say "没有 dmg,只上传 zip"
fi

API="https://api.github.com/repos/$REPO"
AUTH_H="-H"
AUTH="Authorization: Bearer $TOKEN"
JSON_H="${API}/releases"

say "验证 token"
USER_JSON="$(curl -sS -H "$AUTH" https://api.github.com/user)"
LOGIN="$(echo "$USER_JSON" | grep -o '"login"[[:space:]]*:[[:space:]]*"[^"]*"' | head -1 | sed 's/.*"\([^"]*\)"$/\1/')"
[ -n "$LOGIN" ] || die "token 无效。返回: $(echo "$USER_JSON" | head -3)"
say "已认证为 $LOGIN"

# ---------- 1. 创建 tag(如不存在) ----------
say "检查 tag $TAG"
if git ls-remote --tags origin "$TAG" 2>/dev/null | grep -q "$TAG"; then
  say "tag 已存在"
else
  git tag -f "$TAG" 2>/dev/null || true
  git push origin "$TAG" 2>&1 | tail -2
fi

# ---------- 2. 创建 Release ----------
say "创建 Release"

# 先查是否已存在,避免重复创建报 422
EXISTING="$(curl -sS -H "$AUTH" "$JSON_H/tags/$TAG" | grep -o '"id"[[:space:]]*:[[:space:]]*[0-9]*' | head -1 | grep -o '[0-9]*$' || true)"

BODY='{
  "tag_name": "'"$TAG"'",
  "target_commitish": "main",
  "name": "'"$NAME"'",
  "body": "## OmniLaunch '"$VERSION"'\n\n把 Wox(启动器)、Everything(秒搜)、CapsLock+(键盘层)合成一个跨平台软件。\n\n### 两个平台的功能完全对等\n\n- **文件搜索**:拼音首字母、模糊匹配、200 万条目毫秒级\n- **计算器**:输入算式直接算,支持中文单位与全角符号\n- **Wox 插件**:真实的有道翻译插件实测可用,配置在 UI 里填\n- **CapsLock+ 键盘层**:短按切换大小写,长按进入修饰模式\n  - 按住 `CapsLock+J` 光标持续下移,不用连按\n  - 字母区全给光标移动,`F1`~`F4` 窗口管理\n\n### 下载\n\n| 平台 | 文件 |\n|---|---|\n| Windows x64 | `OmniLaunch-'"$VERSION"'-windows-x64.zip` |\n| macOS arm64 | `OmniLaunch-'"$VERSION"'-macos-arm64.zip` |\n\n### Windows\n\n解压后双击 `OmniLaunch.exe`。按 `Alt+Space` 呼出。\n\n### macOS\n\n解压后把 `OmniLaunch.app` 拖进 Applications。\n\n首次打开若提示「无法验证开发者」:\n系统设置 → 隐私与安全性 → 点「仍要打开」。\n\n**必须在「辅助功能」里勾选 OmniLaunch**,否则 CapsLock 组合键完全无反应且不报错。\n\n插件需要 Python:`brew install python3 && pip3 install requests`\n\n### 已知限制\n\n- 仅提供 Apple Silicon(arm64)构建\n- C# 类型的 Wox 插件不支持(需要 .NET 托管宿主)\n",
  "draft": false,
  "prerelease": false
}'

if [ -n "$EXISTING" ]; then
  say "Release 已存在(id=$EXISTING),更新它"
  RELEASE_ID="$EXISTING"
  curl -sS -X PATCH -H "$AUTH" -H "Accept: application/vnd.github+json" \
    -d "$BODY" "$JSON_H/$RELEASE_ID" -o /dev/null
else
  RESP="$(curl -sS -X POST -H "$AUTH" -H "Accept: application/vnd.github+json" \
    -d "$BODY" "$JSON_H")"
  RELEASE_ID="$(echo "$RESP" | grep -o '"id"[[:space:]]*:[[:space:]]*[0-9]*' | head -1 | grep -o '[0-9]*$')"
  [ -n "$RELEASE_ID" ] || die "创建失败: $(echo "$RESP" | head -5)"
  say "Release 已创建(id=$RELEASE_ID)"
fi

UPLOAD="https://uploads.github.com/repos/$REPO/releases/$RELEASE_ID/assets"

# ---------- 3. 上传资产 ----------
upload() {
  local file="$1"
  local name
  name="$(basename "$file")"
  local size
  size="$(stat -c%s "$file" 2>/dev/null || stat -f%z "$file")"

  # 已存在同名资产则先删(重跑时避免 422)
  local existing
  existing="$(curl -sS -H "$AUTH" "$API/releases/$RELEASE_ID/assets" \
    | grep -o "\"id\"[[:space:]]*:[[:space:]]*[0-9]*,[^}]*\"name\"[[:space:]]*:[[:space:]]*\"$name\"" \
    | grep -o '"id"[[:space:]]*:[[:space:]]*[0-9]*' | head -1 | grep -o '[0-9]*$' || true)"
  if [ -n "$existing" ]; then
    say "  删除已存在的 $name"
    curl -sS -X DELETE -H "$AUTH" "$API/releases/assets/$existing" -o /dev/null
  fi

  say "  上传 $name ($((size/1024/1024)) MB)"
  local code
  code="$(curl -sS -o /dev/null -w '%{http_code}' \
    -X POST \
    -H "$AUTH" \
    -H "Content-Type: application/zip" \
    --data-binary "@$file" \
    "$UPLOAD?name=$name")"

  if [ "$code" = "201" ]; then
    say "  完成 ($name)"
  else
    die "上传 $name 失败,HTTP $code"
  fi
}

say "上传安装包"
upload "$WIN_ZIP"
upload "$MAC_ZIP"
upload "$WIN_UPDATER"
upload "$MAC_UPDATER"
upload "$UPDATER_MANIFEST"
[ -f "$MAC_DMG" ] && upload "$MAC_DMG"

true

# ---------- 4. 汇总 ----------
say "完成"
echo ""
echo "  https://github.com/$REPO/releases/tag/$TAG"
echo ""
echo "安装包:"
echo "  Windows: OmniLaunch-$VERSION-windows-x64.zip"
echo "  macOS:   OmniLaunch-$VERSION-macos-arm64.zip"

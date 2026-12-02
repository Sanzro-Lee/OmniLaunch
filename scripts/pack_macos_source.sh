#!/usr/bin/env bash
# 把 macOS 构建所需的一切打成一个 zip。
#
# ## 包含什么
#
#   源码(两个 crate + UI)
#   打包与自检脚本
#   Cargo.lock(锁定依赖版本,保证 Mac 上装出来的和我们测的一样)
#   runtime/wox.py(插件运行时)
#   entitlements.plist(插件必需的权限)
#   vendor/(拼音词典,构建时要用)
#   README + 构建说明
#
# ## 不包含什么
#
#   target/        —— Windows 的编译产物,在 Mac 上没用且体积巨大
#   dist/          —— Windows 的 exe,同上
#   .git/          —— 不需要历史
#   *.png (截图)   —— 调试用的,不是构建输入
#
# ## 为什么带 Cargo.lock
#
# 不带的话 Mac 上会解析出不同的依赖版本。我们所有测试都是在
# 当前 lock 下跑的,换个版本可能引入新的编译错误或行为差异。
# 构建可复现比"用最新版"重要。
#
# ## 为什么用 Python 打包而不是 zip 命令
#
# zip 能存 Unix 权限位,但行为依赖本机 umask。用 zipfile 直接写
# external_attr 更可控 —— 无论这个脚本在哪跑,产出的 zip 在 Mac 上
# 解压后 scripts/*.sh 都可执行。
#
# 用法:
#   ./scripts/pack_macos_source.sh                # 产出 dist/omnilaunch-<ver>-macos-src.zip
#   ./scripts/pack_macos_source.sh --with-target  # 附带 Windows 产物(一般不用)

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# 输出辅助函数必须定义在任何使用之前 ——
# 版本校验会用到 die,放后面会导致 "die: command not found"。
say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[注意]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[失败]\033[0m %s\n' "$*" >&2; exit 1; }

# 版本号在 crate 里是 `version.workspace = true`,继承工作区定义。
# 直接 grep crate 的 Cargo.toml 会拿到 "version.workspace = true" 这串文字。
# 所以:
#   1. 先看 crate 是不是继承
#   2. 继承就读根 Cargo.toml 的 [workspace.package] version
read_version() {
  # crate 里可能是两种形态:
  #   version = "0.1.0"           直接写死
  #   version.workspace = true    继承工作区([workspace.package] version)
  local heredoc_line
  heredoc_line="$(grep -m1 '^version' omnilaunch/Cargo.toml)"

  case "$heredoc_line" in
    *workspace*true*|"")
      # 继承 —— 读根 Cargo.toml 的 [workspace.package] 段
      sed -n '/^\[workspace\.package\]/,/^\[/p' Cargo.toml \
        | grep -m1 '^version' \
        | sed -E 's/^version[[:space:]]*=[[:space:]]*"([^"]*)".*/\1/'
      ;;
    *'"'*)
      # 直接写死 —— 取引号里的内容
      echo "$heredoc_line" | sed -E 's/^version[[:space:]]*=[[:space:]]*"([^"]*)".*/\1/'
      ;;
    *)
      echo ""
      ;;
  esac
}

VERSION="$(read_version)"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] \
  || die "解析版本号失败(得到 '$VERSION')。检查 Cargo.toml 的 version 字段。"
OUT_DIR="$ROOT/dist"
PKG_DIR_NAME="omnilaunch-$VERSION-macos-src"
ZIP_PATH="$OUT_DIR/$PKG_DIR_NAME.zip"

WITH_TARGET=0
for arg in "$@"; do
  case "$arg" in
    --with-target) WITH_TARGET=1 ;;
    --help|-h)
      echo "用法: $0 [--with-target]"
      echo "  --with-target  额外带上 Windows 编译产物(默认不带)"
      exit 0 ;;
  esac
done

mkdir -p "$OUT_DIR"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/omnilaunch-pack.XXXXXX")"
DEST="$WORK/$PKG_DIR_NAME"
mkdir -p "$DEST"

cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

# ---------- 1. 必须存在的文件 ----------
say "检查构建输入"

REQUIRED=(
  "Cargo.toml"
  "Cargo.lock"
  "omnilaunch/Cargo.toml"
  "omnilaunch/src/lib.rs"
  "omnilaunch/src/main.rs"
  "omnilaunch/tauri.conf.json"
  "omnilaunch/entitlements.plist"
  "omnilaunch/capabilities/default.json"
  "omnilaunch/runtime/wox.py"
  "omnilaunch-core/Cargo.toml"
  "ui/index.html"
  "ui/src/launcher.js"
  "scripts/package_macos.sh"
  "scripts/package_dmg.sh"
  "scripts/diagnose_macos.sh"
)
for f in "${REQUIRED[@]}"; do
  [ -e "$f" ] || die "缺少必需文件: $f"
done
say "必需文件齐全"

# ---------- 2. 复制源码 ----------
say "复制源码"

copy() {
  local src="$1"
  local dst="$DEST/$src"
  mkdir -p "$(dirname "$dst")"
  cp -R "$src" "$dst"
}

copy Cargo.toml
copy Cargo.lock
copy README.md

# 两个 crate(排除 target 与二进制产物)
for crate in omnilaunch-core omnilaunch; do
  find "$crate" -type f \
    -not -path "$crate/target/*" \
    -not -name "*.exe" \
    -not -name "*.pdb" \
    -not -name "*.dll" \
    | while IFS= read -r f; do copy "$f"; done
done

find ui -type f | while IFS= read -r f; do copy "$f"; done

for f in scripts/package_macos.sh scripts/package_dmg.sh scripts/diagnose_macos.sh; do
  copy "$f"
done

if [ -d docs ]; then
  find docs -type f -name "*.md" | while IFS= read -r f; do copy "$f"; done
fi

if [ -d vendor ]; then
  find vendor -type f | while IFS= read -r f; do copy "$f"; done
fi

if [ "$WITH_TARGET" = "1" ] && [ -d dist/OmniLaunch ]; then
  warn "附带 Windows 产物(体积会大很多)"
  mkdir -p "$DEST/windows-build"
  cp -R dist/OmniLaunch/. "$DEST/windows-build/" 2>/dev/null || true
fi

# ---------- 3. 构建说明 ----------
say "生成构建说明"

cat > "$DEST/BUILD-macOS.md" <<'BUILDEOF'
# 在 macOS 上构建 OmniLaunch

这个包包含全部源码与构建脚本。

## 前置

```bash
# 1. Xcode 命令行工具(提供 cc / clang)
xcode-select --install

# 2. Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
# 装完重开终端,或 source "$HOME/.cargo/env"
```

Node.js 只在你要重新构建前端时需要 —— 源码里已带入编译好的 UI 资源,
直接用即可。

## 构建

```bash
chmod +x scripts/*.sh          # 从 zip 解压常见丢失可执行位

./scripts/package_macos.sh                 # 本机架构
./scripts/package_macos.sh --universal     # arm64 + x86_64 通用二进制
```

产物在 `dist/`:

| 文件 | 用途 |
|---|---|
| `OmniLaunch.app` | 直接双击 |
| `OmniLaunch-<ver>-macos-<arch>.dmg` | 分发给用户 |
| `OmniLaunch-<ver>-macos-<arch>.zip` | 兜底 |

## 打包后自检(重要)

```bash
./scripts/diagnose_macos.sh dist/OmniLaunch.app
```

逐项验证插件链路:

- `.app` 结构、`Contents/Resources/runtime/wox.py`
- entitlements(`network.client` / `allow-dyld-env` / `apple-events`)
- Python 解释器位置
- PYTHONPATH 注入是否被 Python 看到
- URL 双重编码补丁(中文查询的关键)
- 已装插件状态

任何一项 ✗ 都意味着插件功能会坏,按提示修。

## 首次运行

1. 双击 dmg,把 OmniLaunch 拖进 Applications
2. 若提示「无法验证开发者」:
   系统设置 → 隐私与安全性 → 找到 OmniLaunch 点「仍要打开」
3. 必须在「系统设置 → 隐私与安全性 → 辅助功能」里勾选 OmniLaunch
   (不勾的话 CapsLock 组合键完全无反应,且不会有任何报错)
4. 按 Alt+Space 呼出搜索框

## 装插件

设置 → 插件 → 填目录路径 → 安装 → 点「配置」填密钥。

联网插件需要 Python 与 requests:

```bash
brew install python3
pip3 install requests
```

## 排错

| 现象 | 原因 |
|---|---|
| 按 Alt+Space 没反应 | 没给辅助功能权限 |
| `ModuleNotFoundError: wox` | `Resources/runtime/wox.py` 缺失,重跑 package_macos.sh |
| `ConnectionError` | entitlements 缺 `network.client` |
| 中文查询 `errorCode: 202` | 双重编码补丁没生效,跑 diagnose_macos.sh |
| `ModuleNotFoundError: requests` | `pip3 install requests` |

## 目录结构

```
.
├── Cargo.toml              # 工作区定义
├── Cargo.lock              # 锁定依赖版本
├── omnilaunch/             # Tauri 应用
│   ├── src/                # Rust 后端
│   ├── runtime/wox.py      # Wox 插件运行时(内置)
│   ├── entitlements.plist  # macOS 权限声明
│   ├── capabilities/       # Tauri v2 权限
│   └── tauri.conf.json
├── omnilaunch-core/        # 索引与搜索核心
├── ui/                     # 前端(原生 JS,无构建步骤)
├── vendor/                 # 拼音词典
└── scripts/
    ├── package_macos.sh    # 主打包脚本
    ├── package_dmg.sh      # dmg 生成
    └── diagnose_macos.sh   # 插件链路自检
```
BUILDEOF

# ---------- 4. 打包 zip ----------
say "打包 zip(保留可执行位)"

PY_BIN=""
for cand in python3 python py; do
  if command -v "$cand" >/dev/null 2>&1; then
    PY_BIN="$cand"
    break
  fi
done
[ -n "$PY_BIN" ] || die "找不到 Python,无法打包"

"$PY_BIN" - "$DEST" "$ZIP_PATH" <<'PYEOF' || die "zip 生成失败"
import os
import sys
import zipfile

dest, out = sys.argv[1], sys.argv[2]
parent = os.path.dirname(dest)

with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for dirpath, dirnames, filenames in os.walk(dest):
        dirnames[:] = [d for d in dirnames if d != "target"]

        arc_dir = os.path.relpath(dirpath, parent).replace(os.sep, "/")

        if not filenames and not dirnames:
            info = zipfile.ZipInfo(arc_dir + "/")
            info.external_attr = (0o40755 << 16) | 0x10
            z.writestr(info, "")
            continue

        for name in filenames:
            full = os.path.join(dirpath, name)
            arc = os.path.relpath(full, parent).replace(os.sep, "/")

            info = zipfile.ZipInfo.from_file(full, arc)
            info.compress_type = zipfile.ZIP_DEFLATED

            # 可执行位给:所有 .sh,以及 scripts/ 下的一切
            is_exec = name.endswith(".sh") or "/scripts/" in arc
            info.external_attr = ((0o755 if is_exec else 0o644) << 16) | 0x20

            with open(full, "rb") as fh:
                z.writestr(info, fh.read())

print(out)
PYEOF

[ -f "$ZIP_PATH" ] || die "zip 生成失败"

# ---------- 5. 校验 ----------
say "校验 zip"

LIST="$("$PY_BIN" - "$ZIP_PATH" <<'PYCHK'
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as z:
    names = z.namelist()

print(len(names))
for n in names:
    print(n)
PYCHK
)"

COUNT="$(echo "$LIST" | head -1)"

for must in \
  "BUILD-macOS.md" \
  "Cargo.lock" \
  "omnilaunch/runtime/wox.py" \
  "omnilaunch/entitlements.plist" \
  "scripts/package_macos.sh" \
  "scripts/package_dmg.sh" \
  "scripts/diagnose_macos.sh"; do
  if echo "$LIST" | grep -q "$must\$"; then
    :
  else
    die "zip 里缺少 $must"
  fi
done

# 确认没有混进 target 或 exe
if echo "$LIST" | grep -q "/target/"; then
  die "zip 里混进了 target 目录"
fi
if echo "$LIST" | grep -qi "\.exe\$"; then
  warn "zip 里有 .exe(Mac 上没用),确认是否误打包"
fi

SIZE="$(du -h "$ZIP_PATH" | cut -f1)"
echo ""
echo "完成:"
echo "  $ZIP_PATH  ($SIZE, $COUNT 个文件)"
echo ""
echo "在 Mac 上:"
echo "  1. 解压"
echo "  2. cd $PKG_DIR_NAME"
echo "  3. chmod +x scripts/*.sh"
echo "  4. ./scripts/package_macos.sh"
echo ""
echo "构建说明见包内 BUILD-macOS.md"

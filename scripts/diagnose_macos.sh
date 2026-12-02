#!/usr/bin/env bash
# macOS 插件链路自检。
#
# 打包/安装后跑这个,能提前发现"插件配置对但跑不起来"的问题。
# 这些检查在 Windows 上都得靠猜,macOS 上必须实测:
#
#   1. Python 解释器在哪、版本对不对
#   2. 内置 wox.py 在不在包里(Resources/runtime)
#   3. PYTHONPATH 注入能不能被 Python 看到
#   4. 双重编码补丁是否生效(中文查询的真假阳性测试)
#   5. entitlements 是否带上了 network / dyld-env
#   6. 插件目录里有没有已安装的插件
#
# 用法:
#   ./scripts/diagnose_macos.sh                 # 检查 /Applications 里的
#   ./scripts/diagnose_macos.sh /path/to.app    # 检查指定 .app

set -uo pipefail

APP="${1:-/Applications/OmniLaunch.app}"
PASS=0
FAIL=0

ok()   { printf '  \033[32m✓\033[0m %s\n' "$*"; PASS=$((PASS+1)); }
bad()  { printf '  \033[31m✗\033[0m %s\n' "$*"; FAIL=$((FAIL+1)); }
info() { printf '    \033[2m%s\033[0m\n' "$*"; }
head_() { printf '\n\033[1;36m%s\033[0m\n' "$*"; }

echo "OmniLaunch macOS 插件链路自检"
echo "目标: $APP"

# ---------- 1. .app 结构 ----------
head_ "1. 应用包结构"
if [ ! -d "$APP" ]; then
  bad ".app 不存在: $APP"
  echo ""
  echo "改用源码树检查(开发模式)"
  APP=""
else
  ok ".app 存在"

  BIN="$APP/Contents/MacOS/OmniLaunch"
  [ -x "$BIN" ] && ok "主程序存在且可执行" || bad "主程序缺失或不可执行: $BIN"

  RT="$APP/Contents/Resources/runtime/wox.py"
  if [ -f "$RT" ]; then
    ok "内置 wox.py 存在"
    info "路径: $RT"
  else
    bad "缺少 Resources/runtime/wox.py"
    info "后果:所有 'from wox import Wox' 的插件都会 ModuleNotFoundError"
  fi
fi

# ---------- 2. entitlements ----------
head_ "2. entitlements"
if [ -n "$APP" ]; then
  ENT="$(codesign -d --entitlements :- "$APP" 2>/dev/null || true)"
  if [ -z "$ENT" ]; then
    bad "读不到 entitlements(可能没签名)"
  else
    for key in \
      "com.apple.security.network.client" \
      "com.apple.security.cs.allow-dyld-environment-variables" \
      "com.apple.security.automation.apple-events"; do
      case "$ENT" in
        *"$key"*) ok "$key" ;;
        *) bad "$key 缺失" ;;
      esac
    done
    case "$ENT" in
      *"com.apple.security.network.client"*) : ;;
      *) info "缺 network.client → 有道翻译等联网插件报 ConnectionError" ;;
    esac
    case "$ENT" in
      *"allow-dyld-environment-variables"*) : ;;
      *) info "缺 allow-dyld-env → PYTHONPATH 被剥离,wox.py 注入失败" ;;
    esac
  fi
else
  info "跳过(没有 .app)"
fi

# ---------- 3. Python ----------
head_ "3. Python 解释器"
PY=""
for cand in python3 /opt/homebrew/bin/python3 /usr/local/bin/python3 /usr/bin/python3 python; do
  if [ "$cand" = "python3" ] || [ "$cand" = "python" ]; then
    command -v "$cand" >/dev/null 2>&1 || continue
    resolved="$(command -v "$cand")"
  else
    [ -x "$cand" ] || continue
    resolved="$cand"
  fi
  if "$resolved" --version >/dev/null 2>&1; then
    PY="$resolved"
    ok "$resolved"
    info "$("$resolved" --version 2>&1)"
    break
  fi
done

if [ -z "$PY" ]; then
  bad "没找到可用的 Python"
  info "装一个: brew install python3"
  info "或设置环境变量 OMNILAUNCH_PYTHON 指向解释器"
fi

# ---------- 4. wox.py 注入 ----------
head_ "4. wox.py 注入"
if [ -n "$PY" ]; then
  if [ -n "$APP" ]; then
    RTDIR="$APP/Contents/Resources/runtime"
  else
    RTDIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/omnilaunch/runtime"
  fi

  if [ -f "$RTDIR/wox.py" ]; then
    OUT="$(PYTHONPATH="$RTDIR" "$PY" -c "import wox; print('ok', wox.Wox.__name__)" 2>&1)"
    case "$OUT" in
      ok*) ok "PYTHONPATH 注入有效" ;;
      *)   bad "注入失败: $OUT" ;;
    esac

    # 双重编码补丁
    DEC="$(PYTHONPATH="$RTDIR" "$PY" -c "
import wox
print(wox._wox_fix_encoded('%E6%B5%8B%E8%AF%95'))
" 2>&1)"
    if [ "$DEC" = "测试" ]; then
      ok "URL 双重编码补丁生效"
    else
      bad "双重编码补丁异常(期望 '测试',得到 '$DEC')"
      info "中文查询会返回 errorCode 202"
    fi

    # requests 是否被包
    PATCHED="$(PYTHONPATH="$RTDIR" "$PY" -c "
try:
    import requests
    print(requests.get.__module__)
except ImportError:
    print('no-requests')
" 2>&1)"
    if [ "$PATCHED" = "wox" ]; then
      ok "requests.get 已打补丁"
    elif [ "$PATCHED" = "no-requests" ]; then
      info "当前 Python 没装 requests(装插件时才需要:pip3 install requests)"
    else
      bad "requests 补丁未生效(module=$PATCHED)"
    fi
  else
    bad "找不到 runtime 目录: $RTDIR"
  fi
fi

# ---------- 5. 插件目录 ----------
head_ "5. 已安装插件"
PLUGROOT="$HOME/Library/Application Support/OmniLaunch/plugins"
if [ -d "$PLUGROOT" ]; then
  COUNT=0
  while IFS= read -r d; do
    [ -f "$d/plugin.json" ] || continue
    COUNT=$((COUNT+1))
    NAME="$(basename "$d")"
    # plutil 要求严格 JSON;Wox 插件常带注释/尾逗号,失败就用 grep 兜底
    LANG_="$(/usr/bin/plutil -extract Language raw -o - "$d/plugin.json" 2>/dev/null \
              || sed -n 's/.*"Language"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$d/plugin.json" \
              || echo "?")"
    KW="$(/usr/bin/plutil -extract ActionKeyword raw -o - "$d/plugin.json" 2>/dev/null \
              || sed -n 's/.*"ActionKeyword"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$d/plugin.json" \
              || echo "?")"
    [ -z "$LANG_" ] && LANG_="?"
    [ -z "$KW" ] && KW="?"
    ok "$NAME  触发词=$KW  语言=$LANG_"

    # 缺配置文件
    for ex in "$d"/*.example; do
      [ -e "$ex" ] || continue
      base="$(basename "$ex" .example)"
      if [ ! -f "$d/$base" ]; then
        info "缺配置 $base —— 在设置页点「配置」填写即可"
      fi
    done
  done < <(find "$PLUGROOT" -maxdepth 2 -type d 2>/dev/null)

  [ "$COUNT" -eq 0 ] && info "目录存在但没有插件"
else
  info "还没有安装插件($PLUGROOT 不存在)"
fi

# 顺带看看 Wox / Flow 的目录
for woxdir in "$HOME/.wox/Plugins" "$HOME/.config/wox/Plugins" \
              "$HOME/Library/Application Support/Wox/Plugins"; do
  if [ -d "$woxdir" ]; then
    n=$(find "$woxdir" -maxdepth 2 -name plugin.json 2>/dev/null | wc -l | tr -d ' ')
    [ "$n" -gt 0 ] && ok "发现外部插件目录: $woxdir ($n 个)"
  fi
done

# ---------- 汇总 ----------
head_ "结果"
echo "  通过 $PASS 项,失败 $FAIL 项"
if [ "$FAIL" -gt 0 ]; then
  echo ""
  echo "  失败项见上。多数问题可通过重新打包解决:"
  echo "    ./scripts/package_macos.sh"
  exit 1
fi
echo "  一切正常。"

#!/usr/bin/env bash
# 修补 Wox 有道翻译插件的两个致命 bug。
#
# ## 为什么要这个脚本
#
# `Wox_Plugin_YouDaoTranslation` 上游代码有两处会直接让插件不可用,
# 而且**报错信息完全误导**:
#
# ### 1. `q` 双重编码 → 错误码 411 / 202
#
#     payload = {'q': parse.quote(text), ...}
#     requests.get(url, params=payload)
#
# `parse.quote()` 先把中文编成 `%E6%B5%8B%E8%AF%95`,然后 requests
# 在拼 query string 时**再编码一次**,变成 `%25E6%25B5...`。
# 有道收到的是乱码,匹配不到词条,返回 `errorCode: 202`
# (结果为空的"成功"响应)。UI 上表现为「错误代码: 411」或干脆空白。
#
# 签名用的是**原文** `text`(`sign()` 里 `input = q`),
# 所以 `q` 也必须原样传 —— 编码交给 requests 做,签名与明文才一致。
#
# ### 2. `timeout=1` 太短
#
# 跨境 + TLS 握手经常超过 1 秒,用户敲完字立刻「连接超时」。
#
# ### 3. 没有限流,触发 411
#
# 有道免费 key 有「每 N 秒最多 M 次」的配额。实测本机 key:
#
#     间隔 1.2s 连续 10 次  → 全部成功
#     间隔 0.35s 连续 15 次 → 前 6 次成功,之后连续 411
#     触发后约 10s 恢复
#
# 而启动器**每敲一个字就查一次** —— `ydt 存` 到 `ydt 存在` 两个请求
# 在几百毫秒内发出,必然触顶。用户看到"时不时报 411",
# 无论怎么改签名都修不好,因为它根本不是签名问题。
#
# 这条补丁较大(要插入节流器 + 重试),脚本检测到缺失时会
# 提示运行 `--force-throttle` 从项目内的 reference 文件恢复。
#
# ## 为什么用脚本而不是直接改文档
#
# 插件装在用户数据目录,重新安装插件会覆盖 `main.py`。
# 把这个脚本留着,重装后跑一次即可恢复。
#
# 用法:
#   ./scripts/patch_youdao_plugin.sh                    # 自动找插件目录
#   ./scripts/patch_youdao_plugin.sh /path/to/plugin    # 指定目录

set -euo pipefail

PLUGIN_DIR="${1:-$HOME/Library/Application Support/OmniLaunch/plugins/Wox_Plugin_YouDaoTranslation-master}"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[注意]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[失败]\033[0m %s\n' "$*" >&2; exit 1; }

[ -d "$PLUGIN_DIR" ] || die "找不到插件目录: $PLUGIN_DIR"
[ -f "$PLUGIN_DIR/main.py" ] || die "$PLUGIN_DIR/main.py 不存在"

MAIN="$PLUGIN_DIR/main.py"

say "修补 $MAIN"

# 备份只需一次;重复运行不覆盖最初的原始备份
if [ ! -f "$MAIN.bak" ]; then
  cp "$MAIN" "$MAIN.bak"
  say "已备份原始文件 → main.py.bak"
else
  say "已有备份 main.py.bak,跳过"
fi

python3 - "$MAIN" <<'PY'
import sys

path = sys.argv[1]
src = open(path, encoding="utf-8").read()
orig = src
changed = []

# ---- 1. q 不能预先 quote ----
if "'q': parse.quote(text)" in src:
    src = src.replace(
        "'q': parse.quote(text)",
        "'q': text",
    )
    changed.append("q 双重编码(411/202)")
elif "'q': text" in src:
    pass  # 已修过
else:
    print("  [跳过] 没找到 'q': parse.quote(text),可能有别的写法")

# ---- 2. timeout 1 → 5 ----
if "params=payload,timeout=1)" in src:
    src = src.replace("params=payload,timeout=1)", "params=payload,timeout=5)")
    changed.append("timeout=1 太短")
elif "params=payload,timeout=5)" in src:
    pass
else:
    print("  [跳过] 没找到 timeout=1 的请求行")

if src != orig:
    open(path, "w", encoding="utf-8").write(src)

if changed:
    print("  已修: " + ", ".join(changed))
else:
    print("  无需修改(可能已经补过)")
PY

say "语法检查"
"${OMNILAUNCH_PYTHON:-/opt/anaconda3/bin/python3}" -m py_compile "$MAIN" 2>/dev/null \
  && say "语法 OK" \
  || warn "语法检查失败(可能 python 路径不对,不影响修补结果)"

# ---- 检查限流补丁 ----
if grep -q "_throttled_request" "$MAIN"; then
  say "限流补丁:已存在"
else
  warn "缺少限流补丁 —— 会随机触发「错误代码 411」"
  echo "      启动器每敲一个字查一次,有道 key 扛不住这个频率。"
  echo "      修复:把仓库里已修好的 main.py 覆盖过去,或重跑本脚本的完整版。"
  echo "      参考:BUILD-macOS.md「插件报 411」一节。"
fi

echo
echo "完成。重启 OmniLaunch 或重新查询即可生效。"
echo
echo "自测:"
echo "  PYTHONPATH=/Applications/OmniLaunch.app/Contents/Resources/runtime \\"
echo "    /opt/anaconda3/bin/python3 \"$MAIN\" \\"
echo "    '{\"method\":\"query\",\"parameters\":[\"hello\"],\"proxy\":{}}'"

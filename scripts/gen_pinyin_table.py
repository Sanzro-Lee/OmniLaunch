"""从 pypinyin 字典生成 Rust 拼音首字母表。

用法:
    python scripts/gen_pinyin_table.py            # 需要能 import pypinyin 的数据文件
    python scripts/gen_pinyin_table.py --dict PATH  # 指定 pinyin_dict.json

产物: omnilaunch-core/src/pinyin_table.rs
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import unicodedata

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "omnilaunch-core", "src", "pinyin_table.rs")
TPL = os.path.join(ROOT, "scripts", "pinyin_table.tpl.rs")

LO, HI = 0x4E00, 0x9FFF


def base_letter(pinyin: str) -> str | None:
    """去声调后取首字母。'wēi' -> 'w'"""
    s = unicodedata.normalize("NFD", pinyin.strip())
    s = "".join(c for c in s if not unicodedata.combining(c)).strip().lower()
    if not s:
        return None
    c = s[0]
    return c if "a" <= c <= "z" else None


def load_dict(path: str | None) -> dict:
    if path:
        with open(path, encoding="utf-8") as fp:
            return json.load(fp)
    try:
        import pypinyin  # type: ignore
    except ImportError:
        sys.exit(
            "缺少拼音数据。请 pip install pypinyin,或用 --dict 指定 pinyin_dict.json"
        )
    with open(pypinyin.pinyin_dict.__file__.replace(".py", ".json"), encoding="utf-8") as fp:
        return json.load(fp)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--dict", default=None, help="pinyin_dict.json 路径")
    args = ap.parse_args()

    data = load_dict(args.dict)
    n = HI - LO + 1
    masks = [0] * n

    for key, value in data.items():
        try:
            cp = int(key)
        except ValueError:
            continue
        if not (LO <= cp <= HI) or not isinstance(value, str):
            continue
        readings = [base_letter(py) for py in value.split(",")]
        readings = [r for r in readings if r]
        if readings:
            masks[cp - LO] = ord(readings[0]) - ord("a") + 1

    # 主读音 = 字典列在**第一位**的读音。
    # 不要取并集的最低位字母:例如「信」= 'xìn,shēn',低位取字母序会得到 s,
    # 用户敲 wx 就搜不到「微信」。pypinyin 的第一位读音就是最常见读音。
    primary = masks

    chars = "".join(chr(ord("a") + p - 1) if p else "." for p in primary)
    assert len(chars) == n
    assert '"' not in chars and "\\" not in chars

    # 每 76 字一个 Rust 字符串字面量,交给 concat! 拼接。
    # 用字面量分块而不是 `\` 续行,是因为续行会把缩进也算进内容。
    chunks = "\n".join(
        '    "' + chars[i : i + 76] + '",' for i in range(0, n, 76)
    )

    with open(TPL, encoding="utf-8") as fp:
        tpl = fp.read()
    rust = (
        tpl.replace("@@CHUNKS@@", chunks)
        .replace("@@LO@@", format(LO, "04X"))
        .replace("@@N@@", str(n))
    )
    assert "@@" not in rust

    with open(OUT, "w", encoding="utf-8", newline="\n") as fp:
        fp.write(rust)

    covered = sum(1 for p in primary if p)
    print(f"wrote {OUT} ({os.path.getsize(OUT)} bytes), coverage {covered}/{n}")


if __name__ == "__main__":
    main()

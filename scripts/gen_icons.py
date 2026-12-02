"""生成 OmniLaunch 的图标集。

不依赖 PIL/ImageMagick —— `cargo tauri icon` 需要一张 1024 源图,
这里直接用标准库写 PNG(手写最小 PNG 编码器)以及 ICO/ICNS 容器。

设计:圆角矩形底 + 中心一个「放大镜 + 光标」的组合,
暗示「搜索 + 即刻执行」。配色跟 UI 的 accent 一致。
"""

from __future__ import annotations

import os
import struct
import zlib

OUT_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "omnilaunch", "icons")

# 品牌色
ACCENT = (94, 160, 255)
BG_TOP = (38, 38, 44)
BG_BOTTOM = (22, 22, 26)


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def rounded_rect_alpha(x, y, size, radius):
    """返回该像素在圆角矩形内的覆盖程度 0..1(带 1px 抗锯齿)。"""
    inset = size * 0.045
    lo, hi = inset, size - inset
    if x < lo - 1 or x > hi + 1 or y < lo - 1 or y > hi + 1:
        return 0.0
    r = radius
    # 到最近的圆角中心
    cx = min(max(x, lo + r), hi - r)
    cy = min(max(y, lo + r), hi - r)
    d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
    if cx != x and cy != y:
        return max(0.0, min(1.0, r - d + 0.5))
    # 在直边上
    return 1.0


def circle_alpha(x, y, cx, cy, r, width=None):
    d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
    if width is None:
        return max(0.0, min(1.0, r - d + 0.5))
    inner = r - width
    if d > r + 1 or d < inner - 1:
        return 0.0
    return max(0.0, min(1.0, min(r - d, d - inner) + 0.5))


def render(size):
    """渲染一张 size×size 的 RGBA 像素列表。"""
    px = bytearray(size * size * 4)
    radius = size * 0.225

    # 放大镜参数
    lens_cx = size * 0.435
    lens_cy = size * 0.425
    lens_r = size * 0.215
    ring_w = size * 0.072
    # 手柄:从镜头右下沿一条斜线延伸
    hx0 = lens_cx + lens_r * 0.70
    hy0 = lens_cy + lens_r * 0.70
    hx1 = size * 0.735
    hy1 = size * 0.735
    handle_w = size * 0.075

    for y in range(size):
        for x in range(size):
            a_bg = rounded_rect_alpha(x, y, size, radius)
            if a_bg <= 0:
                continue

            # 背景垂直渐变
            t = y / max(1, size - 1)
            bg = lerp(BG_TOP, BG_BOTTOM, t)

            # 镜头高光环(空心圆)
            a_ring = circle_alpha(x, y, lens_cx, lens_cy, lens_r, ring_w)
            # 镜头中心一点实心(暗示光斑)
            a_dot = circle_alpha(x, y, lens_cx, lens_cy, lens_r * 0.30)

            # 手柄(线段到点的距离)
            dx, dy = hx1 - hx0, hy1 - hy0
            L2 = dx * dx + dy * dy
            tt = 0.0
            if L2 > 0:
                tt = max(0.0, min(1.0, ((x - hx0) * dx + (y - hy0) * dy) / L2))
            px0, py0 = hx0 + tt * dx, hy0 + tt * dy
            dist = ((x - px0) ** 2 + (y - py0) ** 2) ** 0.5
            a_handle = max(0.0, min(1.0, handle_w / 2 - dist + 0.5))

            fg_a = max(a_ring, a_handle, a_dot * 0.55)

            if fg_a > 0:
                col = lerp(bg, ACCENT, fg_a)
            else:
                col = bg

            i = (y * size + x) * 4
            px[i] = col[0]
            px[i + 1] = col[1]
            px[i + 2] = col[2]
            px[i + 3] = round(255 * a_bg)
    return bytes(px)


def write_png(path, size):
    raw = render(size)
    # 每行前加 filter byte 0
    stride = size * 4
    filtered = b"".join(b"\x00" + raw[y * stride : (y + 1) * stride] for y in range(size))

    def chunk(tag, data):
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(filtered, 9))
        + chunk(b"IEND", b"")
    )
    with open(path, "wb") as f:
        f.write(png)
    return len(png)


def write_ico(path, sizes):
    """多尺寸 ICO(BMP 格式条目,兼容性最好)。"""
    images = []
    for s in sizes:
        raw = render(s)
        # ICO 用 BGRA + 自底向上
        rows = []
        for y in range(s - 1, -1, -1):
            row = bytearray()
            for x in range(s):
                i = (y * s + x) * 4
                row += bytes((raw[i + 2], raw[i + 1], raw[i], raw[i + 3]))
            rows.append(bytes(row))
        pixels = b"".join(rows)
        # AND mask:每行按 32bit 对齐,alpha=0 处为 1
        and_stride = ((s + 31) // 32) * 4
        mask = bytearray()
        for y in range(s - 1, -1, -1):
            bits = bytearray(and_stride)
            for x in range(s):
                if raw[(y * s + x) * 4 + 3] == 0:
                    bits[x // 8] |= 0x80 >> (x % 8)
            mask += bits
        header = struct.pack(
            "<IiiHHIIiiII", 40, s, s * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0
        )
        images.append((s, header + pixels + bytes(mask)))

    count = len(images)
    offset = 6 + 16 * count
    dir_entries = b""
    data = b""
    for s, blob in images:
        dir_entries += struct.pack(
            "<BBBBHHII",
            s if s < 256 else 0,
            s if s < 256 else 0,
            0,
            0,
            1,
            32,
            len(blob),
            offset + len(data),
        )
        data += blob

    with open(path, "wb") as f:
        f.write(struct.pack("<HHH", 0, 1, count) + dir_entries + data)
    return len(dir_entries) + len(data)


def write_icns(path):
    """ICNS 容器。用 PNG 数据类型(ic07..ic10, ic14)。"""
    # type -> size
    mapping = {
        b"ic07": 128,
        b"ic08": 256,
        b"ic09": 512,
        b"ic10": 1024,
        b"ic11": 32,
        b"ic12": 64,
        b"ic13": 256,
        b"ic14": 512,
    }
    body = b""
    for tag, size in mapping.items():
        raw = render(size)
        stride = size * 4
        filtered = b"".join(
            b"\x00" + raw[y * stride : (y + 1) * stride] for y in range(size)
        )

        def chunk(t, d):
            return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

        png = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(filtered, 9))
            + chunk(b"IEND", b"")
        )
        body += tag + struct.pack(">I", len(png) + 8) + png

    with open(path, "wb") as f:
        f.write(b"icns" + struct.pack(">I", len(body) + 8) + body)
    return len(body)


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    created = []

    for size, name in [
        (32, "32x32.png"),
        (128, "128x128.png"),
        (256, "128x128@2x.png"),
        (512, "icon.png"),
        (1024, "icon-1024.png"),
    ]:
        p = os.path.join(OUT_DIR, name)
        n = write_png(p, size)
        created.append((name, n))

    p = os.path.join(OUT_DIR, "icon.ico")
    created.append(("icon.ico", write_ico(p, [16, 24, 32, 48, 64, 128, 256])))

    p = os.path.join(OUT_DIR, "icon.icns")
    created.append(("icon.icns", write_icns(p)))

    for name, n in created:
        print(f"  {name:20s} {n:>9,d} bytes")
    print(f"-> {OUT_DIR}")


if __name__ == "__main__":
    main()

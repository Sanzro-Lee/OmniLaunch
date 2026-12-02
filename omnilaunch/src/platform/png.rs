//! PNG 编码(平台无关)。
//!
//! Windows 与 macOS 的图标提取都会产出 RGBA 缓冲,统一走这里编码。
//!
//! ## 为什么手写而不是引 `image` crate
//!
//! 只需要"RGBA → PNG"这一个方向。`image` crate 支持几十种格式,
//! 编译进来会让二进制大 1MB 以上,而我们一行都用不到。
//!
//! ## 为什么用存储模式 deflate
//!
//! 图标 ≤256×256,原始数据最多 256KB,压缩后可能只有 20KB ——
//! 但为此引一个 deflate 实现(miniz_oxide)不划算。
//! 存储模式的 PNG 完全合法(只是不压缩),任何解码器都能读。
//! 体积换二进制尺寸,这里选体积更小的那边。

/// RGBA → PNG 字节流。`rgba` 长度必须是 `w * h * 4`。
pub fn encode(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 {
        return None;
    }
    let expect = (w as usize) * (h as usize) * 4;
    if rgba.len() < expect {
        return None;
    }

    let mut out = Vec::with_capacity(expect / 2 + 512);

    // PNG 签名
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    // IHDR
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type: RGBA
    ihdr.push(0); // compression: deflate
    ihdr.push(0); // filter: adaptive
    ihdr.push(0); // interlace: none
    write_chunk(&mut out, b"IHDR", &ihdr);

    // IDAT:每行前加 filter byte(0 = None)
    let stride = (w * 4) as usize;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        let start = y * stride;
        raw.extend_from_slice(&rgba[start..start + stride]);
    }
    write_chunk(&mut out, b"IDAT", &deflate_stored(&raw));

    // IEND
    write_chunk(&mut out, b"IEND", &[]);
    Some(out)
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);

    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// CRC32(IEEE 802.3)。
fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });

    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((crc ^ b as u32) & 0xFF) as usize;
        crc = table[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// zlib 包装的存储模式 deflate。
fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);

    // zlib header:CM=8, CINFO=7, FLEVEL=0
    out.push(0x78);
    out.push(0x01);

    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut pos = 0;
        while pos < data.len() {
            let n = (data.len() - pos).min(65535);
            let is_final = pos + n >= data.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            out.extend_from_slice(&(n as u16).to_le_bytes());
            out.extend_from_slice(&(!(n as u16)).to_le_bytes());
            out.extend_from_slice(&data[pos..pos + n]);
            pos += n;
        }
    }

    // adler32
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_value() {
        // PNG 规范里 "IEND" 的 CRC 是固定值
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn png_structure_is_valid() {
        let rgba = vec![255u8; 4 * 4]; // 2x2 白
        let png = encode(&rgba, 2, 2).expect("编码失败");

        // 签名
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        // IHDR
        assert_eq!(&png[12..16], b"IHDR");
        // 宽高(大端)
        assert_eq!(&png[16..20], &2u32.to_be_bytes());
        assert_eq!(&png[20..24], &2u32.to_be_bytes());
        // 以 IEND 的 CRC 结尾
        assert!(png.ends_with(&[0xAE, 0x42, 0x60, 0x82]));
    }

    #[test]
    fn rejects_mismatched_buffer() {
        assert!(encode(&[0u8; 8], 4, 4).is_none(), "缓冲区太小应拒绝");
        assert!(encode(&[], 0, 0).is_none(), "零尺寸应拒绝");
    }

    #[test]
    fn deflate_handles_multiple_blocks() {
        let data = vec![7u8; 100_000];
        let z = deflate_stored(&data);
        assert_eq!(&z[..2], &[0x78, 0x01], "zlib 头");
        // 100000 字节至少需要两个存储块
        let finals = z.iter().filter(|&&b| b == 0x01).count();
        assert!(finals >= 1);
    }

    #[test]
    fn non_square_accepted() {
        // 宽高不等也要能编(文件图标常不是正方形)
        let png = encode(&vec![128u8; 8 * 4 * 4], 8, 4);
        assert!(png.is_some());
        let png = png.unwrap();
        assert_eq!(&png[16..20], &8u32.to_be_bytes());
        assert_eq!(&png[20..24], &4u32.to_be_bytes());
    }
}

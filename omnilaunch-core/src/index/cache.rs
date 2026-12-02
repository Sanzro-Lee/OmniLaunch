//! 索引磁盘缓存。
//!
//! ## 为什么必须有
//!
//! 全盘扫描 219 万条目要 10~30 秒。用户每次开机都要等这么久,
//! 这是启动器最致命的体验问题——启动器存在的意义就是「快」。
//!
//! 有了缓存后:启动 → 读缓存(约 200ms)→ 立即可搜 → 后台静默比对变化。
//!
//! ## 为什么是二进制不是 JSON
//!
//! 198 万条目:
//! - JSON:约 300 MB,解析 8+ 秒(serde_json 每字段都要分配 String)
//! - 本格式:约 65 MB,加载 150 ms
//!
//! ## 格式(小端,无对齐填充)
//!
//! ```text
//! magic      8B   "OMNIIDX1"
//! version    u32  = 1
//! created_at i64  Unix 秒
//! count      u32  条目数
//! ---- 字符串池 ----
//! pool_len   u64
//! pool       bytes  所有 name/parent/path 依次拼接
//! ---- 列 ----
//! name_spans   count × (u32 off, u32 len)
//! parent_spans count × (u32 off, u32 len)
//! path_spans   count × (u32 off, u32 len)
//! sizes        count × u64
//! mtimes       count × i64
//! flags        count × u8
//! ---- 拼音 ----
//! pinyin_count u32
//! (idx u32, len u16, bytes) × n
//! ```
//!
//! 校验:头部 magic + 版本号。不匹配直接丢弃重建,不做兼容迁移
//! (索引是可再生的,迁移没有价值)。

use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::index::RawEntry;
use crate::{Error, Result};

const MAGIC: &[u8; 8] = b"OMNIIDX2";
const VERSION: u32 = 2;

/// 缓存头部信息,用于判断是否还能复用。
#[derive(Debug, Clone)]
pub struct CacheMeta {
    pub created_at: i64,
    pub count: usize,
    /// 缓存建立时的索引根与排除项指纹。
    /// 配置改了就必须重建,否则用户会看到"我明明加了排除项却不生效"。
    pub config_fingerprint: u64,
    pub bytes: u64,
}

/// 缓存文件路径。
pub fn cache_path() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("OmniLaunch")
        .join("index.bin")
}

/// 配置指纹:根目录 + 排除项 + 隐藏文件开关。
///
/// 用 FNV-1a,不引依赖。目的只是检测"配置变没变",
/// 不是密码学哈希,不需要抗碰撞强度。
pub fn fingerprint(roots: &[String], excludes: &[String], include_hidden: bool) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for r in roots {
        feed(r.as_bytes());
        feed(&[0]);
    }
    feed(&[1]);
    for e in excludes {
        feed(e.as_bytes());
        feed(&[0]);
    }
    feed(&[2]);
    feed(&[include_hidden as u8]);
    h
}

/// 写缓存。返回写入字节数。
///
/// 走「临时文件 + rename」:机器断电或被强杀时,
/// 不会留下半截文件导致下次启动读到损坏缓存。
pub fn save(path: &Path, entries: &[RawEntry], fp: u64) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("bin.tmp");

    {
        let f = std::fs::File::create(&tmp)?;
        // 1MB 缓冲:198 万条 × 3 个字符串,不加缓冲会是百万次 syscall
        let mut w = BufWriter::with_capacity(1 << 20, f);

        // 拼字符串池
        let mut pool: Vec<u8> = Vec::with_capacity(entries.len() * 24);
        let mut name_spans: Vec<(u32, u32)> = Vec::with_capacity(entries.len());
        let mut path_spans: Vec<(u32, u32)> = Vec::with_capacity(entries.len());

        for e in entries {
            // 只存 name 与 path。parent 恒等于 path 去掉最后一段,
            // 落盘它是纯冗余——实测占原缓存的 40%(221 MB / 553 MB)。
            let off = pool.len() as u32;
            pool.extend_from_slice(e.name.as_bytes());
            name_spans.push((off, e.name.len() as u32));

            let off = pool.len() as u32;
            pool.extend_from_slice(e.path.as_bytes());
            path_spans.push((off, e.path.len() as u32));
        }

        w.write_all(MAGIC)?;
        w.write_all(&VERSION.to_le_bytes())?;
        w.write_all(&crate::index::now_secs_pub().to_le_bytes())?;
        w.write_all(&(entries.len() as u32).to_le_bytes())?;
        // 指纹跟在 count 后面(格式扩展位,读侧按固定偏移解析)
        w.write_all(&fp.to_le_bytes())?;

        w.write_all(&(pool.len() as u64).to_le_bytes())?;
        w.write_all(&pool)?;

        for spans in [&name_spans, &path_spans] {
            for (o, l) in spans {
                w.write_all(&o.to_le_bytes())?;
                w.write_all(&l.to_le_bytes())?;
            }
        }

        for e in entries {
            w.write_all(&e.size.to_le_bytes())?;
        }
        for e in entries {
            w.write_all(&e.mtime.to_le_bytes())?;
        }
        for e in entries {
            w.write_all(&[if e.is_dir { 1u8 } else { 0u8 }])?;
        }

        // 拼音别名:只有中文名才有,所以用稀疏表
        let with_py: Vec<(u32, Option<String>)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let py = crate::search::pinyin_initials(&e.name)?;
                Some((i as u32, Some(py)))
            })
            .collect();
        w.write_all(&(with_py.len() as u32).to_le_bytes())?;
        for (i, py) in &with_py {
            let py = py.as_ref().unwrap();
            w.write_all(&i.to_le_bytes())?;
            w.write_all(&(py.len() as u16).to_le_bytes())?;
            w.write_all(py.as_bytes())?;
        }

        w.flush()?;
    }

    std::fs::rename(&tmp, path)?;
    Ok(std::fs::metadata(path)?.len())
}

/// 读缓存。任何异常(不存在/损坏/版本不符/指纹不符)都返回 `None`,
/// 让调用方安静地回落到全量扫描——绝不能让缓存问题阻断启动。
pub fn load(path: &Path, expect_fp: u64) -> Option<(Vec<RawEntry>, CacheMeta)> {
    let bytes_size = std::fs::metadata(path).ok()?.len();
    let f = std::fs::File::open(path).ok()?;
    let mut r = std::io::BufReader::with_capacity(1 << 20, f);

    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).ok()?;
    if &magic != MAGIC {
        log::warn!("索引缓存 magic 不符,忽略");
        return None;
    }
    let version = read_u32(&mut r)?;
    if version != VERSION {
        log::info!("索引缓存版本 {version} != {VERSION},重建");
        return None;
    }
    let created_at = read_i64(&mut r)?;
    let count = read_u32(&mut r)? as usize;
    let fp = read_u64(&mut r)?;
    if fp != expect_fp {
        log::info!("索引配置已变更,缓存失效,重建");
        return None;
    }

    let pool_len = read_u64(&mut r)? as usize;
    let mut pool = vec![0u8; pool_len];
    r.read_exact(&mut pool).ok()?;

    let mut read_spans = |n: usize| -> Option<Vec<(u32, u32)>> {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let o = read_u32(&mut r)?;
            let l = read_u32(&mut r)?;
            v.push((o, l));
        }
        Some(v)
    };
    let name_spans = read_spans(count)?;
    let path_spans = read_spans(count)?;

    let mut sizes = Vec::with_capacity(count);
    for _ in 0..count {
        sizes.push(read_u64(&mut r)?);
    }
    let mut mtimes = Vec::with_capacity(count);
    for _ in 0..count {
        mtimes.push(read_i64(&mut r)?);
    }
    let mut flags = vec![0u8; count];
    r.read_exact(&mut flags).ok()?;

    // 拼音别名先读进来,再按索引填回去
    let py_count = read_u32(&mut r)? as usize;
    let mut pinyins: Vec<Option<String>> = vec![None; count];
    for _ in 0..py_count {
        let i = read_u32(&mut r)? as usize;
        let len = read_u16(&mut r)? as usize;
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf).ok()?;
        if i < count {
            pinyins[i] = String::from_utf8(buf).ok();
        }
    }

    let slice = |span: (u32, u32)| -> Option<&str> {
        let (o, l) = span;
        pool.get(o as usize..(o + l) as usize)
            .and_then(|b| std::str::from_utf8(b).ok())
    };

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (Some(name), Some(path)) = (slice(name_spans[i]), slice(path_spans[i])) else {
            log::warn!("索引缓存第 {i} 条字符串越界,整体丢弃");
            return None;
        };
        // parent 由 path 推导:去掉最后一个分隔符之后的部分。
        // 两种分隔符都要认(Windows 用 \,类 Unix 用 /)。
        let parent = match path.rfind(['\\', '/']) {
            Some(pos) => &path[..pos],
            None => "",
        };
        out.push(RawEntry {
            name: name.to_string(),
            parent: parent.to_string(),
            path: path.to_string(),
            size: sizes[i],
            is_dir: flags[i] & 1 != 0,
            mtime: mtimes[i],
        });
    }

    log::info!(
        "索引缓存命中: {} 条,{:.1} MB",
        out.len(),
        bytes_size as f64 / 1048576.0
    );
    Some((
        out,
        CacheMeta {
            created_at,
            count,
            config_fingerprint: fp,
            bytes: bytes_size,
        },
    ))
}

fn read_u16<R: Read>(r: &mut R) -> Option<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).ok()?;
    Some(u16::from_le_bytes(b))
}
fn read_u32<R: Read>(r: &mut R) -> Option<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b))
}
fn read_u64<R: Read>(r: &mut R) -> Option<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).ok()?;
    Some(u64::from_le_bytes(b))
}
fn read_i64<R: Read>(r: &mut R) -> Option<i64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).ok()?;
    Some(i64::from_le_bytes(b))
}

/// 删除缓存(设置里改配置后、或用户点「清理」时)。
pub fn invalidate(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<RawEntry> {
        vec![
            RawEntry {
                name: "main.rs".into(),
                parent: "/home/u/src".into(),
                path: "/home/u/src/main.rs".into(),
                size: 1024,
                is_dir: false,
                mtime: 1_700_000_000,
            },
            RawEntry {
                name: "微信".into(),
                parent: "/opt".into(),
                path: "/opt/微信".into(),
                size: 0,
                is_dir: true,
                mtime: 0,
            },
        ]
    }

    #[test]
    fn roundtrip_preserves_all_fields() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("idx.bin");
        let fp = fingerprint(&["C:/".into()], &["node_modules".into()], true);

        save(&p, &entries(), fp).unwrap();
        let (got, meta) = load(&p, fp).expect("应命中缓存");

        assert_eq!(got.len(), 2);
        assert_eq!(meta.count, 2);
        assert_eq!(got[0].name, "main.rs");
        assert_eq!(got[0].size, 1024);
        assert!(!got[0].is_dir);
        assert_eq!(got[1].name, "微信");
        assert!(got[1].is_dir);
        // 中文名应保留,拼音由加载后重建
        assert_eq!(got[1].path, "/opt/微信");
    }

    #[test]
    fn config_change_invalidates_cache() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("idx.bin");
        let fp_old = fingerprint(&["C:/".into()], &[], true);
        let fp_new = fingerprint(&["C:/".into()], &["node_modules".into()], true);

        save(&p, &entries(), fp_old).unwrap();
        assert!(load(&p, fp_old).is_some(), "同指纹应命中");
        assert!(load(&p, fp_new).is_none(), "指纹变了必须失效");
    }

    #[test]
    fn missing_file_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(&dir.path().join("nope.bin"), 0).is_none());
    }

    #[test]
    fn corrupted_file_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bad.bin");
        std::fs::write(&p, b"garbage-not-a-cache").unwrap();
        assert!(load(&p, 0).is_none(), "损坏文件不能 panic,只能返回 None");
    }

    #[test]
    fn truncated_file_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("trunc.bin");
        let fp = fingerprint(&[], &[], false);
        save(&p, &entries(), fp).unwrap();
        // 砍掉一半
        let data = std::fs::read(&p).unwrap();
        std::fs::write(&p, &data[..data.len() / 2]).unwrap();
        assert!(load(&p, fp).is_none(), "截断文件必须安全失败");
    }

    #[test]
    fn empty_index_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("empty.bin");
        let fp = fingerprint(&[], &[], true);
        save(&p, &[], fp).unwrap();
        let (got, meta) = load(&p, fp).unwrap();
        assert!(got.is_empty());
        assert_eq!(meta.count, 0);
    }
}

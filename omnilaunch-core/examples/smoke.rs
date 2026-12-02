//! 端到端验收:真实文件系统扫描 + 搜索。
//!
//! 用法:`cargo run --release --example smoke /path/to/scan`
//! 不给路径时扫描当前工作目录,保证在 CI 里也能跑。

use std::time::Instant;

use omnilaunch_core::index::{FileIndex, IndexConfig, RawEntry};
use omnilaunch_core::search::{SearchConfig, SearchEngine};

fn walk(root: &std::path::Path, out: &mut Vec<RawEntry>, depth: usize) {
    if depth > 12 || out.len() > 300_000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(md) = e.metadata() else { continue };
        let is_dir = md.is_dir();
        // 跳过常见的巨型噪声目录,让 smoke 跑得快
        if is_dir && matches!(name.as_str(), "node_modules" | ".git" | "target" | ".cargo") {
            continue;
        }
        out.push(RawEntry {
            name,
            parent: root.display().to_string(),
            path: p.display().to_string(),
            size: if is_dir { 0 } else { md.len() },
            is_dir,
            mtime: 0,
        });
        if is_dir {
            walk(&p, out, depth + 1);
        }
    }
}

fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());
    let root = std::path::PathBuf::from(root);

    println!("扫描: {}", root.display());
    let mut raw = Vec::new();
    let t = Instant::now();
    walk(&root, &mut raw, 0);
    println!("  发现 {} 条目,耗时 {}ms", raw.len(), t.elapsed().as_millis());

    let idx = FileIndex::new(IndexConfig {
        roots: vec![root.clone()],
        exclude_dirs: vec![],
        max_path_len: 4096,
        follow_links: false,
        include_hidden: true,
        max_depth: 0,
    });
    let t = Instant::now();
    let n = idx.rebuild(raw);
    println!("  建索引 {n} 条,耗时 {}ms", t.elapsed().as_millis());

    let st = idx.stats();
    println!(
        "  统计: 文件 {} / 目录 {} / 内存 {:.1} MB",
        st.files,
        st.dirs,
        st.memory_bytes as f64 / 1048576.0
    );

    let engine = SearchEngine::new(SearchConfig::default());
    println!("\n搜索:");
    for q in ["main", "src", "config", "README", "Cargo", "rs", "lib"] {
        let t = Instant::now();
        let r = engine.search_index(&idx, q);
        let us = t.elapsed().as_micros();
        println!(
            "  {q:10} → {:3} 条 {:6}µs | 首条: {}",
            r.len(),
            us,
            r.first().map(|x| x.path.as_str()).unwrap_or("-")
        );
        for x in r.iter().take(3) {
            println!("      · [{}] {}  {}", x.score, x.title, x.subtitle);
        }
        if let Some(first) = r.first() {
            // 验证高亮片段落在标题范围内
            for s in &first.spans {
                assert!(
                    s.start + s.len <= first.title.chars().count(),
                    "高亮越界: {s:?} vs title len {}",
                    first.title.chars().count()
                );
            }
        }
    }
    println!("\nOK");
}

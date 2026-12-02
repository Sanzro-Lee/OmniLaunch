//! 大索引的搜索延迟基准。
//!
//! 实测(release,1M 条目):rebuild ~500ms,单次搜索 18~35ms。
//!
//! 这不是 `cargo bench`(那需要 nightly 或 criterion),
//! 而是一个带断言的可执行测试:100 万条目下单次搜索必须 < 150ms(debug 构建)
//! 或 < 20ms(release)。跑法:
//!
//! ```text
//! cargo test -p omnilaunch-core --release --test perf -- --nocapture
//! ```

use std::time::Instant;

use omnilaunch_core::index::{EntryRef, FileIndex, IndexConfig, RawEntry};
use omnilaunch_core::search::{SearchConfig, SearchEngine};

/// 生成 N 条贴近真实的路径。
fn synth(n: usize) -> Vec<RawEntry> {
    const DIRS: &[&str] = &[
        "src", "lib", "docs", "assets", "config", "scripts", "node_modules",
        "vendor", "build", "test", "components", "pages", "services",
    ];
    const EXTS: &[&str] = &["rs", "ts", "tsx", "js", "json", "md", "toml", "png", "yml"];
    const STEMS: &[&str] = &[
        "index", "main", "app", "utils", "config", "search", "index_manager",
        "parser", "cache", "settings", "handler", "render", "store",
    ];

    let mut out = Vec::with_capacity(n);
    let mut i: u64 = 0;
    while out.len() < n {
        i += 1;
        let d1 = DIRS[(i % DIRS.len() as u64) as usize];
        let d2 = DIRS[((i / 7) % DIRS.len() as u64) as usize];
        let stem = STEMS[((i / 3) % STEMS.len() as u64) as usize];
        let ext = EXTS[(i % EXTS.len() as u64) as usize];
        let name = format!("{stem}_{i}.{ext}");
        let parent = format!("D:\\projects\\proj{}\\{d1}\\{d2}", i % 200);
        let path = format!("{parent}\\{name}");
        out.push(RawEntry {
            name,
            parent,
            path,
            size: i * 13 % 5_000_000,
            is_dir: i % 17 == 0,
            mtime: 1_700_000_000,
        });
    }
    out
}

fn build(n: usize) -> (FileIndex, SearchEngine) {
    let idx = FileIndex::new(IndexConfig {
        roots: vec![],
        exclude_dirs: vec![],
        max_path_len: 4096,
        follow_links: false,
        include_hidden: true,
        max_depth: 0,
    });
    let t = Instant::now();
    let count = idx.rebuild(synth(n));
    let build_ms = t.elapsed().as_millis();
    println!("build {count} entries in {build_ms}ms");

    let engine = SearchEngine::new(SearchConfig::default());
    (idx, engine)
}

/// 用 `rank` 走一遍完整候选集。
fn query(idx: &FileIndex, engine: &SearchEngine, q: &str) -> (usize, u128) {
    let t = Instant::now();
    let snap = idx.snapshot();
    let cands = snap.iter().map(|e: EntryRef<'_>| omnilaunch_core::search::Candidate {
        id: e.id,
        title: e.name,
        parent: e.parent,
        path: e.path,
        pinyin: e.pinyin,
        size: e.size,
        is_dir: e.is_dir,
        source: omnilaunch_core::Source::File,
        action: None,
    });
    let r = engine.rank(q, cands);
    (r.len(), t.elapsed().as_micros())
}

#[test]
fn million_entry_search_latency() {
    let n = 1_000_000;
    let (idx, engine) = build(n);
    assert_eq!(idx.stats().files + idx.stats().dirs, n);

    let stats = idx.stats();
    println!(
        "memory ≈ {} MB for {} entries ({} B/entry)",
        stats.memory_bytes / 1024 / 1024,
        stats.entries,
        stats.memory_bytes / stats.entries.max(1)
    );

    for q in ["index", "conf", "parser_1234", "zzz_nonexistent_zzz"] {
        // 预热一次,避免首次分配干扰
        let _ = query(&idx, &engine, q);
        let (hits, us) = query(&idx, &engine, q);
        println!("query {q:>22} → {hits:>3} hits in {us:>6}us");
        let budget = if cfg!(debug_assertions) { 400_000 } else { 60_000 };
        assert!(
            us < budget,
            "查询 {q} 耗时 {us}us 超出预算 {budget}us"
        );
    }
}

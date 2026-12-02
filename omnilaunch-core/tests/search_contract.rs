//! 搜索结果 JSON 契约测试。
//!
//! ## 为什么需要这个
//!
//! `Ranked` 结构体曾经缺 `is_dir` 字段。前端写的是 `{ path, isDir: r.is_dir }`,
//! 而 `r.is_dir` 是 `undefined` —— **JSON.stringify 会把值为 undefined 的键
//! 整个丢掉**,于是后端收到 `{ path }` 并报:
//!
//! ```text
//! invalid args `isDir` for command `open_result`: command open_result missing required key isDir
//! ```
//!
//! 报错信息指向"参数名写错了",但真实原因是**数据侧压根没这个字段**。
//! 这种错位能骗过编译器、能骗过类型检查(JS 侧没有)、能骗过人工 review,
//! 只有真的把序列化结果打出来对比才能发现。
//!
//! 所以这里锁死契约:前端读的每个字段,序列化结果里都必须存在。

use omnilaunch_core::index::{FileIndex, IndexConfig, RawEntry};
use omnilaunch_core::search::{SearchConfig, SearchEngine};

fn make_index() -> FileIndex {
    let idx = FileIndex::new(IndexConfig {
        roots: vec![],
        exclude_dirs: vec![],
        max_path_len: 4096,
        follow_links: false,
        include_hidden: true,
        max_depth: 0,
    });
    idx.rebuild(vec![
        RawEntry {
            name: "Weixin".into(),
            parent: "D:/apps".into(),
            path: "D:/apps/Weixin".into(),
            size: 0,
            is_dir: true,
            mtime: 0,
        },
        RawEntry {
            name: "Weixin.exe".into(),
            parent: "D:/apk".into(),
            path: "D:/apk/Weixin.exe".into(),
            size: 4096,
            is_dir: false,
            mtime: 0,
        },
    ]);
    idx
}

#[test]
fn ranked_serializes_is_dir() {
    let idx = make_index();
    let engine = SearchEngine::new(SearchConfig::default());
    let results = engine.search_index(&idx, "weixin");
    assert!(!results.is_empty(), "测试数据应能搜到结果");

    let json = serde_json::to_string(&results).expect("必须能序列化");

    // 关键断言:is_dir 必须出现在 JSON 里。
    // 缺了它前端就是 undefined,然后被 stringify 丢掉,最后后端报参数缺失。
    assert!(
        json.contains("\"is_dir\""),
        "搜索结果必须序列化出 is_dir 字段,否则前端无法区分文件与目录。\n实际 JSON: {json}"
    );
}

#[test]
fn is_dir_value_is_correct_per_entry() {
    let idx = make_index();
    let engine = SearchEngine::new(SearchConfig::default());
    let results = engine.search_index(&idx, "weixin");

    let dir = results
        .iter()
        .find(|r| r.title == "Weixin")
        .expect("应找到目录条目");
    let file = results
        .iter()
        .find(|r| r.title == "Weixin.exe")
        .expect("应找到文件条目");

    assert!(dir.is_dir, "Weixin 是目录,is_dir 应为 true");
    assert!(!file.is_dir, "Weixin.exe 是文件,is_dir 应为 false");
}

/// 前端 `openSelected` 依赖的字段必须全部存在。
///
/// 这条测试是"白名单对账":前端读了哪些字段,这里全都验一遍。
/// 以后给 `Ranked` 加字段时,如果漏了序列化,这里会先炸。
#[test]
fn all_fields_used_by_frontend_are_serialized() {
    let idx = make_index();
    let engine = SearchEngine::new(SearchConfig::default());
    let results = engine.search_index(&idx, "weixin");
    let v = serde_json::to_value(&results).expect("序列化失败");
    let first = &v[0];

    // 这些字段名来自 ui/src/launcher.js 的实际读取
    for field in [
        "id",
        "title",
        "subtitle",
        "path",
        "is_dir",
        "source",
        "score",
        "spans",
    ] {
        assert!(
            first.get(field).is_some(),
            "前端读取的字段 `{field}` 没有被序列化出来。\n完整对象: {first}"
        );
    }
}

/// 模拟前端的参数构造,确认不会丢键。
///
/// `{ isDir: undefined }` 在 JSON.stringify 后会变成 `{}` —— 这正是
/// "missing required key isDir" 的直接成因。这里把这个机制本身测出来,
/// 既是文档也是回归防线。
#[test]
fn undefined_is_dir_would_be_dropped_by_json() {
    // 用 serde 模拟 JS 的 JSON.stringify 行为:
    // 值为 None 的字段,配了 skip_serializing_if 就会被丢弃。
    #[derive(serde::Serialize)]
    struct LikeJsPayload<'a> {
        path: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(rename = "isDir")]
        is_dir: Option<bool>,
    }

    let dropped = serde_json::to_string(&LikeJsPayload {
        path: "D:/x",
        is_dir: None,
    })
    .unwrap();
    assert_eq!(
        dropped, r#"{"path":"D:/x"}"#,
        "None 值确实会被丢弃 —— 这就是 is_dir 缺失时报 missing required key 的原因"
    );

    let kept = serde_json::to_string(&LikeJsPayload {
        path: "D:/x",
        is_dir: Some(true),
    })
    .unwrap();
    assert_eq!(kept, r#"{"path":"D:/x","isDir":true}"#);
}

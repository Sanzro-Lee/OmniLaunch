//! 插件系统:类 Wox 的查询分发。
//!
//! ## 与 Wox 的关系
//!
//! Wox 的插件是一个 Python 进程,通过 `stdin/stdout` 上跑一个简陋的 JSON 协议。
//! 它的问题:进程常驻、无法隔离、一个插件崩了不影响别的(这点是好的,但启动慢)。
//!
//! 这里的做法:
//!
//! 1. **原生插件**(Rust cdylib,ABI 稳定在 `PluginV1`):零开销,编译期校验。
//! 2. **进程外插件**(任意语言):用 **stdin/stdout 上的长度前缀 JSON**,
//!    不是 Wox 那套半行分隔——长度前缀让二进制安全,不会因为插件 print 了一句日志就瘫掉。
//! 3. **Wox 插件兼容层**(里程碑 4):把 Wox 的 Python 插件包用子进程 + 适配器包起来,
//!    不需要用户重写插件。
//!
//! ## 查询分发
//!
//! 用户输入以 `关键字 + 空格` 开头时(`g ` 谷歌搜索、`calc ` 算数),只走对应插件,
//! 并跳过文件索引——这是启动器保持"即时"的关键。没有关键字时文件优先,插件结果追加在后。

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// 插件元数据,来自 `plugin.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMeta {
    /// 唯一 ID,反 DNS 风格,如 `com.omnilaunch.calc`
    pub id: String,
    /// 显示名
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    /// 触发关键字,可多个。空表示无关键字(参与默认查询)
    #[serde(default)]
    pub triggers: Vec<String>,
    /// 常驻进程的命令行(进程外插件)
    #[serde(default)]
    pub command: Option<String>,
    /// 启动参数
    #[serde(default)]
    pub args: Vec<String>,
    /// 是否默认启用
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// 插件返回的单条结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginResult {
    /// 标题
    pub title: String,
    /// 副标题
    #[serde(default)]
    pub subtitle: String,
    /// 图标:URL 或本地路径或 emoji
    #[serde(default)]
    pub icon: Option<String>,
    /// 回车时执行的动作标识,回传给插件
    pub action: String,
    /// 动作参数
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
    /// 排序权重,插件自己给的提示
    #[serde(default)]
    pub score: i64,
}

/// 插件执行动作的请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: String,
    pub payload: Option<serde_json::Value>,
}

/// 插件执行结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionOutcome {
    /// 是否成功
    pub ok: bool,
    /// 返回给用户的提示(可选)
    #[serde(default)]
    pub message: Option<String>,
    /// 需要复制到剪贴板的内容
    #[serde(default)]
    pub copy_to_clipboard: Option<String>,
    /// 需要打开的 URL
    #[serde(default)]
    pub open_url: Option<String>,
    /// 插件希望 UI 隐藏
    #[serde(default)]
    pub hide_launcher: bool,
}

/// 插件错误。
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("插件进程未运行: {0}")]
    NotRunning(String),
    #[error("插件返回非法数据: {0}")]
    Protocol(String),
    #[error("插件超时({0}ms): {1}")]
    Timeout(u64, String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("序列化错误: {0}")]
    Json(#[from] serde_json::Error),
}

/// 插件契约。所有插件(原生 / 进程外 / Wox 适配)都实现这个。
pub trait Plugin: Send + Sync + fmt::Debug {
    fn meta(&self) -> &PluginMeta;

    /// 响应查询。必须快速返回——UI 每 30ms 就要刷新一次结果。
    /// 做耗时工作(网络请求)的插件应该先返回占位结果,再通过事件推最终结果。
    fn query(&self, query: &str) -> Result<Vec<PluginResult>, PluginError>;

    /// 执行用户选中的动作。
    fn execute(&self, req: ActionRequest) -> Result<ActionOutcome, PluginError>;

    /// 是否需要重新加载(插件文件被修改)
    fn should_reload(&self) -> bool {
        false
    }
}

/// 插件注册表。负责加载、按关键字路由、聚合结果。
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: Vec<Box<dyn Plugin>>,
    /// trigger(小写) -> 插件下标
    trigger_map: HashMap<String, usize>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, plugin: Box<dyn Plugin>) {
        let idx = self.plugins.len();
        for t in &plugin.meta().triggers {
            // 关键字冲突时,先注册的赢。启动时按优先级排序注册即可控制。
            self.trigger_map.entry(t.to_lowercase()).or_insert(idx);
        }
        self.plugins.push(plugin);
    }

    pub fn all_metas(&self) -> Vec<PluginMeta> {
        self.plugins.iter().map(|p| p.meta().clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// 解析输入的触发关键字。
    ///
    /// `"calc 1+1"` → `Some((插件下标, "1+1"))`
    /// `"calc"` → `None`(还没输完关键字,应当展示提示项)
    /// `"hello"` → `None`
    pub fn resolve_trigger<'a>(&self, input: &'a str) -> Option<(usize, &'a str)> {
        let (head, rest) = input.split_once(' ')?;
        let idx = *self.trigger_map.get(&head.to_lowercase())?;
        Some((idx, rest.trim_start()))
    }

    /// 查询指定插件。
    pub fn query_plugin(&self, idx: usize, q: &str) -> Result<Vec<PluginResult>, PluginError> {
        self.plugins
            .get(idx)
            .ok_or_else(|| PluginError::Protocol(format!("插件下标越界: {idx}")))?
            .query(q)
    }

    /// 执行动作。
    pub fn execute_plugin(
        &self,
        idx: usize,
        req: ActionRequest,
    ) -> Result<ActionOutcome, PluginError> {
        self.plugins
            .get(idx)
            .ok_or_else(|| PluginError::Protocol(format!("插件下标越界: {idx}")))?
            .execute(req)
    }

    /// 无关键字时,让所有「无触发词」的插件参与默认查询。
    ///
    /// 这个同步接口只做**串行**调用,每个插件自带 timeout。
    /// 需要并发 + 结果流式回推前端的实现见 `omnilaunch/src/plugin_runtime.rs`——
    /// 那里持有 AppHandle,能把结果直接 emit 给 UI,不会阻塞渲染线程。
    pub fn query_all(&self, q: &str) -> Vec<(String, Vec<PluginResult>)> {
        let mut out = Vec::new();
        for p in &self.plugins {
            if !p.meta().triggers.is_empty() || !p.meta().enabled {
                continue;
            }
            match p.query(q) {
                Ok(results) if !results.is_empty() => out.push((p.meta().id.clone(), results)),
                Ok(_) => {}
                Err(e) => log::warn!("插件 {} 查询失败: {e}", p.meta().id),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Echo {
        meta: PluginMeta,
    }

    impl Plugin for Echo {
        fn meta(&self) -> &PluginMeta {
            &self.meta
        }
        fn query(&self, q: &str) -> Result<Vec<PluginResult>, PluginError> {
            Ok(vec![PluginResult {
                title: format!("echo: {q}"),
                subtitle: String::new(),
                icon: None,
                action: "echo".into(),
                payload: None,
                score: 0,
            }])
        }
        fn execute(&self, req: ActionRequest) -> Result<ActionOutcome, PluginError> {
            Ok(ActionOutcome {
                ok: true,
                message: Some(req.action),
                ..Default::default()
            })
        }
    }

    fn echo(triggers: &[&str]) -> Box<dyn Plugin> {
        Box::new(Echo {
            meta: PluginMeta {
                id: "test.echo".into(),
                name: "Echo".into(),
                version: "0.1".into(),
                description: String::new(),
                author: String::new(),
                triggers: triggers.iter().map(|s| s.to_string()).collect(),
                command: None,
                args: vec![],
                enabled: true,
            },
        })
    }

    #[test]
    fn resolve_trigger_basic() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["calc", "c"]));
        let (idx, rest) = r.resolve_trigger("calc 1+1").unwrap();
        assert_eq!(idx, 0);
        assert_eq!(rest, "1+1");
    }

    #[test]
    fn resolve_trigger_is_case_insensitive() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["Calc"]));
        assert!(r.resolve_trigger("CALC 1").is_some());
    }

    #[test]
    fn trigger_without_space_does_not_resolve() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["calc"]));
        assert!(r.resolve_trigger("calc").is_none());
    }

    #[test]
    fn unknown_trigger_returns_none() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["calc"]));
        assert!(r.resolve_trigger("foo bar").is_none());
    }

    #[test]
    fn first_registered_wins_on_conflict() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["dup"]));
        r.register(echo(&["dup"]));
        assert_eq!(r.resolve_trigger("dup x").unwrap().0, 0);
    }

    #[test]
    fn query_routes_to_plugin() {
        let mut r = PluginRegistry::new();
        r.register(echo(&["e"]));
        let (idx, rest) = r.resolve_trigger("e hello").unwrap();
        let out = r.query_plugin(idx, rest).unwrap();
        assert_eq!(out[0].title, "echo: hello");
    }
}

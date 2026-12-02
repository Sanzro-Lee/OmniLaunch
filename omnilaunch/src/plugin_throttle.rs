//! 插件查询节流。
//!
//! ## 为什么必须有后端节流
//!
//! 前端已经有一层 400ms 去抖,但那只是**减少**请求,挡不住所有路径:
//!
//! - 用户连击回车重试
//! - 从别的窗口切回来,状态恢复又触发一次
//! - 插件结果晚到导致 UI 重渲染
//! - 以后接 CLI / IPC 调用,前端那层根本不在链路上
//!
//! 有道翻译的配额实测约 **0.6 次/秒**,连发两个请求就可能 411。
//! 一旦被限流,用户看到的是「错误代码:411」,完全不知道是自己按太快了。
//!
//! ## 策略
//!
//! 按「插件名」分别限流,而不是全局 —— 有道限流不影响 GitHub 搜索插件。
//!
//! 三种处置:
//!
//! 1. **重复查询**(同插件同关键词,在窗口内):直接返回缓存结果,不打网络。
//!    用户狂按回车时不该每次都发请求。
//! 2. **不同关键词但太频繁**:返回上一次的结果 + 一个说明性条目,
//!    告诉用户「正在限流,稍候」。比冷冰冰的 411 有用得多。
//! 3. **正常**:放行,更新上次查询记录。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 同一插件两次真实查询之间的最小间隔。
///
/// 有道约 0.6 次/秒 → 理论 1670ms。取 1800ms 留余量。
/// 其他插件(本地执行的)也一并限到这个节奏 ——
/// 起子进程本来就不该高频,而且用户感知不到差别
/// (他敲字的节奏远慢于 1.8 秒一次)。
pub const MIN_INTERVAL: Duration = Duration::from_millis(1800);

/// 同一关键字的缓存有效期。
///
/// 比限流间隔长得多:用户按回车复制、再按一次,不该重新请求。
/// 60 秒内同一个词的结果基本不会变。
pub const CACHE_TTL: Duration = Duration::from_secs(60);

/// 单个插件的最近状态。
#[derive(Clone)]
struct LastQuery {
    keyword: String,
    at: Instant,
    /// 上次的真实结果(缓存用)
    results: Vec<(String, String, Option<String>)>,
}

static STATE: Mutex<Option<HashMap<String, LastQuery>>> = Mutex::new(None);

/// 节流判定结果。
pub enum Throttle {
    /// 放行,可以真正查询
    Allow,
    /// 命中缓存,直接用这批结果
    Cached(Vec<(String, String, Option<String>)>),
    /// 太频繁且关键词不同 —— 返回上次结果,并附加一条提示
    TooSoon {
        retry_after: Duration,
        previous: Vec<(String, String, Option<String>)>,
    },
}

/// 查询前调用。返回是否放行。
///
/// `key` 是插件标识(用插件名,同一插件可能被多个触发词指向)。
pub fn check(key: &str, keyword: &str) -> Throttle {
    let now = Instant::now();
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);

    let Some(last) = map.get(key) else {
        return Throttle::Allow;
    };

    // 同一个关键词:缓存期内直接给结果
    if last.keyword == keyword && now.duration_since(last.at) < CACHE_TTL {
        return Throttle::Cached(last.results.clone());
    }

    // 关键词不同:看是否离上次太近
    let elapsed = now.duration_since(last.at);
    if elapsed < MIN_INTERVAL {
        return Throttle::TooSoon {
            retry_after: MIN_INTERVAL - elapsed,
            previous: last.results.clone(),
        };
    }

    Throttle::Allow
}

/// 查询成功后记录,供下次判断。
pub fn record(key: &str, keyword: &str, results: Vec<(String, String, Option<String>)>) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.insert(
        key.to_string(),
        LastQuery {
            keyword: keyword.to_string(),
            at: Instant::now(),
            results,
        },
    );
}

/// 清空全部节流状态(设置页「重置」或调试用)。
pub fn reset() {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<(String, String, Option<String>)> {
        (0..n).map(|i| (format!("t{i}"), format!("s{i}"), None)).collect()
    }

    /// 清理全局状态,避免测试互相干扰。
    fn fresh() -> String {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = format!(
            "test-plugin-{}",
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        reset();
        k
    }

    #[test]
    fn first_query_is_allowed() {
        let k = fresh();
        assert!(matches!(check(&k, "hello"), Throttle::Allow));
    }

    /// 同一关键词在缓存期内必须命中缓存,不打网络。
    ///
    /// 这是用户狂按回车的场景:第二次按下去不该重新请求。
    #[test]
    fn same_keyword_hits_cache() {
        let k = fresh();
        record(&k, "测试", rows(2));

        match check(&k, "测试") {
            Throttle::Cached(r) => assert_eq!(r.len(), 2, "应返回缓存的 2 条"),
            _ => panic!("同关键词应命中缓存"),
        }
    }

    /// 不同关键词且间隔太短 → 限流,返回上次结果。
    ///
    /// 真实场景:用户敲 `ydt 测试` → 立刻改成 `ydt 你好`,
    /// 两次真实请求会触发有道 411。这里挡下来。
    #[test]
    fn different_keyword_too_soon_is_throttled() {
        let k = fresh();
        record(&k, "测试", rows(1));

        match check(&k, "你好") {
            Throttle::TooSoon { retry_after, previous } => {
                assert!(retry_after > Duration::ZERO);
                assert_eq!(previous.len(), 1, "应带上上次结果");
            }
            _ => panic!("不同关键词且太频繁应被限流"),
        }
    }

    /// 不同插件互不影响。
    ///
    /// 有道被限流不该连带 GitHub 搜索插件也查不了。
    #[test]
    fn throttle_is_per_plugin() {
        reset();
        record("plugin-a", "x", rows(1));
        assert!(matches!(check("plugin-b", "y"), Throttle::Allow));
    }

    /// 过期之后重新放行。
    #[test]
    fn allows_after_interval() {
        let k = fresh();
        record(&k, "旧词", rows(1));

        // 手动把时间往前拨:直接改 map 里的 Instant
        {
            let mut guard = STATE.lock().unwrap();
            let map = guard.as_mut().unwrap();
            if let Some(e) = map.get_mut(&k) {
                e.at = Instant::now() - MIN_INTERVAL - Duration::from_millis(100);
            }
        }

        assert!(
            matches!(check(&k, "新词"), Throttle::Allow),
            "超过间隔应放行"
        );
    }
}

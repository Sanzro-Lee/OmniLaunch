//! 模糊搜索与排序。
//!
//! 设计取舍:
//! - 用 `fuzzy_matcher::skim::SkimMatcherV2`。对「给一批候选打分」这种一次性批量查询,
//!   Skim 的评分模型质量最好,且支持 `score_config` 调整大小写/路径敏感度。
//! - 我们自己叠加一层**位置权重**:命中文件名 > 命中目录名,前缀命中 > 尾部命中。
//!   用户输入 `npm` 时,他想要的是 `npm.exe`,不是 `docs\how-to-npm-guide.md`。
//! - 支持拼音首字母匹配(`wxb` → `微信/WeChat` 这类中文名),这对中文用户是刚需。

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use serde::{Deserialize, Serialize};


/// 匹配片段,供前端做高亮。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct MatchSpan {
    /// 在展示字符串中的起始字符索引(按 char 计,不是 byte)
    pub start: usize,
    pub len: usize,
}

/// 一条排序后的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ranked {
    /// 在索引中的稳定 ID
    pub id: u32,
    /// 展示标题(通常是文件名)
    pub title: String,
    /// 副标题(通常是父目录)
    pub subtitle: String,
    /// 完整路径
    pub path: String,
    /// 是否为目录。
    ///
    /// 前端靠它决定两件事:图标画 `▸` 还是 `·`,以及 Enter 是"打开文件"
    /// 还是"在资源管理器里展开目录"。
    ///
    /// 这个字段曾经缺失过,后果很隐蔽:JS 侧 `r.is_dir` 恒为 `undefined`,
    /// 序列化成 JSON 时 `{ isDir: undefined }` 会被**整个丢弃**,
    /// 后端于是报 `missing required key isDir` —— 看起来像参数名写错,
    /// 实际是数据侧压根没这个字段。
    pub is_dir: bool,
    /// 来源
    pub source: crate::Source,
    /// 最终得分,越大越靠前
    pub score: i64,
    /// 高亮片段
    pub spans: Vec<MatchSpan>,
    /// 插件提供的行为标识(文件条目为空)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

/// 权重配置。调这个就能改变排序手感,不用改逻辑。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeightConfig {
    /// 文件名命中的基础权重
    pub name_weight: i64,
    /// 目录路径命中的基础权重
    pub path_weight: i64,
    /// 前缀命中奖励
    pub prefix_bonus: i64,
    /// 完整等值命中奖励
    pub exact_bonus: i64,
    /// 每个字符匹配位置的惩罚系数(越靠后扣得越多)
    pub position_penalty: i64,
    /// 文件大小带来的微弱加成(0 表示忽略)
    pub size_bonus_divisor: i64,
    /// 应用/插件的固定加成,保证应用永远比冷门文件靠前
    pub source_bonus: i64,
}

impl Default for WeightConfig {
    fn default() -> Self {
        Self {
            name_weight: 1000,
            path_weight: 260,
            prefix_bonus: 600,
            exact_bonus: 5000,
            position_penalty: 3,
            size_bonus_divisor: 0,
            source_bonus: 150,
        }
    }
}

/// 搜索结果的硬上限,防止前端一次拿几万条。
pub const MAX_RESULTS: usize = 200;

/// 命中位置,影响 subtitle 展示与高亮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchKind {
    /// 命中文件名 —— 正常高亮
    Name,
    /// 仅命中完整路径 —— subtitle 显示完整路径,不做文件名高亮
    Path,
}

/// 搜索配置。
#[derive(Debug, Clone)]
pub struct SearchConfig {
    pub weights: WeightConfig,
    /// 是否启用拼音首字母匹配(中文名)
    pub pinyin_initials: bool,
    /// 输入是纯路径片段时,允许在完整路径上匹配
    pub match_path_fallback: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            weights: WeightConfig::default(),
            pinyin_initials: true,
            match_path_fallback: true,
        }
    }
}

/// 搜索器。持有 matcher 复用其内部缓冲区,避免每次查询重新分配。
pub struct SearchEngine {
    matcher: SkimMatcherV2,
    path_matcher: SkimMatcherV2,
    cfg: SearchConfig,
}

impl SearchEngine {
    pub fn new(cfg: SearchConfig) -> Self {
        let mut matcher = SkimMatcherV2::default();
        matcher = matcher.smart_case();
        // 路径匹配时忽略路径分隔符,让 `srccore` 也能命中 `src/core`
        let mut path_matcher = SkimMatcherV2::default().ignore_case();
        path_matcher = path_matcher.element_limit(usize::MAX);
        Self {
            matcher,
            path_matcher,
            cfg,
        }
    }

    /// 对一批候选做评分+排序。
    ///
    /// ## 为什么必须分阶段预过滤
    ///
    /// 100 万条目下,直接对每个条目跑 `fuzzy_indices` 是灾难性的:
    /// Skim 的评分是 O(查询长度 × 文本长度) 且常数很大的回溯,
    /// 一轮下来 1 秒以上,启动器就彻底不可用了。
    ///
    /// 所以按「代价从低到高」分三关:
    ///
    /// 1. **子序列预过滤**(每字符 O(1)):模糊匹配的必要条件是查询字符
    ///    按顺序出现在文本里。一次线性扫描就能否掉 95%+ 的候选,而且没有任何分配。
    /// 2. 通过后才对该候选跑完整 Skim 评分(拿高亮位置)。
    /// 3. 名字不匹配、且查询**不含路径分隔符**时,直接跳过昂贵的路径匹配。
    ///
    /// 用户敲 `npm` 时不该为它扫描 100 万个完整路径,这是最大的一笔浪费。
    pub fn rank<'a, I>(&self, query: &str, candidates: I) -> Vec<Ranked>
    where
        I: IntoIterator<Item = Candidate<'a>>,
    {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let q_lower = q.to_lowercase();
        let q_bytes = q_lower.as_bytes();
        if q_bytes.is_empty() {
            return Vec::new();
        }

        // 拼音别名只在查询是纯字母数字时才可能命中(用户敲 wx 找「微信」)
        let pinyin_q: Option<&str> = if self.cfg.pinyin_initials
            && q_lower.chars().all(|c| c.is_ascii_alphanumeric())
        {
            Some(q_lower.as_str())
        } else {
            None
        };
        let pq_bytes = pinyin_q.map(|s| s.as_bytes());

        // 查询本身像不像路径片段
        let query_has_sep = q_lower.contains('/') || q_lower.contains('\\');

        let mut out: Vec<Ranked> = Vec::with_capacity(MAX_RESULTS + 1);
        let mut worst_score = i64::MIN;

        for cand in candidates {
            let name = cand.title;
            let name_lower_storage;
            let name_lower: &str = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                name_lower_storage = name.to_ascii_lowercase();
                &name_lower_storage
            } else {
                name
            };

            // ---- 关卡 1:子序列预过滤 ----
            let name_subseq = is_subsequence(q_bytes, name_lower.as_bytes());
            let pinyin_subseq = match (pq_bytes, cand.pinyin) {
                (Some(pq), Some(alias)) => is_subsequence(pq, alias.as_bytes()),
                _ => false,
            };

            let mut best: Option<(i64, Vec<MatchSpan>, MatchKind)> = None;

            // ---- 关卡 1.5:廉价预判分数 ----
            // 精确等值 / 前缀 / 子序列起始位置,这三个信号能覆盖启动器里
            // 99% 的真实命中意图,而且全是 O(1)~O(查询长度),不需要 Skim。
            //
            // 这里先算出一个"上界分数"。如果结果集已满,并且即使拿到
            // prefix_bonus + exact_bonus 也挤不进前 MAX_RESULTS,
            // 就直接跳过后续昂贵的 Skim 评分和 String 分配。
            //
            // 典型效果:`component` 在 100 万条目下命中 100 万条,
            // 但真正需要精确打分的只剩前缀匹配的那批。
            let cheap_prefix = name_lower.starts_with(&q_lower);
            let stem_probe = name_lower
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(name_lower);
            let cheap_exact = stem_probe == q_lower || name_lower == q_lower;

            // 结果集已满且拿不到前缀/等值加成时,理论上限也挤不进去
            if out.len() >= MAX_RESULTS && !cheap_prefix {
                // 子序列命中的 Skim 分数上限保守估计为 name_weight + 查询长度 * 10
                let optimistic = self.cfg.weights.name_weight
                    + (q_lower.len() as i64) * 10
                    + if cheap_exact { self.cfg.weights.exact_bonus } else { 0 };
                if optimistic <= worst_score {
                    continue;
                }
            }

            // ---- 关卡 2:廉价打分 ----
            //
            // Skim 的 fuzzy_indices 是纯 CPU 密集的 O(m*n),100 万条目下
            // 即使全部命中也要 600ms。启动器不能接受。
            //
            // 关键洞察:启动器里用户要的结果几乎总是「前缀命中」或
            // 「词边界命中」。子序列关系我们已经确认过了,
            // 那么一个 O(查询长度) 的廉价分数就足以决定谁进前 200。
            // 只有真正进入结果集的条目才需要跑 Skim 拿精确分数和**高亮位置**。
            if name_subseq || pinyin_subseq {
                let mut cheap_score =
                    cheap_name_score(name_lower, q_bytes, cheap_prefix) + self.cfg.weights.name_weight;

                // 路径感知的排序修正。这三条是实测下来最有效的组合:
                //
                // 1. 无扩展名 + 不是目录的条目(如 `Main`、`Config` 这种资源索引)
                //    通常是构建产物,排在源码/目录之后。
                // 2. 有短扩展名的文件(`.uasset`/`.meta`/`.lock`)同样让位。
                // 3. 目录略微优先——用户敲 `src` 想要的是那个目录,不是 `src.rs`。
                let has_ext = name_lower.rsplit_once('.').map_or(false, |(_, e)| !e.is_empty() && e.len() <= 5);
                if !cand.is_dir {
                    if !has_ext {
                        // 无扩展名的文件,最强嫌疑是资源/构建产物
                        cheap_score -= 300;
                    } else {
                        cheap_score -= 180;
                    }
                } else {
                    // 目录小幅优先(不是压倒性,避免误伤 main.rs 这类精确命中)
                    cheap_score += 120;
                }
                // 超长文件名(>128 字符)通常是哈希命名的缓存/资源文件
                if name_lower.len() > 128 {
                    cheap_score -= 400;
                }

                if pinyin_subseq {
                    cheap_score += 200;
                }
                if cheap_exact {
                    cheap_score += self.cfg.weights.exact_bonus;
                }
                if matches!(
                    cand.source,
                    crate::Source::App | crate::Source::Plugin | crate::Source::Instant
                ) {
                    cheap_score += self.cfg.weights.source_bonus;
                }

                best = Some((cheap_score, Vec::new(), MatchKind::Name));
            }

            // ---- 关卡 3:路径匹配 ----
            if best.is_none() && self.cfg.match_path_fallback && query_has_sep {
                let path = cand.path;
                if is_subsequence(q_bytes, path.as_bytes()) {
                    if let Some((score, _)) = self.path_matcher.fuzzy_indices(path, &q_lower) {
                        best = Some((
                            score + self.cfg.weights.path_weight,
                            Vec::new(),
                            MatchKind::Path,
                        ));
                    }
                }
            }

            let Some((mut score, spans, kind)) = best else {
                continue;
            };

            // 精确等值 / 前缀奖励已并入 cheap_name_score,这里只补路径惩罚与大小加成
            if let Some(first) = spans.first() {
                score -= first.start as i64 * self.cfg.weights.position_penalty;
            }

            if matches!(
                cand.source,
                crate::Source::App | crate::Source::Plugin | crate::Source::Instant
            ) {
                score += self.cfg.weights.source_bonus;
            }

            if !cand.is_dir && self.cfg.weights.size_bonus_divisor > 0 {
                score += (cand.size as i64 / self.cfg.weights.size_bonus_divisor).min(60);
            }

            // 结果集已满:先比分数,低于当前最差就直接丢,连 String 都不分配。
            if out.len() >= MAX_RESULTS {
                if score <= worst_score {
                    continue;
                }
                if let Some(pos) = out.iter().position(|r| r.score == worst_score) {
                    out.swap_remove(pos);
                }
                worst_score = out.iter().map(|r| r.score).min().unwrap_or(i64::MIN);
            }

            // 入选了才跑 Skim,只为了拿高亮位置。此时条目数 ≤ MAX_RESULTS,
            // 单次成本可忽略。
            let spans = if spans.is_empty() && kind == MatchKind::Name {
                self.matcher
                    .fuzzy_indices(name, &q_lower)
                    .map(|(_, idx)| indices_to_spans(&idx))
                    .unwrap_or_default()
            } else {
                spans
            };

            out.push(Ranked {
                id: cand.id,
                title: name.to_string(),
                subtitle: if kind == MatchKind::Path {
                    cand.path.to_string()
                } else {
                    cand.parent.to_string()
                },
                path: cand.path.to_string(),
                is_dir: cand.is_dir,
                source: cand.source,
                score,
                spans: if kind == MatchKind::Path { Vec::new() } else { spans },
                action: cand.action.map(|s| s.to_string()),
            });

            if out.len() >= MAX_RESULTS {
                worst_score = out.iter().map(|r| r.score).min().unwrap_or(i64::MIN);
            }
        }

        out.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.title.len().cmp(&b.title.len()))
                .then_with(|| a.path.cmp(&b.path))
        });
        out.truncate(MAX_RESULTS);
        out
    }

    /// 便捷方法:直接在文件索引上查。
    ///
    /// 注意这里获取的是读锁快照——搜索期间索引不会被增量更新打断,
    /// 代价是并发写入会短暂阻塞(单次搜索通常 <10ms,可接受)。
    pub fn search_index(&self, index: &crate::index::FileIndex, query: &str) -> Vec<Ranked> {
        let snapshot = index.snapshot();
        let cands = snapshot.iter().map(|e| Candidate {
            id: e.id,
            title: e.name,
            parent: e.parent,
            path: e.path,
            pinyin: e.pinyin,
            size: e.size,
            is_dir: e.is_dir,
            source: crate::Source::File,
            action: None,
        });
        self.rank(query, cands)
    }
}

/// 参与排序的候选项。借用 `&str` 避免为每个候选分配 String。
#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub id: u32,
    pub title: &'a str,
    pub parent: &'a str,
    pub path: &'a str,
    /// 拼音首字母别名,如 "weixin"
    pub pinyin: Option<&'a str>,
    pub size: u64,
    pub is_dir: bool,
    pub source: crate::Source,
    pub action: Option<&'a str>,
}

fn indices_to_spans(indices: &[usize]) -> Vec<MatchSpan> {
    if indices.is_empty() {
        return Vec::new();
    }
    // 把连续索引合并成区间,前端少画几段
    let mut spans = Vec::new();
    let mut start = indices[0];
    let mut prev = indices[0];
    for &i in &indices[1..] {
        if i == prev + 1 {
            prev = i;
        } else {
            spans.push(MatchSpan {
                start,
                len: prev - start + 1,
            });
            start = i;
            prev = i;
        }
    }
    spans.push(MatchSpan {
        start,
        len: prev - start + 1,
    });
    spans
}

/// 为字符串生成拼音首字母别名。
///
/// 委托给自动生成的 [`crate::pinyin_table`](23KB 常量表,pypinyin 全字库)。
/// 不含汉字时返回 `None`,不给英文名制造无意义别名。
pub fn pinyin_initials(s: &str) -> Option<String> {
    crate::pinyin_table::initials(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    fn cand<'a>(id: u32, title: &'a str, parent: &'a str, path: &'a str) -> Candidate<'a> {
        Candidate {
            id,
            title,
            parent,
            path,
            pinyin: None,
            size: 0,
            is_dir: false,
            source: Source::File,
            action: None,
        }
    }

    #[test]
    fn exact_name_beats_path_match() {
        let engine = SearchEngine::new(SearchConfig::default());
        let cands = vec![
            cand(1, "npm.cmd", r"C:\node", r"C:\node\npm.cmd"),
            cand(2, "how-to-npm-guide.md", r"C:\docs", r"C:\docs\how-to-npm-guide.md"),
        ];
        let ranked = engine.rank("npm", cands);
        assert_eq!(ranked[0].title, "npm.cmd");
        assert_eq!(ranked.len(), 2);
    }

    #[test]
    fn prefix_beats_middle() {
        let engine = SearchEngine::new(SearchConfig::default());
        let cands = vec![
            cand(1, "myconfig.toml", r"C:\a", r"C:\a\myconfig.toml"),
            cand(2, "config.toml", r"C:\a", r"C:\a\config.toml"),
        ];
        let ranked = engine.rank("config", cands);
        assert_eq!(ranked[0].title, "config.toml");
    }

    #[test]
    fn empty_query_returns_nothing() {
        let engine = SearchEngine::new(SearchConfig::default());
        assert!(engine
            .rank("", vec![cand(1, "a.txt", r"C:\", r"C:\a.txt")])
            .is_empty());
    }

    #[test]
    fn spans_merge_contiguous_indices() {
        let spans = indices_to_spans(&[0, 1, 2, 5, 7, 8]);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0], MatchSpan { start: 0, len: 3 });
        assert_eq!(spans[1], MatchSpan { start: 5, len: 1 });
        assert_eq!(spans[2], MatchSpan { start: 7, len: 2 });
    }

    #[test]
    fn ascii_pinyin_alias_passthrough() {
        // 纯 ASCII 不该生成拼音别名
        assert_eq!(pinyin_initials("readme.txt"), None);
    }

    #[test]
    fn cjk_pinyin_initials_generated() {
        let s = pinyin_initials("微信").unwrap();
        assert_eq!(s.len(), 2);
        assert!(s.chars().all(|c| c.is_ascii_lowercase()));
    }
}

/// 查询字节是否是文本的子序列(不要求连续、要求顺序)。
///
/// 模糊匹配的**必要条件**:Skim 能命中必然满足子序列关系。
/// 一次线性扫描、零分配,作为预过滤可以把绝大多数候选挡在评分之前。
///
/// 参数必须是已小写化的查询、以及小写化(或不含大写)的文本。
#[inline]
fn is_subsequence(needle: &[u8], haystack: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let mut ni = 1usize;
    let first = needle[0];
    let mut hi = 0usize;
    // 定位首字符
    loop {
        if hi >= haystack.len() {
            return false;
        }
        hi += 1;
        if haystack[hi - 1] == first {
            break;
        }
    }
    while ni < needle.len() && hi < haystack.len() {
        if haystack[hi] == needle[ni] {
            ni += 1;
        }
        hi += 1;
    }
    ni == needle.len()
}

#[cfg(test)]
mod subseq_tests {
    use super::is_subsequence;

    #[test]
    fn basic() {
        assert!(is_subsequence(b"npm", b"npm.cmd"));
        assert!(is_subsequence(b"nc", b"npm.cmd"));
        assert!(!is_subsequence(b"pmn", b"npm.cmd"));
        assert!(is_subsequence(b"", b"anything"));
        assert!(!is_subsequence(b"toolong", b"abc"));
    }
}

/// 廉价的名字匹配分数。O(查询长度),不做任何回溯。
///
/// 打分依据(按直觉优先级):
/// - 完全等值(去掉扩展名)→ 最高
/// - 前缀命中 → 很高
/// - 词边界命中(`src_` 里的 `s`、`/` 后的首字母)→ 较高
/// - 命中位置越靠前 → 越高
/// - 命中字符越连续 → 越高
fn cheap_name_score(name_lower: &str, needle: &[u8], prefix: bool) -> i64 {
    let hay = name_lower.as_bytes();
    if needle.is_empty() {
        return 0;
    }
    let mut score: i64 = 0;
    if prefix {
        score += 400;
    }

    // 单次扫描:记录命中位置、连续性、词边界命中数
    let mut ni = 0usize;
    let mut first_hit: Option<usize> = None;
    let mut boundary_hits = 0i64;
    let mut consecutive = 0i64;
    let mut run = 0i64;
    let mut prev_hit: Option<usize> = None;

    for (i, &b) in hay.iter().enumerate() {
        if ni >= needle.len() {
            break;
        }
        if b == needle[ni] {
            if first_hit.is_none() {
                first_hit = Some(i);
            }
            // 词边界:开头或前一字符是分隔符
            if i == 0 {
                boundary_hits += 1;
            } else {
                let prev = hay[i - 1];
                if matches!(prev, b'_' | b'-' | b'.' | b'/' | b'\\' | b' ' | b'(' | b'[') {
                    boundary_hits += 1;
                }
            }
            // 连续命中
            if let Some(p) = prev_hit {
                if i == p + 1 {
                    run += 1;
                    consecutive += run;
                } else {
                    run = 0;
                }
            }
            prev_hit = Some(i);
            ni += 1;
        }
    }

    score += boundary_hits * 90;
    score += consecutive * 12;
    if let Some(f) = first_hit {
        // 命中越靠前越好,最多扣 200
        score -= (f as i64 * 2).min(200);
    }
    // 短名优先(同样的查询,短名通常就是用户要的)
    score -= (name_lower.len() as i64).min(120);
    score
}

#[cfg(test)]
mod cheap_tests {
    use super::cheap_name_score;

    #[test]
    fn prefix_beats_middle() {
        let a = cheap_name_score("config.toml", b"config", true);
        let b = cheap_name_score("my-config.toml", b"config", false);
        assert!(a > b, "prefix {a} should beat middle {b}");
    }

    #[test]
    fn boundary_beats_random() {
        let a = cheap_name_score("src_core.rs", b"sc", false);
        let b = cheap_name_score("misc.rs", b"sc", false);
        assert!(a > b, "boundary {a} should beat random {b}");
    }

    #[test]
    fn shorter_name_wins_ties() {
        let a = cheap_name_score("index.ts", b"index", true);
        let b = cheap_name_score("index_manager_module.ts", b"index", true);
        assert!(a > b);
    }
}

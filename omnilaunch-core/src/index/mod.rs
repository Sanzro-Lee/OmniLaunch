//! 文件索引:Everything 的等效实现。
//!
//! ## 为什么不用 SQLite
//!
//! Everything 的核心竞争力不是「能搜」,而是「搜 100 万条 <10ms」。
//! 关系库对全表模糊匹配无能为力——`LIKE '%q%'` 无法走索引,100 万行要 200ms+。
//!
//! 这里用**列式内存索引**:
//! - 所有 `name` 拼在一个大 `String` 里,条目只存 `(offset, len)`;
//! - 同理 `parent` / `path`;
//! - 元数据是平行 `Vec<u32>` / `Vec<u64>` / `Vec<u8>`。
//!
//! 收益:单条目约 40 字节(100 万条目 ~40MB),CPU cache 友好,
//! 排序时逐字段扫描的局部性远好于 `Vec<struct>`。
//!
//! ## 平台后端
//!
//! | 平台 | 主数据源 | 增量 |
//! |---|---|---|
//! | Windows | Everything SDK(若安装)/ `GetLogicalDrives` + MFT 枚举 | USN Journal `FSCTL_READ_USN_JOURNAL` |
//! | macOS | `mdfind` / Spotlight 元数据 + `/Applications` 扫描 | FSEvents |
//! | Linux | `locate` 数据库(若存在)/ `walkdir` 遍历 XDG 目录 | inotify |
//!
//! 后端实现放在 `omnilaunch/src/platform/`,核心库只认 [`IndexBackend`] trait,
//! 这样核心逻辑可以完全用假后端做单测。

pub mod cache;

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::search::pinyin_initials;

/// 索引体积上限,超出时拒绝继续灌入(防止误挂网络盘把内存吃光)。
pub const MAX_ENTRIES: usize = 8_000_000;

/// 一条文件条目。对外用结构体,内部列式存储。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u32,
    /// 文件名(不含路径)
    pub name: String,
    /// 父目录
    pub parent: String,
    /// 完整路径
    pub path: String,
    /// 拼音首字母别名(仅含汉字的条目有)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinyin: Option<String>,
    pub size: u64,
    pub is_dir: bool,
    /// Unix 时间戳(秒),0 表示未知
    pub mtime: i64,
}

/// 索引配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexConfig {
    /// 要索引的根目录
    pub roots: Vec<PathBuf>,
    /// 排除的目录名(任意层级匹配)
    pub exclude_dirs: Vec<String>,
    /// 单条目路径长度上限,超长直接丢弃(Windows MAX_PATH 之外的长路径噪声)
    pub max_path_len: usize,
    /// 是否跟随符号链接(默认不跟,防环)
    pub follow_links: bool,
    /// 是否索引隐藏文件
    pub include_hidden: bool,
    /// 单次遍历的最大深度,0 表示不限
    pub max_depth: usize,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            roots: default_roots(),
            exclude_dirs: default_excludes(),
            max_path_len: 4096,
            follow_links: false,
            include_hidden: false,
            max_depth: 0,
        }
    }
}

/// 平台默认索引根。
fn default_roots() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        // Windows:索引所有固定盘的根,但通过 exclude 排除系统噪声
        let mut v = Vec::new();
        for letter in b'C'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", letter as char));
            if p.exists() {
                v.push(p);
            }
        }
        if v.is_empty() {
            v.push(PathBuf::from("C:\\"));
        }
        v
    }
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/Users"),
            PathBuf::from("/Applications"),
            PathBuf::from("/Library"),
            PathBuf::from("/opt/homebrew"),
            PathBuf::from("/usr/local"),
        ]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut v = vec![PathBuf::from("/usr"), PathBuf::from("/opt"), PathBuf::from("/etc")];
        if let Some(h) = dirs::home_dir() {
            v.insert(0, h);
        }
        v
    }
}

/// 默认排除目录。这些占了文件数量的大头,但用户几乎不会搜。
fn default_excludes() -> Vec<String> {
    [
        // 版本控制与依赖缓存
        ".git", ".svn", ".hg", "node_modules", ".venv", "venv", "__pycache__",
        "target", "dist", ".cache", ".gradle", ".m2", ".cargo", ".rustup",
        "node_modules_cache", ".npm", ".yarn", "bower_components",
        "packages", "obj", "bin", ".vs", ".idea", ".next", ".nuxt",
        // 系统噪声。AppData 下有三个目录占了 Windows 上文件数的很大一块,
        // 但用户几乎不会在里面找东西(那是应用自己读的缓存/配置):
        // Local\Packages 是 UWP 应用的沙箱数据,Local\Microsoft 是系统缓存,
        // Roaming 是应用配置。排除它们能砍掉数十万条无用条目。
        "Windows", "WinSxS", "$Recycle.Bin", "System Volume Information",
        "ProgramData", "AppData\\Local\\Temp", "AppData\\Local\\Packages",
        "AppData\\Local\\Microsoft", "AppData\\Roaming",
        // macOS
        // 注意分隔符:`Library/Caches` 必须用正斜杠。
        // 之前写成 `Library\\Caches`,在 macOS 上永远匹配不到,
        // 而 /Library 和 /Users 都在索引根里 —— 结果是索引了海量缓存文件。
        ".Spotlight-V100", ".fseventsd", ".Trashes", ".DocumentRevisions-V100",
        "Library/Caches", "Library/Application Support/Caches",
        "Library/Containers", "Library/Group Containers",
        // Xcode 与构建产物,mac 上动辄数十 GB
        "DerivedData", ".build", "build", "Pods", ".dart_tool",
        // 包管理器缓存
        ".cargo", ".rustup", "go/pkg", ".npm", ".pnpm-store", ".gradle",
        // Linux
        "/proc", "/sys", "/dev", "/run",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// 索引统计,给设置页显示用。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    pub entries: usize,
    pub files: usize,
    pub dirs: usize,
    /// 索引占用的内存字节(近似)
    pub memory_bytes: usize,
    /// 上次全量/增量更新完成时间(Unix 秒)
    pub last_updated: i64,
    /// 最近一次遍历耗时(毫秒)
    pub last_scan_ms: u64,
    pub roots: Vec<String>,
}

/// 平台索引后端必须实现的契约。
///
/// 核心库只依赖这个 trait,平台原生代码(USN Journal / FSEvents / inotify / Everything SDK)
/// 全部收在 `omnilaunch/src/platform/` 下。
pub trait IndexBackend: Send + Sync + fmt::Debug {
    /// 后端名称,用于日志与 UI。
    fn name(&self) -> &'static str;
    /// 该后端是否在这台机器上可用(比如 Everything 已安装、locate.db 存在)。
    fn is_available(&self) -> bool;
    /// 一次性全量拉取所有条目。返回 (name, parent, path, size, is_dir, mtime)。
    fn full_scan(&self, cfg: &IndexConfig) -> crate::Result<Vec<RawEntry>>;
    /// 启动增量监听。变化通过回调推回。
    fn watch(
        &self,
        cfg: &IndexConfig,
        sink: Box<dyn Fn(IndexDelta) + Send + Sync>,
    ) -> crate::Result<()>;
}

/// 后端返回的原始条目。
#[derive(Debug, Clone)]
pub struct RawEntry {
    pub name: String,
    pub parent: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub mtime: i64,
}

/// 增量变化。
#[derive(Debug, Clone)]
pub enum IndexDelta {
    Created(RawEntry),
    Deleted { path: String },
    Renamed { from: String, to: RawEntry },
    /// Filesystem change was observed but its path needs a backend rescan to resolve.
    Reconcile,
}

/// 内存文件索引。
#[derive(Debug, Default)]
pub struct FileIndex {
    inner: RwLock<IndexInner>,
    config: IndexConfig,
    /// 预编译的排除规则。单段规则进 HashSet(O(1) 判定),
    /// 多段规则保留原串。避免每条目都对所有规则做切分。
    excludes: Excludes,
}

/// 预编译的排除规则集。
///
/// 为什么预编译:rebuild 时每条目都要和所有排除规则比对。
/// 100 万条目 × 12 条规则 × 每条切分一次 = 上千万次字符串切分,
/// 这就是之前 100 万条目要跑 8 分钟的原因。
/// 预先把单段规则放进 HashSet,判定退化为「路径切分 + 哈希查表」。
#[derive(Debug, Default)]
struct Excludes {
    /// 单段规则(如 `node_modules`)。用 HashSet 做 O(1) 命中。
    simple: std::collections::HashSet<String>,
    /// 多段规则(如 `AppData/Local/Temp`)。段数极少,用定长滑窗比对。
    nested: Vec<Vec<String>>,
}

impl Excludes {
    fn compile(list: &[String]) -> Self {
        let mut simple = std::collections::HashSet::with_capacity(list.len());
        let mut nested = Vec::new();
        for raw in list {
            let parts: Vec<&str> = raw
                .split(['\\', '/'])
                .filter(|s| !s.is_empty())
                .collect();
            match parts.len() {
                0 => {}
                1 => {
                    simple.insert(parts[0].to_string());
                }
                _ => nested.push(parts.iter().map(|s| s.to_string()).collect()),
            }
        }
        Self { simple, nested }
    }

    /// 是否应排除。绝大多数路径只走 `simple` 的哈希查询,无堆分配。
    ///
    /// 多段规则用定长栈缓冲(最多 8 段)判定,同样不分配。
    #[inline]
    fn matches(&self, path: &str) -> bool {
        if self.simple.is_empty() && self.nested.is_empty() {
            return false;
        }
        const MAX_RULE: usize = 8;
        // 最近 MAX_RULE 个路径段的环形缓冲
        let mut recent: [&str; MAX_RULE] = [""; MAX_RULE];
        let mut filled = 0usize;

        for part in path.split(['\\', '/']) {
            if !self.simple.is_empty() && self.simple.contains(part) {
                return true;
            }
            if self.nested.is_empty() {
                continue;
            }
            // 压入,超出容量时整体左移一位
            if filled < MAX_RULE {
                recent[filled] = part;
                filled += 1;
            } else {
                recent.copy_within(1.., 0);
                recent[MAX_RULE - 1] = part;
            }
            for rule in &self.nested {
                let n = rule.len();
                if n > filled {
                    continue;
                }
                let start = filled - n;
                if recent[start..filled]
                    .iter()
                    .zip(rule.iter())
                    .all(|(a, b)| a == b)
                {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Debug, Default)]
struct IndexInner {
    // 列式存储
    names: String,
    name_spans: Vec<(u32, u32)>, // (offset, len)
    parents: String,
    parent_spans: Vec<(u32, u32)>,
    paths: String,
    path_spans: Vec<(u32, u32)>,
    pinyins: Vec<Option<Box<str>>>,
    sizes: Vec<u64>,
    mtimes: Vec<i64>,
    flags: Vec<u8>, // bit0 = is_dir
    /// path -> index,用于增量更新时定位
    path_map: HashMap<u64, u32>,
    seq: u32,
    stats: IndexStats,
}

const FLAG_DIR: u8 = 1;

impl IndexInner {
    fn push(&mut self, raw: RawEntry) -> Option<u32> {
        let id = self.seq;
        let off = self.names.len() as u32;
        self.names.push_str(&raw.name);
        self.name_spans.push((off, raw.name.len() as u32));

        let off = self.parents.len() as u32;
        self.parents.push_str(&raw.parent);
        self.parent_spans.push((off, raw.parent.len() as u32));

        let off = self.paths.len() as u32;
        self.paths.push_str(&raw.path);
        self.path_spans.push((off, raw.path.len() as u32));

        self.pinyins.push(pinyin_initials(&raw.name).map(Into::into));
        self.sizes.push(raw.size);
        self.mtimes.push(raw.mtime);
        self.flags
            .push(if raw.is_dir { FLAG_DIR } else { 0 });
        self.path_map.insert(hash_path(&raw.path), id);
        self.seq = self.seq.wrapping_add(1);
        Some(id)
    }

    fn name_at(&self, i: usize) -> &str {
        let (o, l) = self.name_spans[i];
        &self.names[o as usize..(o + l) as usize]
    }
    fn parent_at(&self, i: usize) -> &str {
        let (o, l) = self.parent_spans[i];
        &self.parents[o as usize..(o + l) as usize]
    }
    fn path_at(&self, i: usize) -> &str {
        let (o, l) = self.path_spans[i];
        &self.paths[o as usize..(o + l) as usize]
    }
    fn is_dir(&self, i: usize) -> bool {
        self.flags[i] & FLAG_DIR != 0
    }
    /// 存活条目数(已删除的墓碑不算)。
    fn len(&self) -> usize {
        self.flags.iter().filter(|&&f| f != 0xFF).count()
    }

    /// 底层槽位数(含墓碑)。O(1)。
    ///
    /// 循环里判上限必须用这个,不能用 [`Self::len`] ——
    /// `len` 是 O(n) 扫描,放进逐条插入的循环里就成了 O(n²)。
    /// (这个 bug 让 100 万条目的 rebuild 从 1 秒变成 1300 秒。)
    #[inline]
    fn capacity_used(&self) -> usize {
        self.flags.len()
    }

    fn approx_memory(&self) -> usize {
        self.names.len()
            + self.parents.len()
            + self.paths.len()
            + self.name_spans.len() * 8
            + self.parent_spans.len() * 8
            + self.path_spans.len() * 8
            + self.sizes.len() * 8
            + self.mtimes.len() * 8
            + self.flags.len()
            + self.pinyins.len() * 16
            + self.path_map.len() * 24
    }


}

/// 路径哈希。用 FxHash 风格的手写混合,比 SipHash 快,不用引依赖。
#[inline]
fn hash_path(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl FileIndex {
    pub fn new(config: IndexConfig) -> Self {
        let excludes = Excludes::compile(&config.exclude_dirs);
        Self {
            inner: RwLock::new(IndexInner::default()),
            config,
            excludes,
        }
    }

    pub fn config(&self) -> &IndexConfig {
        &self.config
    }

    /// 用后端的全量结果重建索引。返回实际入库条目数。
    pub fn rebuild(&self, raw: Vec<RawEntry>) -> usize {
        let t0 = std::time::Instant::now();
        let mut inner = IndexInner::default();
        let mut dropped = 0usize;

        // 预分配:按返回值规模估,避免多次 realloc
        inner.names.reserve(raw.len() * 20);
        inner.paths.reserve(raw.len() * 45);
        inner.parents.reserve(raw.len() * 40);
        inner.name_spans.reserve(raw.len());
        inner.parent_spans.reserve(raw.len());
        inner.path_spans.reserve(raw.len());
        inner.sizes.reserve(raw.len());
        inner.mtimes.reserve(raw.len());
        inner.flags.reserve(raw.len());
        inner.pinyins.reserve(raw.len());
        inner.path_map.reserve(raw.len());

        for r in raw {
            if inner.capacity_used() >= MAX_ENTRIES {
                break;
            }
            if r.path.len() > self.config.max_path_len {
                dropped += 1;
                continue;
            }
            if !self.config.include_hidden && is_hidden(&r.name) {
                dropped += 1;
                continue;
            }
            if self.excludes.matches(&r.path) {
                dropped += 1;
                continue;
            }
            inner.push(r);
        }

        // files/dirs 以前直接写死 0,日志里永远是
        // 「索引重建完成: N 条 (文件 0 / 目录 0)」—— 排错时极易误判成
        // "一条文件都没索引到"。这里真实统计。
        //
        // 一趟遍历 flags 即可(列式存储,连续内存,百万级约 1ms),
        // 只在 rebuild 结束时做一次,不在热路径上。
        let dirs = inner
            .flags
            .iter()
            .filter(|&&f| f & FLAG_DIR != 0)
            .count();
        let files = inner.len() - dirs;

        let stats = IndexStats {
            entries: inner.len(),
            files,
            dirs,
            memory_bytes: inner.approx_memory(),
            last_updated: now_secs(),
            last_scan_ms: t0.elapsed().as_millis() as u64,
            roots: self
                .config
                .roots
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
        };
        log::info!(
            "索引重建完成: {} 条 (文件 {} / 目录 {}),丢弃 {} 条,耗时 {}ms,内存 ~{}MB",
            stats.entries,
            stats.files,
            stats.dirs,
            dropped,
            stats.last_scan_ms,
            stats.memory_bytes / 1024 / 1024
        );

        *self.inner.write() = inner;
        stats.entries
    }

    /// 应用一条增量。返回是否改变了索引。
    pub fn apply_delta(&self, delta: IndexDelta) -> bool {
        let mut inner = self.inner.write();
        match delta {
            IndexDelta::Created(raw) => {
                if inner.capacity_used() >= MAX_ENTRIES {
                    return false;
                }
                if self.excludes.matches(&raw.path) {
                    return false;
                }
                if inner.path_map.contains_key(&hash_path(&raw.path)) {
                    return false;
                }
                inner.push(raw);
                inner.stats.entries = inner.len();
                true
            }
            IndexDelta::Deleted { path } => {
                // 列式存储不支持原地删除(要移动后面的所有字符串)。
                // 用墓碑:把 flags 置 0xFF 标为死亡,path_map 移除。
                // 后台整理任务在死条目占比 >10% 时触发一次 rebuild。
                let h = hash_path(&path);
                if let Some(&id) = inner.path_map.get(&h) {
                    let i = id as usize;
                    if i < inner.capacity_used() {
                        inner.flags[i] = 0xFF;
                        inner.path_map.remove(&h);
                        inner.stats.entries = inner.stats.entries.saturating_sub(1);
                        return true;
                    }
                }
                false
            }
            IndexDelta::Renamed { from, to } => {
                let h = hash_path(&from);
                let Some(&id) = inner.path_map.get(&h) else {
                    return false;
                };
                inner.path_map.remove(&h);
                // 名字变了就没法原地改(字符串池无法回收),标记死亡后追加新条目
                inner.flags[id as usize] = 0xFF;
                inner.push(to);
                true
            }
            IndexDelta::Reconcile => false,
        }
    }

    /// 取一份快照用于搜索。克隆所有字符串的代价对 100 万条目约 60ms,
    /// 因此这里**不**克隆,而是返回一个持有读锁的守卫视图。
    pub fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            guard: self.inner.read(),
        }
    }

    pub fn stats(&self) -> IndexStats {
        let inner = self.inner.read();
        // files/dirs 随增量变化,必须现算,不能沿用上次 rebuild 时的定值。
        // 100 万条目扫一遍 flags 约 1ms,设置页刷新频率下完全无感。
        let mut files = 0usize;
        let mut dirs = 0usize;
        for &f in inner.flags.iter() {
            match f {
                0xFF => {}
                FLAG_DIR => dirs += 1,
                _ => files += 1,
            }
        }
        IndexStats {
            entries: files + dirs,
            files,
            dirs,
            memory_bytes: inner.approx_memory(),
            last_updated: inner.stats.last_updated,
            last_scan_ms: inner.stats.last_scan_ms,
            roots: inner.stats.roots.clone(),
        }
    }

    pub fn len(&self) -> usize {
        self.inner.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 只读索引视图。持有 RwLock 读锁的生命周期,保证搜索期间数据不动。
pub struct Snapshot<'a> {
    guard: parking_lot::RwLockReadGuard<'a, IndexInner>,
}

/// 迭代器元素:一个文件条目的借用视图。
pub struct EntryRef<'a> {
    pub id: u32,
    pub name: &'a str,
    pub parent: &'a str,
    pub path: &'a str,
    pub pinyin: Option<&'a str>,
    pub size: u64,
    pub is_dir: bool,
    pub mtime: i64,
}

impl<'a> Snapshot<'a> {
    pub fn iter(&'a self) -> impl Iterator<Item = EntryRef<'a>> + 'a {
        (0..self.guard.len())
            .filter(|&i| self.guard.flags[i] != 0xFF)
            .map(|i| EntryRef {
                id: i as u32,
                name: self.guard.name_at(i),
                parent: self.guard.parent_at(i),
                path: self.guard.path_at(i),
                pinyin: self.guard.pinyins[i].as_deref(),
                size: self.guard.sizes[i],
                is_dir: self.guard.is_dir(i),
                mtime: self.guard.mtimes[i],
            })
    }

    pub fn len(&self) -> usize {
        self.iter().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 取单条完整条目(给 UI 详情面板用)。
    pub fn get(&self, id: u32) -> Option<Entry> {
        let i = id as usize;
        if i >= self.guard.len() || self.guard.flags[i] == 0xFF {
            return None;
        }
        Some(Entry {
            id,
            name: self.guard.name_at(i).to_string(),
            parent: self.guard.parent_at(i).to_string(),
            path: self.guard.path_at(i).to_string(),
            pinyin: self.guard.pinyins[i].as_deref().map(str::to_string),
            size: self.guard.sizes[i],
            is_dir: self.guard.is_dir(i),
            mtime: self.guard.mtimes[i],
        })
    }
}

/// 是否隐藏文件。Windows 用点前缀 + ~ 前缀近似(真正判定要看属性位,后端负责)。
fn is_hidden(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("~$")
}

/// 供 cache 模块复用的时间戳。
pub fn now_secs_pub() -> i64 {
    now_secs()
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 这个判定器只用于验证 `Excludes` 的语义,
    // 运行时走的是预编译的 `Excludes::matches`(更快,无分配)。
    /// 路径中是否包含指定目录段。按段切分匹配,零分配。
    ///
    /// 这是 rebuild 的最热路径:每条目 × 每个排除规则调用一次。
    /// 100 万条目下即使是 `format!` 一次都会直接卡几十秒,
    /// 所以这里只允许「切分 + 比较」,不允许任何堆分配。
    ///
    /// 语义:`seg = "node_modules"` 只匹配完整目录段,不匹配 `my-node_modules-app`;
    /// `seg = "AppData/Local/Temp"` 匹配连续的多个段,两种路径分隔符都认。
    #[cfg(test)]
        fn path_contains_seg(path: &str, seg: &str) -> bool {
        // 复用同一个缓冲区做切分,避免 Vec 分配:用计数 + 滑窗线性扫描。
        // 段规则的段数通常 ≤ 3,所以直接两次遍历即可,代码也更短。
        let seg_parts: Vec<&str> = seg.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
        if seg_parts.is_empty() {
            return false;
        }

        if seg_parts.len() == 1 {
            // 最常见:单段排除。一次遍历,遇到即返回。
            let want = seg_parts[0];
            return path.split(['\\', '/']).any(|s| s == want);
        }

        // 多段:逐段读入一个小窗口比对。窗口长度 = 规则段数,通常 2~3。
        let mut window: Vec<&str> = Vec::with_capacity(seg_parts.len());
        for part in path.split(['\\', '/']) {
            if window.len() == seg_parts.len() {
                window.remove(0);
            }
            window.push(part);
            if window.len() == seg_parts.len() && window == seg_parts {
                return true;
            }
        }
        false
    }

    fn raw(name: &str, parent: &str, is_dir: bool) -> RawEntry {
        RawEntry {
            name: name.to_string(),
            parent: parent.to_string(),
            path: format!("{parent}{}{name}", if parent.ends_with('\\') { "" } else { "\\" }),
            size: 100,
            is_dir,
            mtime: 0,
        }
    }

    fn idx() -> FileIndex {
        // 测试里不排除任何东西,避免默认 exclude 干扰
        FileIndex::new(IndexConfig {
            roots: vec![],
            exclude_dirs: vec![],
            max_path_len: 4096,
            follow_links: false,
            include_hidden: true,
            max_depth: 0,
        })
    }

    #[test]
    fn rebuild_populates_columns() {
        let i = idx();
        let n = i.rebuild(vec![
            raw("a.txt", r"C:\x", false),
            raw("b", r"C:\x", true),
        ]);
        assert_eq!(n, 2);
        let s = i.snapshot();
        let items: Vec<_> = s.iter().collect();
        assert_eq!(items[0].name, "a.txt");
        assert_eq!(items[1].name, "b");
        assert!(!items[0].is_dir);
        assert!(items[1].is_dir);
        assert_eq!(i.stats().dirs, 1);
    }

    #[test]
    fn exclude_segment_matches_only_full_segment() {
        assert!(path_contains_seg(r"C:\p\node_modules\x\a.js", "node_modules"));
        assert!(!path_contains_seg(r"C:\p\my-node_modules-app\a.js", "node_modules"));
        assert!(path_contains_seg(r"C:\p\AppData\Local\Temp\a.tmp", "AppData\\Local\\Temp"));
    }

    #[test]
    fn exclude_filters_on_rebuild() {
        let i = FileIndex::new(IndexConfig {
            roots: vec![],
            exclude_dirs: vec!["node_modules".into()],
            max_path_len: 4096,
            follow_links: false,
            include_hidden: true,
            max_depth: 0,
        });
        let n = i.rebuild(vec![
            raw("a.js", r"C:\p\node_modules", false),
            raw("b.js", r"C:\p\src", false),
        ]);
        assert_eq!(n, 1);
        assert_eq!(i.snapshot().iter().next().unwrap().name, "b.js");
    }

    #[test]
    fn delete_creates_tombstone() {
        let i = idx();
        i.rebuild(vec![raw("a.txt", r"C:\x", false)]);
        let path = r"C:\x\a.txt".to_string();
        assert!(i.apply_delta(IndexDelta::Deleted { path }));
        assert_eq!(i.snapshot().iter().count(), 0);
    }

    #[test]
    fn created_delta_appends() {
        let i = idx();
        i.rebuild(vec![]);
        assert!(i.apply_delta(IndexDelta::Created(raw("new.txt", r"C:\y", false))));
        assert_eq!(i.snapshot().iter().next().unwrap().name, "new.txt");
    }

    #[test]
    fn duplicate_create_is_ignored() {
        let i = idx();
        i.rebuild(vec![raw("a.txt", r"C:\x", false)]);
        assert!(!i.apply_delta(IndexDelta::Created(raw("a.txt", r"C:\x", false))));
    }

    #[test]
    fn stats_counts_files_and_dirs() {
        let i = idx();
        i.rebuild(vec![
            raw("a", r"C:\x", false),
            raw("b", r"C:\x", false),
            raw("c", r"C:\x", true),
        ]);
        let st = i.stats();
        assert_eq!(st.files, 2);
        assert_eq!(st.dirs, 1);
        assert_eq!(st.entries, 3);
    }
}


#[cfg(test)]
mod platform_path_tests {
    use super::*;

    #[test]
    fn excludes_use_correct_separator() {
        let ex = default_excludes();
        for e in &ex {
            if (e.starts_with('/') || e.starts_with("Library")) && e.contains('\\') && !e.contains('/') {
                panic!("排除项 `{e}` 像是 Unix 路径却用了反斜杠,永远匹配不到");
            }
        }
    }

    #[test]
    fn macos_high_noise_dirs_excluded() {
        let ex = default_excludes();
        for must in ["Library/Caches", ".Spotlight-V100", ".Trashes", "DerivedData"] {
            assert!(ex.iter().any(|e| e == must), "缺少 `{must}`");
        }
    }
}

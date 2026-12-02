// 两个窗口共用的纯函数。无副作用、无 DOM 依赖,可以直接单测。

/** HTML 转义。文件名可能含 `<script>`,必须转。 */
export function esc(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  }[c]));
}

/**
 * 按 spans 生成带 <mark> 的 HTML。
 *
 * spans 的 start/len 按 **char** 计(后端用 char index),
 * 所以必须先 Array.from 拆成字符数组,不能按 UTF-16 code unit 切,
 * 否则 emoji 与部分中文会被切成半个代理对。
 */
export function highlight(text, spans) {
  if (!spans || spans.length === 0) return esc(text);
  const chars = Array.from(text);
  let out = "";
  let cursor = 0;
  for (const { start, len } of spans) {
    if (start < cursor) continue; // 防御重叠
    if (start > chars.length) break;
    out += esc(chars.slice(cursor, start).join(""));
    const end = Math.min(start + len, chars.length);
    out += "<mark>" + esc(chars.slice(start, end).join("")) + "</mark>";
    cursor = end;
  }
  out += esc(chars.slice(cursor).join(""));
  return out;
}

/** 人类可读的文件大小。 */
export function humanSize(bytes) {
  if (!bytes) return "";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let n = bytes;
  while (n >= 1024 && i < u.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n < 10 && i > 0 ? n.toFixed(1) : Math.round(n)} ${u[i]}`;
}

/** 千分位数字。 */
export function num(n) {
  return Number(n || 0).toLocaleString("en-US");
}

/**
 * 按扩展名给出图标样式类与显示文字。
 *
 * 为什么在前端算:后端 `Ranked` 已有 `title`,扩展名可以零成本推导,
 * 不必为纯展示需求扩张 IPC 协议。文件名解析是纯函数,好测。
 *
 * 返回 `{ cls, text }`:
 * - `cls` 用于 CSS 上色(见 style.css 的 .glyph.ext-*)
 * - `text` 是短标记,避免依赖字体图标(离线环境不能用 iconfont)
 */
export function fileIcon(title, isDir) {
  // `.app` 在文件系统里是**目录**(bundle),但用户认知里它是"应用",
  // 不是"文件夹"。如果直接按 isDir 走,所有应用都会显示 ▸ 文件夹符号,
  // 而且后端 `NSWorkspace.iconForFile:` 返回的是那个灰色通用文件夹图标
  // —— 用户看到的就是"图标没显示",实际是"显示了错的图标"。
  //
  // 所以先判 .app,再判目录。Windows 的 .exe 不受影响(不是目录)。
  const lower = title.toLowerCase();
  const isAppBundle = lower.endsWith(".app");

  if (isDir && !isAppBundle) return { cls: "dir", text: "▸" };

  // 取最后一个点之后的部分;没有点或点是首字符(如 .gitignore)时视为无扩展名
  const dot = title.lastIndexOf(".");
  const ext = dot > 0 ? title.slice(dot + 1).toLowerCase() : "";

  const groups = {
    // 代码
    code: [
      "rs", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "go", "java", "kt",
      "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "m", "mm",
      "lua", "sh", "bash", "zsh", "ps1", "bat", "cmd", "vue", "svelte",
    ],
    // 配置 / 数据
    conf: [
      "json", "yaml", "yml", "toml", "ini", "cfg", "conf", "xml", "env",
      "lock", "sql", "csv", "tsv",
    ],
    // 文档
    doc: ["md", "markdown", "txt", "rst", "log", "pdf", "doc", "docx"],
    // 表格 / 演示
    sheet: ["xls", "xlsx", "xlsm", "ppt", "pptx", "ods", "odp"],
    // 图片
    image: [
      "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff",
      "psd", "ai", "heic",
    ],
    // 音视频
    media: ["mp4", "mov", "avi", "mkv", "webm", "mp3", "wav", "flac", "aac", "m4a"],
    // 压缩包 / 可执行
    archive: ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"],
    exe: ["exe", "msi", "dll", "sys", "app", "deb", "rpm", "apk"],
  };

  // 类别标记优先用固定缩写,而不是"扩展名前两字母"。
  //
  // 后者会产出 ln / to / pn / xl / zi 这种半截词,
  // 在 11px 字号下既难认也不好听。固定标让同一类文件长得一致,
  // 用户记住的是"蓝色 = 代码"而不是逐个数扩展名。
  const MARKS = {
    code: "{}",
    conf: "≡",
    doc: "¶",
    sheet: "▦",
    image: "▣",
    media: "▶",
    archive: "□",
    exe: "◆",
  };

  for (const [cls, exts] of Object.entries(groups)) {
    if (exts.includes(ext)) {
      return { cls, text: MARKS[cls] || "·" };
    }
  }

  if (ext) {
    // 未分类但有扩展名:用大写缩写,比小写好认
    return { cls: "file", text: ext.slice(0, 2).toUpperCase() };
  }
  return { cls: "file", text: "·" };
}

export const SOURCE_BADGE = {
  file: "",
  app: "APP",
  plugin: "PLUG",
  calc: "",
  clipboard: "CLIP",
  instant: "=",
};

export const ACTION_LABEL = {
  home: "行首(Home)",
  end: "行尾(End)",
  left: "← 左移一字符",
  right: "→ 右移一字符",
  up: "↑ 上移一行",
  down: "↓ 下移一行",
  pageup: "Page Up",
  pagedown: "Page Down",
  word_left: "← 按词左移(Ctrl+←)",
  word_right: "→ 按词右移(Ctrl+→)",
  delete: "删除字符(Delete)",
  delete_line: "删除整行(Home→Shift+End→Delete)",
  "window_half_left": "窗口左半屏",
  right: "→ 右方向键",
  up: "↑ 上方向键",
  down: "↓ 下方向键",
  home: "Home",
  end: "End",
  pageup: "Page Up",
  pagedown: "Page Down",
  delete: "Delete",
  paste_plain: "粘贴纯文本",
  show_launcher: "唤出搜索框",
  window_half_left: "窗口左半屏",
  window_half_right: "窗口右半屏",
  window_maximize: "窗口最大化",
  window_center: "窗口居中",
  noop: "无操作",
};

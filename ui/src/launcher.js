// 启动器窗口逻辑。
//
// 关键设计:
// - 搜索请求带序号,旧响应到达时丢弃(经典竞态)。
// - 索引未就绪时不发查询,只显示状态,避免用户在建立索引期间
//   反复输入导致队列堆积、界面「卡住」。
// - 所有 invoke 都包在 try/catch 里,单点失败不能让界面僵死。

import { esc, highlight, humanSize, num, SOURCE_BADGE, fileIcon } from "./util.js";

// Tauri 桥接兜底。
//
// 顶层直接写 `const { invoke } = window.__TAURI__.core` 是危险写法:
// 只要桥接晚到一步(或页面被放到浏览器里打开),整个模块在求值阶段就抛错,
// 结果是**界面完全空白**,连空态提示都不渲染 —— 用户看到的就是「卡住了」。
// 这里退化成一个永不 resolve 的 Promise,让 UI 骨架先出来,
// 真正的错误由各调用点的 try/catch 记录。
const tauriCore = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;

const invoke = (cmd, args) => {
  if (!tauriCore) {
    return Promise.reject(new Error("Tauri 桥接不可用(页面可能不在应用内打开)"));
  }
  return tauriCore.invoke(cmd, args);
};

const listen = (name, cb) => {
  if (!tauriEvent) return Promise.resolve(() => {});
  return tauriEvent.listen(name, cb);
};

const DEBOUNCE_MS = 25;

const state = {
  query: "",
  results: [],
  selected: 0,
  seq: 0,
  timer: null,
  indexReady: false,
  searching: false,
  pointerOnList: false,
};

const el = {
  q: document.getElementById("q"),
  results: document.getElementById("results"),
  status: document.getElementById("status"),
  timing: document.getElementById("timing"),
  hint: document.getElementById("hint"),
  backend: document.getElementById("backend"),
};

/* ---------------- 渲染 ---------------- */

function setStatus(text, busy = false) {
  el.status.textContent = text;
  el.status.classList.toggle("busy", busy);
}

function renderEmpty() {
  const q = state.query.trim();

  if (!state.indexReady) {
    el.results.innerHTML = `<li class="empty">正在建立索引…<br /><span style="font-size:12px;opacity:.7">首次启动需要遍历磁盘,之后会快很多</span></li>`;
    return;
  }

  if (!q) {
    el.results.innerHTML = `<li class="empty">
        输入文件名、路径片段或拼音首字母开始搜索<br />
        试试 <code>npm</code> · <code>wx</code>(微信)· <code>src/main</code>
      </li>`;
    return;
  }

  el.results.innerHTML = `<li class="empty">没有匹配 “${esc(q)}” 的结果<br /><span style="font-size:12px;opacity:.7">该文件可能在排除目录中</span></li>`;
}

function render() {
  if (state.results.length === 0) {
    renderEmpty();
    return;
  }

  const frag = document.createDocumentFragment();
  state.results.forEach((r, i) => {
    const li = document.createElement("li");
    li.className = "row" + (r.is_dir ? " dir" : "") + (i === state.selected ? " sel" : "");
    li.setAttribute("role", "option");
    li.dataset.idx = String(i);
    if (r.kind) li.dataset.kind = r.kind;
    if (r.calcError) li.classList.add("calc-error");

    const badge = SOURCE_BADGE[r.source] || "";
    const size = humanSize(r.size);

    // 计算器用 "=" 图标,插件用插件名首字,文件走 Shell 提取
    let icon;
    if (r.kind === "calc") {
      icon = { cls: r.calcError ? "exe" : "calc", text: r.calcError ? "!" : "=" };
    } else if (r.kind === "plugin" || r.kind === "clipboard") {
      icon = { cls: "plugin", text: r.kind === "clipboard" ? "C" : "P" };
    } else {
      icon = fileIcon(r.title, r.is_dir);
    }
    // 计算/插件结果没有真实文件图标,不要发起 Shell 提取
    const iconPath = r.kind === "calc" || r.kind === "plugin" || r.kind === "clipboard" ? "" : r.path;

    // 图标走真实 Shell 提取(图片/视频是内容缩略图),
    // 拿不到时回落到几何符号。
    //
    // 为什么用 <img> 而不是 background-image:后者无法做
    // "加载失败就显示占位符"的降级,得先探测再设背景。
    li.innerHTML = `
      <span class="glyph ext-${icon.cls}"${iconPath ? ` data-path="${esc(iconPath)}"` : ""} data-dir="${r.is_dir ? 1 : 0}">${esc(icon.text)}</span>
      <span class="body">
        <span class="title">${highlight(r.title, r.spans)}</span>
        <span class="sub">${esc(r.subtitle)}</span>
      </span>
      ${badge ? `<span class="badge">${esc(badge)}</span>` : ""}
      ${size ? `<span class="badge">${esc(size)}</span>` : ""}
    `;

    li.addEventListener("click", () => {
      state.selected = i;
      paintSelection();
      openSelected(false);
    });
    li.addEventListener("mousemove", () => {
      if (state.selected !== i) {
        state.selected = i;
        paintSelection();
      }
    });

    frag.appendChild(li);
  });

  el.results.replaceChildren(frag);

  // 图标异步装填,不阻塞列表渲染。
  //
  // 注意必须从 `el.results` 查,不能从 `frag` 查:
  // `replaceChildren(frag)` 会把 fragment 的子节点**移入** DOM,
  // 之后 fragment 就空了,`frag.querySelectorAll(...)` 返回空列表,
  // 图标一个都不会加载(踩过)。
  loadIcons(el.results.querySelectorAll(".glyph[data-path]"));
}

/** 只切 class,不重建 DOM(避免 mousemove 闪烁)。 */
function paintSelection() {
  const rows = el.results.querySelectorAll(".row");
  rows.forEach((row, i) => row.classList.toggle("sel", i === state.selected));
  const sel = el.results.querySelector(".row.sel");
  if (sel) sel.scrollIntoView({ block: "nearest" });
}

/* ---------------- 搜索 ---------------- */

async function runSearch() {
  const q = state.query;

  if (!state.indexReady) {
    state.results = [];
    render();
    return;
  }

  if (!q.trim()) {
    state.results = [];
    render();
    el.timing.textContent = "";
    return;
  }

  const seq = ++state.seq;
  state.searching = true;

  // ---- 三条路并行 ----
  //
  // 1. 文件搜索    —— 本地索引,快(<20ms)
  // 2. 计算器      —— 纯本地,更快,但只在"看起来是算式"时命中
  // 3. Wox 插件    —— 子进程,慢(100~3000ms),有触发词才跑
  //
  // 不让插件拖慢文件搜索:插件结果**先不参与渲染**,
  // 等它回来再追加。否则用户每次输入都要等子进程。
  // 插件查询必须用独立的长去抖,不能跟文件搜索的 25ms 共用。
  //
  // 文件搜索是本地内存查表,25ms 能保证"跟手";插件是**起子进程**,
  // 而且联网插件(有道、GitHub)有严格配额。用同一个 25ms,
  // 敲 `ydt 你好世界` 会打出 6 个请求,直接撞限流。
  // 实测有道配额约 0.6 次/秒,连发必然 411。
  //
  // 400ms:用户停顿才查。打字过程中不请求,结果不会闪来闪去;
  // 停下来后一次到位,体验反而更好。
  const pluginTask = debouncedPluginQuery(q);

  try {
    const resp = await invoke("search", { query: q });
    // 丢弃过期响应:用户已经继续输入了
    if (seq !== state.seq) return;

    let results = resp.results || [];

    // 计算器置顶。用户输入 `1+2` 时最想看到的就是结果,
    // 排在文件后面毫无意义。
    const calc = await tryCalc(q);
    if (seq !== state.seq) return;
    if (calc) {
      results = [calc, ...results];
    }

    state.results = results;
    state.selected = 0;
    render();
    el.timing.textContent = results.length
      ? `${results.length} 项 · ${(resp.elapsed_us / 1000).toFixed(1)} ms`
      : "";

    // 插件结果后到,到了就追加
    pluginTask.then((pluginResults) => {
      if (seq !== state.seq || !pluginResults.length) return;
      state.results = [...pluginResults, ...state.results];
      state.selected = 0;
      render();
    });
  } catch (e) {
    if (seq !== state.seq) return;
    state.results = [];
    renderEmpty();
    setStatus(`搜索出错:${e}`);
  } finally {
    if (seq === state.seq) state.searching = false;
  }
}

function scheduleSearch() {
  clearTimeout(state.timer);
  state.timer = setTimeout(runSearch, DEBOUNCE_MS);
}

/* ---------------- 计算器 ---------------- */

/**
 * 尝试把输入当算式求值。
 *
 * 返回一条与搜索结果同构的条目,或 `null`(不是算式)。
 *
 * 为什么走后端而不是在 JS 里算:表达式解析要处理全角符号、
 * 中文单位、百分号歧义,这些逻辑放在 Rust 里能写测试。
 * 而且两边算同一个式子结果必须一致,只能有一处实现。
 */
async function tryCalc(q) {
  try {
    const r = await invoke("calculate", { expr: q });
    if (!r) return null;

    if (r.error) {
      return {
        kind: "calc",
        title: "算式有误",
        subtitle: r.error,
        path: "",
        is_dir: false,
        source: "calc",
        calcError: true,
      };
    }
    return {
      kind: "calc",
      title: r.display,
      subtitle: `${q.trim()} = ${r.display}`,
      path: "",
      is_dir: false,
      source: "calc",
      // 展示用 display(带千分位),复制用 copyValue(纯数字)。
      //
      // 粘 `1,024` 到 Excel 会被当文本,求和时直接跳过。
      // 后端已经算好纯数字版本,这里直接用。
      calcValue: r.copy_value || r.display,
      calcDisplay: r.display,
    };
  } catch {
    return null;
  }
}

/* ---------------- Wox 插件 ---------------- */

/**
 * 判断输入是否命中插件触发词,命中就查。
 *
 * 返回 `Promise<PluginResult[]>`,永不 reject ——
 * 插件失败不该让搜索报错。
 */
/**
 * 插件查询的独立去抖。
 *
 * 文件搜索用 25ms 是为了"跟手",但插件是**起子进程**,而且
 * 联网插件有配额限制。用同一个 25ms 会让 `ydt 你好世界`
 * 打出 6 个请求,直接撞限流。
 *
 * 这里用 400ms:用户停下来才查。打字过程中不请求,
 * 结果不会闪;停下来后一次到位。
 *
 * ## 为什么用 seq 而不是简单的 clearTimeout
 *
 * `clearTimeout` 只能取消"还没触发"的定时器。一旦定时器已经
 * 触发、`invoke` 已经在路上,就取消不掉了。这时如果用户又输
 * 了字,旧请求的结果会晚到并覆盖新结果 —— 表现为"结果闪回去"。
 *
 * 所以额外用 pluginSeq:每次调度自增,回调里比对,不一致就
 * 丢弃。双重保险。
 */
const PLUGIN_DEBOUNCE_MS = 400;
let pluginTimer = null;
let pluginSeq = 0;

function debouncedPluginQuery(q) {
  const mySeq = ++pluginSeq;
  return new Promise((resolve) => {
    clearTimeout(pluginTimer);
    pluginTimer = setTimeout(() => {
      // 期间用户又输入了:这个承诺已经过时,直接返回空
      if (mySeq !== pluginSeq) {
        resolve([]);
        return;
      }
      resolvePluginTrigger(q)
        .then((r) => resolve(mySeq === pluginSeq ? r : []))
        .catch(() => resolve([]));
    }, PLUGIN_DEBOUNCE_MS);
  });
}

async function resolvePluginTrigger(q) {
  let trig;
  try {
    trig = await invoke("resolve_trigger_query", { query: q });
  } catch {
    return [];
  }
  if (!trig) return [];

  try {
    const items = await invoke("query_plugin", {
      trigger: trig.trigger,
      keyword: trig.rest,
    });
    return (items || []).map((it) => ({
      kind: "plugin",
      title: it.title,
      subtitle: it.subtitle || it.plugin,
      path: "",
      is_dir: false,
      source: "plugin",
      plugin: it.plugin,
      pluginAction: it.action,
      // 后端算好的"回车该复制的文本"。None 表示这条不值得复制
      // (错误提示、操作项)。
      copyText: it.copy_text || "",
    }));
  } catch {
    return [];
  }
}

/* ---------------- 真实图标 ---------------- */

/**
 * 已请求成功(或正在请求)的路径。避免同一行重渲染时重复调用后端。
 * key 是 `路径|尺寸`,因为同一文件在小/大列表里可能要不同尺寸。
 *
 * ## 为什么要设上限
 *
 * 这是个长期存活的 Set。用户一天搜几百次、每次几十条结果,
 * 一小时就能攒上万条 —— 而且永远不释放。虽然每条只是一个
 * 短字符串,但持续跑几天会累积到肉眼可见的内存占用。
 *
 * 超过上限时整体清空(而不是淘汰最旧的):图标是纯缓存,
 * 清掉最多让下一轮重新提取一次,几十毫秒的事。
 * 用 LRU 维护成本比收益高。
 */
const iconRequested = new Set();
const ICON_CACHE_LIMIT = 3000;

function rememberIconRequest(key) {
  if (iconRequested.size >= ICON_CACHE_LIMIT) {
    iconRequested.clear();
  }
  iconRequested.add(key);
}

/**
 * 为可见的行装载真实图标。
 *
 * ## 为什么不在渲染时直接 await
 *
 * 一次搜索 30 条结果,每条都要 Shell 提取(图片还要解码)。
 * 串行 await 会让列表出现明显停顿;并发 30 个又会瞬间打满 CPU。
 * 所以这里只发起请求,不阻塞渲染 —— 先显示占位符,图标到了替换上去。
 *
 * ## 尺寸
 *
 * 请求 32px。UI 里图标是 28px,请求 32 能覆盖高 DPI
 * (2 倍屏需要 56,但 32 已经足够清晰,再大提取耗时翻倍)。
 */
function loadIcons(rows) {
  for (const span of rows) {
    const path = span.dataset.path;
    if (!path) continue;

    const key = `${path}|32`;
    if (iconRequested.has(key)) continue;
    rememberIconRequest(key);

    invoke("file_icon", { path, size: 32 })
      .then((b64) => {
        if (!b64) {
          // 拿不到图标(比如缩略图服务临时失败)。
          //
          // 这里**必须**把它从缓存里移除,否则这条路径会被永久
          // 标记为"已请求过",下次搜索同一文件再也不会尝试 ——
          // 用户看到的就是"这次没图标,以后也永远没图标"。
          // 真实踩过:视频缩略图偶发抽帧失败后,那批文件
          // 在整个会话里都显示占位符,重启才恢复。
          iconRequested.delete(key);
          return;
        }
        const img = new Image();
        img.className = "glyph-img";
        img.alt = "";
        img.decoding = "async";
        img.onload = () => {
          span.textContent = "";
          span.appendChild(img);
          span.classList.add("has-icon");
        };
        // 解码失败也要能重试,否则占位符会永久卡住。
        //
        // 真实场景:后端返回了非 PNG 的字节(某些 Shell 扩展
        // 在特定文件类型上会返回 BMP 或空帧),解码失败。
        // 以前这里没有任何处理 —— 图片永远不会出现,也不会重试,
        // 控制台干净得像一切正常。
        img.onerror = () => {
          iconRequested.delete(key);
          console.warn("[OmniLaunch] 图标解码失败:", path);
        };
        img.src = `data:image/png;base64,${b64}`;
      })
      .catch((err) => {
        // 不能静默吞:之前这里没有任何输出,导致"图标不显示"
        // 完全无法排查 —— 用户只看到一个占位符,控制台干净得像没问题。
        iconRequested.delete(key);
        console.warn("[OmniLaunch] file_icon 失败:", path, err);
      });
  }
}

/**
 * 把文本截短,用于状态栏显示。
 *
 * 长译文直接塞进状态栏会把整行撑开,而且用户也不需要看完 ——
 * 完整内容已经在剪贴板里了。
 */
function clip(text, max = 24) {
  const t = (text || "").replace(/\s+/g, " ").trim();
  return t.length <= max ? t : t.slice(0, max) + "…";
}

/* ---------------- 动作 ---------------- */

async function openSelected(reveal) {
  const r = state.results[state.selected];
  if (!r) return;

  // 按结果类型分派。文件以外的类型没有 path,
  // 硬走 open_result 会打开当前目录 —— 用户会莫名其妙。
  if (r.kind === "calc") {
    if (r.calcError) return;
    // 复制结果到剪贴板,不关窗口(用户可能要连续算)
    try {
      // 剪贴板放纯数字(1024),状态栏显示带千分位的(1,024)。
      // 这样用户看着舒服,粘出去也能直接用。
      await navigator.clipboard.writeText(r.calcValue);
      setStatus(`已复制 ${r.calcDisplay || r.calcValue}`);
    } catch {
      setStatus("复制失败");
    }
    return;
  }

  if (r.kind === "clipboard") {
    try {
      await invoke("copy_clipboard_history", { text: r.clipboardText });
      setStatus("已复制剪贴板历史项");
    } catch (e) {
      setStatus(`复制失败:${e}`);
    }
    return;
  }

  if (r.kind === "plugin") {
    // 优先复制。翻译类插件的结果(译文)就是用户想要的东西,
    // 按回车直接进剪贴板 —— 不用再选中、Ctrl+C。
    //
    // 不关闭窗口:用户可能要接着复制下一句翻译。
    // (计算器结果也是这个逻辑)
    if (r.copyText) {
      try {
        await navigator.clipboard.writeText(r.copyText);
        setStatus(`已复制 ${clip(r.copyText)}`);
        return;
      } catch (e) {
        setStatus(`复制失败:${e}`);
        // 复制失败继续走插件动作(如果它自己会打开网页等)
      }
    }

    if (!r.pluginAction) return;
    try {
      await invoke("invoke_plugin", {
        plugin: r.plugin,
        method: r.pluginAction.method,
        parameters: r.pluginAction.parameters,
      });
      if (!r.pluginAction.dontHide) {
        await invoke("hide_launcher");
      }
    } catch (e) {
      setStatus(`插件动作失败:${e}`);
    }
    return;
  }

  // 普通文件
  try {
    if (reveal || r.is_dir) {
      await invoke("reveal_in_folder", { path: r.path });
    } else {
      await invoke("open_result", { path: r.path, isDir: r.is_dir });
    }
    await invoke("hide_launcher");
  } catch (e) {
    setStatus(`打开失败:${e}`);
  }
}

/* ---------------- 事件 ---------------- */

el.q.addEventListener("input", () => {
  state.query = el.q.value;
  const m = state.query.match(/^(\S+)\s/);
  if (m) {
    el.hint.textContent = m[1].toLowerCase();
    el.hint.classList.add("on");
  } else {
    el.hint.classList.remove("on");
  }
  scheduleSearch();
});

// keydown 只在 window 的**捕获阶段**注册一次。
//
// 曾经同时注册了 `window[capture]` 和 `document[bubble]`,导致同一次按键
// 触发两遍 handler:方向键一下跳两格、Enter 打开两次。
// 这是很容易漏掉的细节——两次注册看起来像"双保险",实际是双倍执行。
//
// 放在捕获阶段是必要的:焦点不在输入框时(比如刚拖动过窗口),
// 事件也需要先到这里。冒泡阶段到 window 时可能已经被别人消费掉。
window.addEventListener("keydown", onKeyDown, true);

/// 最近一次"动作类"按键(Enter/Tab)的时间戳,用于防抖。
let lastActionAt = 0;

function onKeyDown(e) {
  switch (e.key) {
    case "Escape":
      e.preventDefault();
      e.stopPropagation();
      // 双通道:Escape 是唯一的退出路径,不能只依赖一条链路。
      // 先调后端命令(它会 hide 窗口),失败时前端也不报错、静默继续。
      invoke("hide_launcher").catch((err) => {
        console.error("hide_launcher 失败:", err);
      });
      break;
    case "ArrowDown":
      e.preventDefault();
      e.stopPropagation();
      if (state.results.length) {
        // 边界不循环:从最后一项再按 ↓ 停在最后一项。
        // 循环会让"到底了"这件事不可感知,用户以为还有更多。
        state.selected = Math.min(state.selected + 1, state.results.length - 1);
        paintSelection();
      }
      break;
    case "ArrowUp":
      e.preventDefault();
      e.stopPropagation();
      if (state.results.length) {
        state.selected = Math.max(state.selected - 1, 0);
        paintSelection();
      }
      break;
    case "Enter":
      e.preventDefault();
      e.stopPropagation();
      // 防抖:按住 Enter 的键盘重复事件会连续触发打开,
      // 一瞬间弹出十几个文件。
      if (Date.now() - lastActionAt < 250) break;
      lastActionAt = Date.now();
      openSelected(false);
      break;
    case "Tab":
      e.preventDefault();
      e.stopPropagation();
      if (Date.now() - lastActionAt < 250) break;
      lastActionAt = Date.now();
      openSelected(true);
      break;
  }
}

/* ---------------- 后端事件 ---------------- */

listen("launcher:shown", () => {
  el.q.value = "";
  state.query = "";
  state.results = [];
  state.selected = 0;
  el.timing.textContent = "";
  el.hint.classList.remove("on");

  // 焦点要重试。窗口 show() 之后 WebView 内部焦点落地有延迟,
  // 单次 focus() 常在窗口真正前置之前就执行了,结果输入框没拿到焦点,
  // 用户看到「窗口开着但打不了字、Esc 也没反应」。
  focusInput();

  if (state.indexReady) {
    setStatus("");
    render();
  }
});

/**
 * 多轮重试抢焦点,直到确实拿到为止。
 *
 * 为什么需要重试:窗口 show() 之后 WebView 内部焦点落地有延迟,
 * 单次 focus() 常在窗口真正前置之前就执行了,结果输入框没拿到焦点 ——
 * 用户敲下的第一个字符直接丢失,表现为"要按两次才正常"。
 *
 * 重试上限 12 次 / 累计约 300ms:足够覆盖 WebView 冷启动,
 * 又不至于在窗口明明可见时无休止地抢焦点。
 */
let focusRetryTimer = null;
function focusInput(attempt = 0) {
  if (focusRetryTimer) {
    clearTimeout(focusRetryTimer);
    focusRetryTimer = null;
  }
  el.q.focus({ preventScroll: true });

  if (document.activeElement === el.q) {
    // 拿到就停。继续 retry 会干扰用户正在进行的输入。
    return;
  }
  if (attempt >= 12) {
    console.warn("[OmniLaunch] 输入框焦点获取失败(已重试 12 次)");
    return;
  }
  focusRetryTimer = setTimeout(() => focusInput(attempt + 1), 8 + attempt * 4);
}

// 兜底:焦点被抢走时补回来。
//
// 只监听输入框自己的 blur,且加 20ms 延迟:
// - 监听 window.blur 会在窗口切换时误触发,和输入框的 blur 互相踩,
//   造成焦点来回抖动 —— 这正是"按两次才正常"的成因之一。
// - 延迟 20ms 是为了区分"焦点真的丢了"和"鼠标按下时的瞬时转移":
//   用户点击结果条目时,焦点会短暂离开输入框,不该立刻抢回。
el.q.addEventListener("blur", () => {
  setTimeout(() => {
    // 窗口已隐藏就不必抢焦点
    if (document.hidden) return;
    // 用户正在选择(鼠标悬停在列表上)时不抢
    if (state.pointerOnList) return;
    focusInput();
  }, 20);
});

// 记录鼠标是否停在结果列表上,给上面的 blur 判断用
el.results.addEventListener("mouseenter", () => {
  state.pointerOnList = true;
});
el.results.addEventListener("mouseleave", () => {
  state.pointerOnList = false;
});

// 页面重新可见时立刻补一次焦点,并且**立即**执行(不等延迟)
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) focusInput(0);
});

listen("index:ready", (e) => {
  const s = e.payload || {};
  state.indexReady = true;
  setStatus(`已索引 ${num(s.entries)} 项`);
  el.backend.textContent = "";
  render();
  // 状态文字 4 秒后淡出,把位置让给查询计时
  setTimeout(() => {
    if (el.status.textContent.startsWith("已索引")) setStatus("");
  }, 4000);
  // 索引好了如果用户已经在输入,立刻补一次搜索
  if (state.query.trim()) runSearch();
});

listen("index:error", (e) => {
  state.indexReady = false;
  setStatus(`索引失败:${e.payload}`);
  render();
});

listen("index:progress", (e) => {
  setStatus(e.payload || "正在建立索引…", true);
});

listen("launcher:should-hide", () => {
  invoke("hide_launcher").catch(() => {});
});

listen("clipboard:open", async () => {
  try {
    const history = await invoke("get_clipboard_history");
    state.query = "";
    el.q.value = "";
    state.results = history.map((text) => ({
      kind: "clipboard", title: text.replace(/\s+/g, " ").slice(0, 180),
      subtitle: "剪贴板历史 · 回车复制", clipboardText: text,
      source: "clipboard", size: 0, is_dir: false, spans: [],
    }));
    state.selected = 0;
    render();
    if (!history.length) el.results.innerHTML = '<li class="empty">剪贴板历史为空</li>';
    el.q.focus();
  } catch (e) {
    setStatus(`读取剪贴板历史失败:${e}`);
  }
});

/* ---------------- 启动 ---------------- */

(async function init() {
  el.q.focus();
  // 先渲染空态再问后端。顺序很重要:
  // 如果先 await invoke,后端/桥接没就绪时列表区会是一片空白,
  // 用户看到的就是"卡住了"。先给结构,后补数据。
  setStatus("正在建立索引…", true);
  renderEmpty();

  // ---- 桥接自检 ----
  //
  // 这一步必须显式做,并且**把失败原因显示出来**。
  //
  // 之前的问题:`withGlobalTauri: false` 导致 window.__TAURI__ 恒不存在,
  // 所有 invoke 全部失败,但页面照常渲染。前端把异常全吞进空 catch,
  // 于是界面永远停在「正在建立索引…」,用户完全不知道是配置错了。
  //
  // 现在:桥接不通就明确报错,并把排查方向写进界面。
  // 静默失败是这类问题最坏的形态——它伪装成"加载中"。
  if (!tauriCore) {
    setStatus("后端桥接未加载");
    el.results.innerHTML = `<li class="empty">
        <strong>后端桥接不可用</strong><br />
        页面已加载但无法与后端通信。<br />
        <span style="font-size:12px;opacity:.75">
          通常是构建配置问题(<code>withGlobalTauri</code> 未开启)。<br />
          请重新下载完整的发布版,或从源码重新构建。
        </span>
      </li>`;
    console.error(
      "[OmniLaunch] window.__TAURI__ 不存在。检查 tauri.conf.json 的 app.withGlobalTauri 是否为 true。"
    );
    return;
  }

  try {
    const env = await invoke("get_env_info");
    if (env.backend && env.backend !== "unknown") el.backend.textContent = env.backend;
  } catch (e) {
    // 后端就绪但命令失败 —— 这是真错误,要显示出来
    console.error("[OmniLaunch] get_env_info 失败:", e);
  }

  // 索引可能已经在我们订阅事件之前就建好了(快速启动场景)。
  // 主动查一次统计,避免永远卡在「正在建立索引」。
  try {
    const s = await invoke("get_stats");
    if (s.entries > 0) {
      state.indexReady = true;
      setStatus(`已索引 ${num(s.entries)} 项`);
      render();
      setTimeout(() => {
        if (el.status.textContent.startsWith("已索引")) setStatus("");
      }, 4000);
    } else {
      // 桥接通了但索引是空的 → 确实在建立中,保持提示
      setStatus("正在建立索引…", true);
    }
  } catch (e) {
    console.error("[OmniLaunch] get_stats 失败:", e);
    setStatus(`读取索引状态失败:${e}`);
    el.results.innerHTML = `<li class="empty">
        无法读取索引状态<br />
        <span style="font-size:12px;opacity:.75">${esc(String(e))}</span>
      </li>`;
  }
})();

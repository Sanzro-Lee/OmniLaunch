// 设置窗口逻辑。独立窗口,不共享启动器的状态。

import { num, ACTION_LABEL } from "./util.js";

// Tauri 桥接兜底。
//
// 顶层 `const { invoke } = window.__TAURI__.core` 是致命的:
// 桥接晚到一步(或页面被放到浏览器里打开),模块求值阶段直接抛错,
// 后面所有 addEventListener **一行都不会注册**。
// 表现就是:标签点不动、按钮没反应、整页像死了一样。
// 这里退化为 reject 的 Promise,让 DOM 交互先全部挂上,
// 真正的失败由各调用点的 try/catch 显示成错误文字。
const tauriCore = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;

const invoke = (cmd, args) => {
  if (!tauriCore) {
    return Promise.reject(new Error("Tauri 桥接不可用"));
  }
  return tauriCore.invoke(cmd, args);
};

const listen = (name, cb) => {
  if (!tauriEvent) return Promise.resolve(() => {});
  return tauriEvent.listen(name, cb);
};

const el = {
  envLine: document.getElementById("env-line"),
  tabs: document.getElementById("tabs"),
};

/* ---------------- 工具 ---------------- */

function status(id, text, kind = "") {
  const node = document.getElementById(id);
  if (!node) return;
  node.textContent = text;
  node.className = "inline-status " + kind;
}

function splitLines(s) {
  return String(s)
    .split(/\r?\n/)
    .map((x) => x.trim())
    .filter(Boolean);
}

/* ---------------- 标签页 ---------------- */

function switchTab(name) {
  document.querySelectorAll(".tab").forEach((t) => {
    t.classList.toggle("active", t.dataset.tab === name);
  });
  document.querySelectorAll(".tab-body").forEach((b) => {
    b.hidden = b.dataset.body !== name;
  });

  if (name === "index") loadIndex();
  if (name === "caps") loadCaps();
  if (name === "hotkeys") loadHotkeys();
  if (name === "about") loadAbout();
}

el.tabs.addEventListener("click", (e) => {
  const tab = e.target.closest(".tab");
  if (tab) switchTab(tab.dataset.tab);
});

/* ---------------- 索引 ---------------- */

async function loadIndex() {
  try {
    const [s, cfg, env] = await Promise.all([
      invoke("get_stats"),
      invoke("get_config"),
      invoke("get_env_info"),
    ]);

    document.getElementById("s-entries").textContent = num(s.entries);
    document.getElementById("s-files").textContent = num(s.files);
    document.getElementById("s-dirs").textContent = num(s.dirs);
    document.getElementById("s-mem").textContent = (s.memory_bytes / 1048576).toFixed(1) + " MB";
    document.getElementById("s-ms").textContent = (s.last_scan_ms || 0) + " ms";
    document.getElementById("s-backend").textContent = env.backend || "—";

    document.getElementById("roots").value = (cfg.index.roots || []).join("\n");
    document.getElementById("excludes").value = (cfg.index.exclude_dirs || []).join("\n");
    document.getElementById("include-hidden").checked = !!cfg.index.include_hidden;
    document.getElementById("launch-at-login").checked = !!cfg.general.launch_at_login;
  } catch (e) {
    status("rebuild-status", `读取失败:${e}`, "err");
  }
}

document.getElementById("rebuild").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  status("rebuild-status", "正在重建…");
  try {
    const s = await invoke("rebuild_index");
    status("rebuild-status", `完成:${num(s.entries)} 项`, "ok");
    await loadIndex();
  } catch (err) {
    status("rebuild-status", `失败:${err}`, "err");
  } finally {
    btn.disabled = false;
  }
});

document.getElementById("save-index").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  status("save-status", "保存中…");
  try {
    const cfg = await invoke("get_config");
    cfg.index.roots = splitLines(document.getElementById("roots").value);
    cfg.index.exclude_dirs = splitLines(document.getElementById("excludes").value);
    cfg.index.include_hidden = document.getElementById("include-hidden").checked;
    cfg.general.launch_at_login = document.getElementById("launch-at-login").checked;
    await invoke("save_config", { config: cfg });

    status("save-status", "已保存,正在重建索引…");
    const s = await invoke("rebuild_index");
    status("save-status", `已保存并重建:${num(s.entries)} 项`, "ok");
    await loadIndex();
  } catch (err) {
    status("save-status", `失败:${err}`, "err");
  } finally {
    btn.disabled = false;
  }
});

/* ---------------- CapsLock+ ---------------- */

async function loadCaps() {
  try {
    const [cfg, env] = await Promise.all([invoke("get_config"), invoke("get_env_info")]);

    document.getElementById("caps-enabled").checked = !!cfg.caps.enabled;
    const range = document.getElementById("caps-timeout");
    range.value = cfg.caps.tap_timeout_ms;
    document.getElementById("caps-timeout-val").textContent = cfg.caps.tap_timeout_ms;

    const cap = document.getElementById("caps-capability");
    if (env.caps_available) {
      cap.className = "capability on";
      cap.textContent = "CapsLock 层可用。短按切换大小写;按住超过阈值后即为修饰键。";
    } else {
      cap.className = "capability on warn";
      cap.textContent = env.caps_reason || "CapsLock 层在当前环境不可用。";
    }

    const tbody = document.getElementById("bindings-body");
    const entries = Object.entries(cfg.caps.bindings || {});
    tbody.innerHTML = entries.length
      ? entries
          .map(
            ([k, v]) =>
              `<tr><td>Caps + ${k}</td><td>${ACTION_LABEL[v] || v}</td></tr>`
          )
          .join("")
      : `<tr><td colspan="2" style="color:rgb(var(--fg-dim))">未配置映射</td></tr>`;
  } catch (e) {
    status("caps-status", `读取失败:${e}`, "err");
  }
}

document.getElementById("caps-timeout").addEventListener("input", (e) => {
  document.getElementById("caps-timeout-val").textContent = e.target.value;
});

document.getElementById("save-caps").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  try {
    const cfg = await invoke("get_config");
    cfg.caps.enabled = document.getElementById("caps-enabled").checked;
    cfg.caps.tap_timeout_ms = Number(document.getElementById("caps-timeout").value);
    await invoke("save_config", { config: cfg });
    status("caps-status", "已保存(重启后生效)", "ok");
  } catch (err) {
    status("caps-status", `失败:${err}`, "err");
  } finally {
    btn.disabled = false;
  }
});

/* ---------------- 热键 ---------------- */

async function loadHotkeys() {
  try {
    const cfg = await invoke("get_config");
    document.getElementById("hk-open").value = cfg.hotkeys.open_launcher;
    document.getElementById("hk-clip").value = cfg.hotkeys.clipboard_history;
  } catch (e) {
    status("hotkey-status", `读取失败:${e}`, "err");
  }
}

document.getElementById("save-hotkeys").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  try {
    const cfg = await invoke("get_config");
    cfg.hotkeys.open_launcher = document.getElementById("hk-open").value.trim();
    cfg.hotkeys.clipboard_history = document.getElementById("hk-clip").value.trim();
    await invoke("save_config", { config: cfg });
    status("hotkey-status", "已保存(重启后生效)", "ok");
  } catch (err) {
    status("hotkey-status", `失败:${err}`, "err");
  } finally {
    btn.disabled = false;
  }
});

/* ---------------- 关于 ---------------- */

async function loadAbout() {
  try {
    const env = await invoke("get_env_info");
    const rows = [
      ["版本", env.version],
      ["系统", `${env.os} / ${env.arch}`],
      ["索引后端", env.backend],
      ["CapsLock 层", env.caps_available ? "可用" : "不可用"],
      ["配置文件", env.config_path],
    ];
    document.getElementById("about-list").innerHTML = rows
      .map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`)
      .join("");
  } catch (e) {
    document.getElementById("about-list").innerHTML = `<dt>错误</dt><dd>${e}</dd>`;
  }
}

document.getElementById("open-config").addEventListener("click", async () => {
  try {
    const env = await invoke("get_env_info");
    const dir = env.config_path.replace(/[\\/][^\\/]+$/, "");
    await invoke("reveal_in_folder", { path: dir });
  } catch (e) {
    status("about-list", `失败:${e}`, "err");
  }
});

document.getElementById("check-updates").addEventListener("click", async (e) => {
  const button = e.currentTarget;
  button.disabled = true;
  status("update-status", "正在检查…");
  try {
    const version = await invoke("check_for_updates");
    if (!version) {
      status("update-status", "当前已是最新版本", "ok");
      return;
    }
    if (!window.confirm(`发现 OmniLaunch ${version}，现在下载并安装吗？`)) {
      status("update-status", `发现版本 ${version}`);
      return;
    }
    status("update-status", "正在下载并安装…");
    await invoke("install_update", { expectedVersion: version });
    status("update-status", "更新已安装，请重新启动应用", "ok");
  } catch (err) {
    status("update-status", `更新失败:${err}`, "err");
  } finally {
    button.disabled = false;
  }
});

/* ---------------- 启动 ---------------- */

listen("index:progress", (e) => {
  status("rebuild-status", e.payload || "正在建立索引…");
});

listen("navigate", (e) => {
  if (typeof e.payload === "string") switchTab(e.payload);
});

(async function init() {
  // 标签切换必须无条件挂上,即使后端完全不可用。
  // 这样用户至少能看到界面结构,而不是面对一个点不动的空壳。
  switchTab("index");

  if (!tauriCore) {
    el.envLine.textContent = "后端桥接未加载";
    el.envLine.style.color = "rgb(var(--danger))";
    console.error("[OmniLaunch] window.__TAURI__ 不存在,检查 app.withGlobalTauri");
    // 在每个标签页顶部插一条醒目提示,别让用户以为只是"读不到数据"
    document.querySelectorAll(".tab-body").forEach((body) => {
      const warn = document.createElement("div");
      warn.className = "capability on warn";
      warn.style.marginBottom = "16px";
      warn.innerHTML =
        "<strong>后端桥接不可用</strong> —— 页面已加载但无法与后端通信。" +
        "这通常是构建配置问题(<code>withGlobalTauri</code> 未开启)," +
        "请使用完整的发布版或重新构建。";
      body.prepend(warn);
    });
    return;
  }

  try {
    const env = await invoke("get_env_info");
    el.envLine.textContent = `v${env.version} · ${env.os}/${env.arch}`;
  } catch (e) {
    el.envLine.textContent = `读取环境信息失败:${e}`;
    console.error("[OmniLaunch] get_env_info 失败:", e);
  }
})();

/* ---------------- 插件管理 ---------------- */

const pluginEl = {
  list: document.getElementById("plugin-list"),
  path: document.getElementById("plugin-path"),
  pick: document.getElementById("pick-plugin"),
  install: document.getElementById("install-plugin"),
  status: document.getElementById("plugin-status"),
};

/**
 * 渲染已安装插件列表。
 *
 * 每个插件一行:名称 + 版本 + 触发词 + 开关 + 卸载。
 * 不支持的插件(C#)也列出来,但标红并说明原因 ——
 * 静默隐藏会让用户以为"装失败"。
 */
async function renderPlugins() {
  if (!pluginEl.list) return;

  let plugins;
  try {
    plugins = await invoke("list_plugins");
  } catch (e) {
    pluginEl.list.innerHTML = `<li class="plugin-empty">读取失败:${esc(String(e))}</li>`;
    return;
  }

  if (!plugins.length) {
    pluginEl.list.innerHTML = `<li class="plugin-empty">还没有安装插件</li>`;
    return;
  }

  pluginEl.list.innerHTML = plugins
    .map((p) => {
      const isBuiltin = p.id.startsWith("com.omnilaunch.builtin");
      const triggers = p.triggers.length
        ? p.triggers.map((t) => `<code>${esc(t)}</code>`).join(" ")
        : "<em>无触发词</em>";

      return `
        <li class="plugin-item" data-id="${esc(p.id)}">
          <div class="plugin-main">
            <div class="plugin-name">
              ${esc(p.name)}
              ${p.version ? `<span class="plugin-ver">v${esc(p.version)}</span>` : ""}
              ${isBuiltin ? `<span class="plugin-tag">内置</span>` : ""}
            </div>
            <div class="plugin-desc">${esc(p.description || "")}</div>
            <div class="plugin-triggers">触发词 ${triggers}</div>
            ${
              p.missing_config && p.missing_config.length
                ? `<div class="plugin-warn">
                     ⚠ 缺少配置 <code>${p.missing_config.map(esc).join("</code> <code>")}</code>
                     —— 插件运行时会报错,请先填好配置
                   </div>`
                : ""
            }
            ${
              p.unsupported
                ? `<div class="plugin-warn err">✗ ${esc(p.unsupported)}</div>`
                : ""
            }
            ${
              p.path
                ? `<div class="plugin-path" title="${esc(p.path)}">${esc(p.path)}</div>`
                : ""
            }
          </div>
          <div class="plugin-actions">
            ${
              isBuiltin
                ? `<span class="plugin-on">可用</span>`
                : `
              <label class="switch">
                <input type="checkbox" data-id="${esc(p.id)}" ${
                    p.enabled ? "checked" : ""
                  } />
                <span>${p.enabled ? "已启用" : "已停用"}</span>
              </label>
              <button class="btn small primary" data-config="${esc(p.id)}">配置</button>
              <button class="btn small" data-reveal="${esc(p.path)}"
                      ${p.path ? "" : "disabled"}>目录</button>
              <button class="btn small danger" data-uninstall="${esc(p.id)}">卸载</button>
            `
            }
          </div>
        </li>`;
    })
    .join("");

  // 开关
  pluginEl.list.querySelectorAll('input[type="checkbox"][data-id]').forEach((cb) => {
    cb.addEventListener("change", async () => {
      const id = cb.dataset.id;
      try {
        await invoke("set_plugin_enabled", { id, enabled: cb.checked });
        cb.parentElement.querySelector("span").textContent = cb.checked
          ? "已启用"
          : "已停用";
      } catch (e) {
        pluginEl.status.textContent = `切换失败:${e}`;
      }
    });
  });

  // 配置:打开内嵌表单,用户不用碰 JSON
  pluginEl.list.querySelectorAll("[data-config]").forEach((btn) => {
    btn.addEventListener("click", () => openPluginConfig(btn.dataset.config));
  });

  // 打开插件目录(用户要手动改配置时用得上)
  pluginEl.list.querySelectorAll("[data-reveal]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const path = btn.dataset.reveal;
      if (!path) return;
      try {
        await invoke("reveal_in_folder", { path });
      } catch (e) {
        pluginEl.status.textContent = `打开目录失败:${e}`;
      }
    });
  });

  // 卸载
  pluginEl.list.querySelectorAll("[data-uninstall]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.uninstall;
      if (!confirm(`确定卸载 ${id}? 插件会被移到 .trash 目录,可以找回。`)) {
        return;
      }
      try {
        await invoke("uninstall_plugin", { id });
        pluginEl.status.textContent = "已卸载";
        await renderPlugins();
      } catch (e) {
        pluginEl.status.textContent = `卸载失败:${e}`;
      }
    });
  });
}

function esc(s) {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

// 选择目录或 zip。
//
// Tauri v2 的文件选择器是插件命令 `plugin:dialog|open`,
// 需要在 capabilities 里授予 `dialog:allow-open` 权限 ——
// 缺了权限会直接 reject,按钮看起来"点了没反应"。
pluginEl.pick?.addEventListener("click", async () => {
  pluginEl.pick.disabled = true;
  try {
    // 先试"选目录"(插件最常见是目录形态)
    const dir = await invoke("plugin:dialog|open", {
      options: {
        directory: true,
        multiple: false,
        title: "选择插件目录",
      },
    });

    if (typeof dir === "string" && dir) {
      pluginEl.path.value = dir;
      pluginEl.status.textContent = "";
      return;
    }

    // 用户取消了目录选择 → 再让他挑 zip 文件
    const file = await invoke("plugin:dialog|open", {
      options: {
        directory: false,
        multiple: false,
        title: "选择插件压缩包(.zip)",
        filters: [{ name: "插件压缩包", extensions: ["zip"] }],
      },
    });

    if (typeof file === "string" && file) {
      pluginEl.path.value = file;
      pluginEl.status.textContent = "";
    }
  } catch (e) {
    // 权限缺失 / 插件未加载 / 平台不支持 —— 都退回手动填
    console.error("[OmniLaunch] 文件选择器失败:", e);
    pluginEl.status.textContent =
      "文件选择器不可用,请把插件目录或 .zip 路径直接粘贴到输入框";
    pluginEl.path.focus();
  } finally {
    pluginEl.pick.disabled = false;
  }
});

pluginEl.install?.addEventListener("click", async () => {
  const src = pluginEl.path.value.trim();
  if (!src) {
    pluginEl.status.textContent = "请先填写插件路径";
    return;
  }
  pluginEl.install.disabled = true;
  pluginEl.status.textContent = "安装中…";
  try {
    const name = await invoke("install_plugin", { source: src });
    pluginEl.status.textContent = `已安装:${name}`;
    pluginEl.path.value = "";
    await renderPlugins();
  } catch (e) {
    pluginEl.status.textContent = `安装失败:${e}`;
  } finally {
    pluginEl.install.disabled = false;
  }
});

// 切到插件页时才加载(避免每次开设置都扫盘)
document.querySelectorAll('.tab[data-tab="plugins"]').forEach((btn) => {
  btn.addEventListener("click", () => {
    renderPlugins();
  });
});

/* ---------------- 插件配置表单 ---------------- */

/**
 * 打开配置面板。
 *
 * ## 为什么不用弹窗
 *
 * 设置页本身是个独立窗口,再弹模态框会有焦点和层级问题
 * (尤其在 Tauri 里,子窗口的模态很难做对)。这里直接
 * 在插件列表下方展开一个面板,简单可靠。
 */
async function openPluginConfig(id) {
  const existing = document.getElementById("plugin-config-panel");
  if (existing) existing.remove();

  let files;
  try {
    files = await invoke("get_plugin_config", { id });
  } catch (e) {
    pluginEl.status.textContent = `读取配置失败:${e}`;
    return;
  }

  const panel = document.createElement("div");
  panel.id = "plugin-config-panel";
  panel.className = "cfg-panel";

  if (!files || !files.length) {
    panel.innerHTML = `
      <div class="cfg-head">
        <strong>插件配置</strong>
        <button class="btn small" id="cfg-close">关闭</button>
      </div>
      <p class="help">这个插件没有可配置项。</p>`;
    pluginEl.list.parentElement.appendChild(panel);
    panel.querySelector("#cfg-close").onclick = () => panel.remove();
    return;
  }

  // 一个插件可能有多个配置文件,用 tab 切换(绝大多数只有一个)
  const tabs =
    files.length > 1
      ? `<div class="cfg-tabs">${files
          .map(
            (f, i) =>
              `<button class="cfg-tab${i === 0 ? " on" : ""}" data-file="${esc(
                f.file
              )}">${esc(f.file)}</button>`
          )
          .join("")}</div>`
      : "";

  const body = files
    .map(
      (f, i) => `
      <div class="cfg-file" data-file="${esc(f.file)}" ${i === 0 ? "" : "hidden"}>
        ${f.is_template ? `<div class="plugin-warn">该配置还是模板值,请填上你自己的信息</div>` : ""}
        ${f.fields
          .map(
            (fld) => `
          <div class="field cfg-field">
            <label for="cfg-${esc(f.file)}-${esc(fld.key)}">
              ${esc(fld.key)}
              ${fld.secret ? `<span class="cfg-secret-tag">密钥</span>` : ""}
            </label>
            <input
              type="${fld.secret ? "password" : "text"}"
              id="cfg-${esc(f.file)}-${esc(fld.key)}"
              data-file="${esc(f.file)}"
              data-key="${esc(fld.key)}"
              value="${esc(fld.value)}"
              placeholder="${esc(fld.placeholder)}"
              spellcheck="false"
              autocomplete="off"
            />
            ${fld.hint ? `<p class="help">${esc(fld.hint)}</p>` : ""}
            <p class="cfg-issue" data-issue-for="${esc(fld.key)}" hidden></p>
          </div>`
          )
          .join("")}
      </div>`
    )
    .join("");

  const issueCount = files.reduce((n, f) => n + (f.issues?.length || 0), 0);
  const issueBanner = issueCount
    ? `<div class="plugin-warn err">有 ${issueCount} 处配置问题,见下方标红的字段。修正后才能正常使用。</div>`
    : "";

  panel.innerHTML = `
    <div class="cfg-head">
      <strong>插件配置</strong>
      <span class="help" style="margin:0">填好保存即可,不用编辑任何文件</span>
      <button class="btn small" id="cfg-close">关闭</button>
    </div>
    ${issueBanner}
    ${tabs}
    ${body}
    <div class="action-row">
      <button class="btn primary" id="cfg-save">保存配置</button>
      <span class="inline-status" id="cfg-status"></span>
    </div>
  `;

  pluginEl.list.parentElement.appendChild(panel);
  panel.scrollIntoView({ behavior: "smooth", block: "nearest" });

  // 把后端算出来的问题标到对应字段上。
  // 直接在输入框下方显示原因,用户不用猜"为什么不对"。
  for (const f of files) {
    for (const iss of f.issues || []) {
      const p = panel.querySelector(`[data-issue-for="${iss.key}"]`);
      if (!p) continue;
      p.textContent = "✗ " + iss.message;
      p.hidden = false;
      // 对应的输入框标红
      const inp = panel.querySelector(
        `input[data-key="${iss.key}"][data-file="${f.file}"]`
      );
      if (inp) inp.classList.add("invalid");
    }
  }

  panel.querySelector("#cfg-close").onclick = () => panel.remove();

  // 多文件时切 tab
  panel.querySelectorAll(".cfg-tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      panel.querySelectorAll(".cfg-tab").forEach((b) => b.classList.remove("on"));
      btn.classList.add("on");
      panel.querySelectorAll(".cfg-file").forEach((f) => {
        f.hidden = f.dataset.file !== btn.dataset.file;
      });
    });
  });

  // ---- 输入时实时校验 ----
  //
  // 用户粘贴密钥后立刻能看到"32 位"对不对,不用等保存再报错。
  // 这是最关键的一步:有道返回 202 时用户完全不知道该改什么。
  panel.querySelectorAll("input[data-key]").forEach((inp) => {
    inp.addEventListener("input", () => {
      const key = inp.dataset.key;
      const val = inp.value.trim();
      const p = panel.querySelector(`[data-issue-for="${key}"]`);
      if (!p) return;

      let msg = "";
      if (key === "appKey" && val && val.length !== 32) {
        msg = `应用密钥应为 32 位,当前 ${val.length} 位`;
      } else if (key === "appID" && val && val.length !== 16) {
        msg = `应用 ID 应为 16 位,当前 ${val.length} 位`;
      } else if (!val) {
        msg = "必填";
      }

      if (msg) {
        p.textContent = "✗ " + msg;
        p.hidden = false;
        inp.classList.add("invalid");
      } else {
        p.hidden = true;
        inp.classList.remove("invalid");
      }
    });
  });

  // 保存
  panel.querySelector("#cfg-save").onclick = async () => {
    const status = panel.querySelector("#cfg-status");
    const saveBtn = panel.querySelector("#cfg-save");
    saveBtn.disabled = true;
    status.textContent = "保存中…";

    // 按文件分组提交
    const grouped = new Map();
    panel.querySelectorAll("input[data-key]").forEach((inp) => {
      const file = inp.dataset.file;
      if (!grouped.has(file)) grouped.set(file, []);
      grouped.get(file).push([inp.dataset.key, inp.value]);
    });

    try {
      for (const [file, values] of grouped) {
        await invoke("save_plugin_config", { id, file, values });
      }

      // 保存后重新校验:有问题就把它们显示出来,而不是假装成功。
      // 用户填错密钥时,这里会立刻看到"应用密钥应为 32 位"。
      const after = await invoke("get_plugin_config", { id });
      const remaining = (after || []).reduce(
        (n, f) => n + (f.issues?.length || 0),
        0
      );
      if (remaining > 0) {
        status.textContent = `已保存,但还有 ${remaining} 处问题`;
        status.style.color = "rgb(200 150 50)";
        // 重新渲染面板,把新的问题标出来
        await renderPlugins();
        openPluginConfig(id);
        return;
      }

      status.textContent = "已保存";
      status.style.color = "rgb(var(--ok, 94 214 160))";
      await renderPlugins();
    } catch (e) {
      status.textContent = `保存失败:${e}`;
      status.style.color = "rgb(var(--danger))";
    } finally {
      saveBtn.disabled = false;
    }
  };
}

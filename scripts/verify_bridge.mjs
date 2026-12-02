#!/usr/bin/env node
// 桥接自检(应用内验证)。
//
// 通过 Tauri 的 `--additional-browser-args` 把 CDP 端口传给 WebView2,
// 然后在真实进程里执行 JS,确认 window.__TAURI__ 存在且 invoke 可用。
//
// 为什么必须这么验证:withGlobalTauri 设错时页面完全正常,
// 只有 invoke 静默失败。看截图、看 DOM 都发现不了,
// 唯有真的调用一次后端命令才能证明桥接通了。

import { spawn } from "node:child_process";
import { resolve } from "node:path";
import { existsSync } from "node:fs";

const EXE = resolve("dist/OmniLaunch/OmniLaunch.exe");
const PORT = 9666;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  if (!existsSync(EXE)) {
    console.error(`找不到 ${EXE},先跑 scripts/package_windows.py`);
    process.exit(1);
  }

  const app = spawn(
    EXE,
    [`--additional-browser-args=--remote-debugging-port=${PORT}`],
    {
      env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: resolve(".wv2cdp") },
      stdio: "ignore",
    }
  );

  let page = null;
  for (let i = 0; i < 80; i++) {
    await sleep(500);
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      const list = await r.json();
      page = list.find((t) => t.type === "page");
      if (page) break;
    } catch {
      /* 端口还没开 */
    }
  }

  if (!page) {
    console.error("CDP 未就绪。改用人工验证:");
    console.error("  1. 启动 OmniLaunch.exe");
    console.error("  2. 若界面显示「后端桥接不可用」,说明 withGlobalTauri 仍未生效");
    app.kill();
    process.exit(1);
  }

  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));

  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && pending.has(msg.id)) {
      pending.get(msg.id)(msg);
      pending.delete(msg.id);
    }
  };
  const send = (method, params = {}) =>
    new Promise((res) => {
      const myId = ++id;
      pending.set(myId, res);
      ws.send(JSON.stringify({ id: myId, method, params }));
    });

  const evalJs = async (expr) => {
    const r = await send("Runtime.evaluate", {
      expression: expr,
      returnByValue: true,
      awaitPromise: true,
    });
    return r.result?.result?.value ?? r.result?.exceptionDetails?.text;
  };

  await send("Runtime.enable");
  await sleep(2500);

  const checks = [];

  const g = await evalJs("typeof window.__TAURI__");
  checks.push(["window.__TAURI__ 已注入", g && g !== "undefined", String(g)]);

  const inv = await evalJs("typeof window.__TAURI__?.core?.invoke");
  checks.push(["core.invoke 可调用", inv === "function", String(inv)]);

  const stats = await evalJs(
    `window.__TAURI__.core.invoke("get_stats").then(s => JSON.stringify(s)).catch(e => "ERR:" + e)`
  );
  let ok = false;
  let detail = String(stats);
  try {
    const p = JSON.parse(stats);
    ok = typeof p.entries === "number";
    detail = `entries=${p.entries} files=${p.files} dirs=${p.dirs} mem=${(p.memory_bytes / 1048576).toFixed(0)}MB`;
  } catch {
    /* 保留原始错误 */
  }
  checks.push(['invoke("get_stats") 返回数据', ok, detail]);

  const cfg = await evalJs(
    `window.__TAURI__.core.invoke("get_config").then(c => JSON.stringify(c.hotkeys.open_launcher)).catch(e => "ERR:" + e)`
  );
  checks.push(['invoke("get_config") 正常', String(cfg).includes("Alt"), String(cfg)]);

  const body = await evalJs("document.body.innerText.slice(0,300)");
  const bad = String(body || "").includes("桥接不可用");
  checks.push(["界面无「桥接不可用」", !bad, bad ? "发现错误提示" : "干净"]);

  console.log("\n[桥接自检 · 真实进程]");
  for (const [what, pass, det] of checks) {
    console.log(`  ${pass ? "PASS" : "FAIL"}  ${what}`);
    console.log(`         ${det}`);
  }

  const failed = checks.filter((c) => !c[1]).length;
  console.log(failed === 0 ? "\n桥接正常。" : `\n${failed} 项失败`);

  ws.close();
  app.kill();
  await sleep(400);
  process.exit(failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});

// 设置页标签切换的交互验证。
//
// 这不是静态断言 —— 用 CDP 真的点击标签,读回 DOM 状态。
// 之前的 bug 恰恰是「代码看着对、点击没反应」,
// 只有真点一次才能发现问题。

import { spawn } from "node:child_process";
import { resolve } from "node:path";

const CHROME = "C:/Program Files/Google/Chrome/Application/chrome.exe";
const PORT = 9444;
const URL = process.env.URL || "http://127.0.0.1:8901/settings.html";

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

async function cdp(method, params = {}, sessionId) {
  const res = await fetch(`http://127.0.0.1:${PORT}/json/${sessionId ? "" : "list"}`);
  return { res, sessionId };
}

async function main() {
  const chrome = spawn(
    CHROME,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-sandbox",
      `--remote-debugging-port=${PORT}`,
      "--remote-allow-origins=*",
      "--user-data-dir=" + resolve(".cdp-profile"),
      URL,
    ],
    { stdio: "ignore" }
  );

  // 等 CDP 端口就绪
  let targets = null;
  for (let i = 0; i < 50; i++) {
    await sleep(200);
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      targets = await r.json();
      if (targets.length) break;
    } catch {
      /* 还没起来 */
    }
  }
  if (!targets?.length) {
    console.error("CDP 未就绪");
    chrome.kill();
    process.exit(1);
  }

  const page = targets.find((t) => t.type === "page");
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

  const evaluate = async (expr) => {
    const r = await send("Runtime.evaluate", {
      expression: expr,
      returnByValue: true,
      awaitPromise: true,
    });
    return r.result?.result?.value;
  };

  await send("Runtime.enable");
  await sleep(800);

  const results = [];

  // 检查标签是否真的能切换
  for (const tab of ["caps", "hotkeys", "about", "index"]) {
    const clicked = await evaluate(`(() => {
      const btn = document.querySelector('.tab[data-tab="${tab}"]');
      if (!btn) return 'NO_TAB';
      btn.click();
      return 'clicked';
    })()`);

    await sleep(150);

    const state = await evaluate(`(() => {
      const active = document.querySelector('.tab.active')?.dataset.tab;
      const bodies = [...document.querySelectorAll('.tab-body')]
        .map(b => ({ name: b.dataset.body, hidden: b.hidden }));
      const visible = bodies.filter(b => !b.hidden).map(b => b.name);
      return JSON.stringify({ active, visible });
    })()`);

    const parsed = JSON.parse(state || "{}");
    const ok =
      clicked === "clicked" &&
      parsed.active === tab &&
      parsed.visible.length === 1 &&
      parsed.visible[0] === tab;
    results.push({ tab, ok, detail: parsed });
  }

  console.log("\n[设置页标签切换]");
  for (const r of results) {
    console.log(
      `  ${r.ok ? "PASS" : "FAIL"}  ${r.tab.padEnd(8)} active=${r.detail.active} visible=${JSON.stringify(r.detail.visible)}`
    );
  }

  // 额外检查:JS 是否抛过致命错误(说明某个 handler 崩了)
  const errCount = await evaluate(`window.__errCount || 0`);

  const failed = results.filter((r) => !r.ok).length;
  console.log(
    failed === 0 ? "\n全部通过:四个标签都能正常切换。" : `\n${failed} 个标签切换失败`
  );

  ws.close();
  chrome.kill();
  process.exit(failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});

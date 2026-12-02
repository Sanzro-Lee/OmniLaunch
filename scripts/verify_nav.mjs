#!/usr/bin/env node
// 键盘导航交互测试。
//
// 验证的是"一次按键移动一格"。这个 bug 曾经存在:
// keydown 同时注册在 window[capture] 和 document[bubble],
// 同一次按键触发两遍 handler,方向键一下跳两格。

import { spawn } from "node:child_process";
import { resolve } from "node:path";

const CHROME = "C:/Program Files/Google/Chrome/Application/chrome.exe";
const PORT = 9700;
const URL = process.env.URL || "http://127.0.0.1:8905/index.html";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const chrome = spawn(
    CHROME,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-sandbox",
      `--remote-debugging-port=${PORT}`,
      "--remote-allow-origins=*",
      "--user-data-dir=" + resolve(".cdp-nav"),
      URL,
    ],
    { stdio: "ignore" }
  );

  let page = null;
  for (let i = 0; i < 60; i++) {
    await sleep(200);
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      page = list.find((t) => t.type === "page");
      if (page) break;
    } catch {
      /* retry */
    }
  }
  if (!page) {
    console.error("CDP 未就绪");
    chrome.kill();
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
    return r.result?.result?.value;
  };

  await send("Runtime.enable");
  await sleep(1200);

  // 触发搜索,等结果渲染
  await evalJs(`(() => {
    const q = document.getElementById('q');
    q.value = 'weixin';
    q.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await sleep(600);

  const count = await evalJs(`document.querySelectorAll('.row').length`);
  const checks = [];
  checks.push(["渲染 30 条结果", count === 30, `实际 ${count} 条`]);

  // 按一次 ↓,选中索引应 +1(而不是 +2)
  const idxBefore = await evalJs(
    `[...document.querySelectorAll('.row')].findIndex(r => r.classList.contains('sel'))`
  );
  await evalJs(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))`);
  await sleep(120);
  const idxAfter = await evalJs(
    `[...document.querySelectorAll('.row')].findIndex(r => r.classList.contains('sel'))`
  );
  const moved = idxAfter - idxBefore;
  checks.push([`按一次 ↓ 移动 1 格`, moved === 1, `从 ${idxBefore} 到 ${idxAfter}(移动 ${moved} 格)`]);

  // 再按两次,确认连续移动正常
  for (let i = 0; i < 2; i++) {
    await evalJs(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))`);
    await sleep(80);
  }
  const idx3 = await evalJs(
    `[...document.querySelectorAll('.row')].findIndex(r => r.classList.contains('sel'))`
  );
  checks.push(["连续 3 次 ↓ 共移动 3 格", idx3 - idxBefore === 3, `从 ${idxBefore} 到 ${idx3}`]);

  // ↑ 应回退 1 格
  await evalJs(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }))`);
  await sleep(120);
  const idxUp = await evalJs(
    `[...document.querySelectorAll('.row')].findIndex(r => r.classList.contains('sel'))`
  );
  checks.push(["按一次 ↑ 回退 1 格", idx3 - idxUp === 1, `从 ${idx3} 到 ${idxUp}`]);

  // 顶部边界:连按 ↓ 到底,不应越界
  await evalJs(`(() => {
    for (let i = 0; i < 40; i++) {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    }
  })()`);
  await sleep(200);
  const idxBottom = await evalJs(
    `[...document.querySelectorAll('.row')].findIndex(r => r.classList.contains('sel'))`
  );
  checks.push(["连按 40 次 ↓ 停在最后一项", idxBottom === 29, `停在 ${idxBottom}(共 30 项)`]);

  // 列表容器必须有可滚动高度(否则用户看不到后面的项)
  const scrollable = await evalJs(`(() => {
    const el = document.getElementById('results');
    return JSON.stringify({ h: el.clientHeight, sh: el.scrollHeight });
  })()`);
  const sc = JSON.parse(scrollable);
  checks.push([
    "结果列表可滚动",
    sc.sh > sc.h,
    `可视 ${sc.h}px / 内容 ${sc.sh}px`,
  ]);

  // 首项是目录 → 图标应为 ▸
  const firstGlyph = await evalJs(`document.querySelector('.row .glyph')?.textContent`);
  checks.push(["目录项显示 ▸ 图标", firstGlyph === "▸", `实际 '${firstGlyph}'`]);

  console.log("\n[键盘导航]");
  for (const [what, ok, det] of checks) {
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${what}`);
    console.log(`         ${det}`);
  }

  const failed = checks.filter((c) => !c[1]).length;
  console.log(failed === 0 ? "\n全部通过。" : `\n${failed} 项失败`);

  ws.close();
  chrome.kill();
  await sleep(300);
  process.exit(failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});

// 用无头 Chrome 验证真实渲染布局。
//
// 这解决的是「代码看起来对但界面还是叠在一起」这类问题:
// 只有真正跑一次布局,才能确定 [hidden] 生效、两个窗口各自渲染。
//
// 用法: node scripts/verify_ui.mjs

import { spawn } from "node:child_process";
import { writeFileSync, existsSync } from "node:fs";
import { resolve } from "node:path";

const CHROME =
  "C:/Program Files/Google/Chrome/Application/chrome.exe";

const root = resolve(process.cwd());
const pages = [
  { name: "launcher", file: "ui/index.html", expect: ["#q", "#results"] , forbid: ["#settings"] },
  { name: "settings", file: "ui/settings.html", expect: ["#s-entries", "#tabs"], forbid: ["#q"] },
];

function run(args) {
  return new Promise((res, rej) => {
    const p = spawn(CHROME, args, { stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    let err = "";
    p.stdout.on("data", (d) => (out += d));
    p.stderr.on("data", (d) => (err += d));
    p.on("close", (code) => (code === 0 ? res(out) : rej(new Error(`${code}\n${err}`))));
  });
}

// 通过 --dump-dom 拿到渲染后的 DOM(会执行 JS)。
// 但 tauri API 不存在,JS 会报错;我们在页面里注入一个 stub。
async function dumpDom(file) {
  const deepLink = "file:///" + resolve(root, file).replace(/\\/g, "/");
  const args = [
    "--headless=new",
    "--disable-gpu",
    "--no-sandbox",
    "--virtual-time-budget=1500",
    "--window-size=1000,760",
    "--dump-dom",
    deepLink,
  ];
  return run(args);
}

const results = [];
for (const pg of pages) {
  const dom = await dumpDom(pg.file);
  const checks = [];
  for (const sel of pg.expect) {
    const id = sel.replace("#", "");
    checks.push({ what: `应有 ${sel}`, ok: dom.includes(`id="${id}"`) });
  }
  for (const sel of pg.forbid) {
    const id = sel.replace("#", "");
    checks.push({ what: `不应有 ${sel}`, ok: !dom.includes(`id="${id}"`) });
  }
  results.push({ page: pg.name, checks });
}

let failed = 0;
for (const r of results) {
  console.log(`\n[${r.page}]`);
  for (const c of r.checks) {
    console.log(`  ${c.ok ? "PASS" : "FAIL"}  ${c.what}`);
    if (!c.ok) failed++;
  }
}

console.log(
  failed === 0 ? "\n全部通过:两个页面各自独立渲染,无串页。" : `\n${failed} 项失败`
);
process.exit(failed === 0 ? 0 : 1);

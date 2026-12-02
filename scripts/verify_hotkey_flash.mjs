#!/usr/bin/env node
// 首次呼出闪退的端到端复现。
//
// 症状:第一次按 Alt+Space 时窗口闪一下就消失,第二次正常。
// 根因:show_launcher 里 panel_mode 置 true 的时机早于窗口真正获得焦点,
//      首次显示时 Windows 投递的 Focused(false) 被当成"用户点了别处"。
//
// 这个脚本做真实验证:启动打包版 → 用 Win32 合成两次 Alt+Space →
// 检查日志里"已隐藏"出现了几次。修复后首次不应出现隐藏。

import { spawn, spawnSync } from "node:child_process";
import { resolve } from "node:path";
import { existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";

const EXE = resolve("dist/OmniLaunch/OmniLaunch.exe");
const LOG = resolve("hotkey-test.log");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// 用 PowerShell 发 Alt+Space。keybd_event 比 SendInput 简单且同样有效。
const PS_SEND_HOTKEY = `
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class HK {
  [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
  public static void AltSpace() {
    keybd_event(0x12, 0, 0, UIntPtr.Zero);          // ALT down
    keybd_event(0x20, 0, 0, UIntPtr.Zero);          // SPACE down
    System.Threading.Thread.Sleep(30);
    keybd_event(0x20, 0, 2, UIntPtr.Zero);          // SPACE up
    keybd_event(0x12, 0, 2, UIntPtr.Zero);          // ALT up
  }
}
"@
[HK]::AltSpace()
`;

function sendHotkey() {
  const r = spawnSync("powershell", ["-NoProfile", "-Command", PS_SEND_HOTKEY], {
    encoding: "utf8",
  });
  return r.status === 0;
}

async function main() {
  if (!existsSync(EXE)) {
    console.error(`找不到 ${EXE}`);
    process.exit(1);
  }

  // 清空旧日志(否则上一轮的计数会混进来,导致误判)
  try {
    unlinkSync(LOG);
  } catch {}

  const app = spawn(EXE, [], {
    env: {
      ...process.env,
      RUST_LOG: "info,omnilaunch=debug",
      WEBVIEW2_USER_DATA_FOLDER: resolve(".wv2hotkey"),
    },
    stdio: ["ignore", "ignore", "pipe"],
  });

  // 收集日志(程序同时输出到 stderr 和我们的文件)
  let buf = "";
  app.stderr.on("data", (d) => (buf += d.toString()));

  console.log("等待应用启动与索引加载…");
  await sleep(22000);

  // 用对象做计数器(字符串在闭包里被 += 追加,重置外部变量不够可靠)
  const mark = { shown: 0, hidden: 0 };
  // 精确匹配:必须整行以「启动器已显示」结尾。
  // 不加这条约束的话,「启动器已显示且聚焦,按热键 → 隐藏」也会被算作一次显示。
  const countNow = (src) => ({
    shown: (src.match(/启动器已显示\s*$/gm) || []).length,
    hidden: (src.match(/启动器已隐藏\s*$/gm) || []).length,
  });
  const base = countNow(buf);

    // ---- 第 1 次呼出:必须显示且不消失 ----
  console.log("\n[第 1 次 Alt+Space — 应显示]");
  sendHotkey();
  await sleep(3000);
  let c = countNow(buf);
  const shown1 = c.shown - base.shown;
  const hidden1 = c.hidden - base.hidden;
  console.log(`  显示 ${shown1} 次,隐藏 ${hidden1} 次`);

  // ---- 第 2 次呼出:窗口已聚焦 → 应隐藏(开关行为) ----
  console.log("\n[第 2 次 Alt+Space — 应隐藏]");
  await sleep(700); // 人也需要反应时间;合成按键在远程会话下还有 ~100ms 延迟
  sendHotkey();
  await sleep(2500);
  c = countNow(buf);
  const shown2 = c.shown - base.shown;
  const hidden2 = c.hidden - base.hidden;
  console.log(`  累计:显示 ${shown2} 次,隐藏 ${hidden2} 次`);

  // ---- 第 3 次:重新显示,且不闪退 ----
  console.log("\n[第 3 次 Alt+Space — 应再次显示]");
  await sleep(700);
  sendHotkey();
  await sleep(3000);
  c = countNow(buf);
  const shown3 = c.shown - base.shown;
  const hidden3 = c.hidden - base.hidden;
  console.log(`  累计:显示 ${shown3} 次,隐藏 ${hidden3} 次`);

  const checks = [];

  // 核心:第 1 次显示后不能自己消失
  checks.push([
    "第 1 次呼出不闪退",
    hidden1 === 0 && shown1 === 1,
    `显示 ${shown1} / 隐藏 ${hidden1}`,
  ]);

  // 开关行为:第 2 次应隐藏,而不是再显示一次
  checks.push([
    "第 2 次呼出收起窗口(开关)",
    shown2 === 1 && hidden2 === 1,
    `显示 ${shown2} / 隐藏 ${hidden2}`,
  ]);

  // 第 3 次重新显示,且新显示的这一次也不会自己消失
  checks.push([
    "第 3 次可再次呼出且不闪退",
    shown3 === 2 && hidden3 === 1,
    `显示 ${shown3} / 隐藏 ${hidden3}(期望 2 / 1)`,
  ]);

  console.log("\n[结果]");
  for (const [what, ok, det] of checks) {
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${what}`);
    console.log(`         ${det}`);
  }

  app.kill();
  await sleep(500);

  // 存日志供人工检查

  writeFileSync(LOG, buf);

  const failed = checks.filter((c) => !c[1]).length;
  console.log(failed === 0 ? "\n通过。" : `\n${failed} 项失败,日志见 ${LOG}`);
  process.exit(failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});

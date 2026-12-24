// Full interaction E2E: drives real UI through the standalone CUA MCP server,
// using only the native cua API (no process spawning from the REPL).
//
// Scenario (Paint / 画图):
//   warm up sky helper -> launch_app -> bind window -> click "文本" tool on the
//   ribbon -> click canvas -> typeText -> verify via AX state -> screenshot ->
//   Alt+F4 -> dismiss save prompt ("不保存").
//
// Usage: cua_node\bin\node.exe vendor\cua\scripts\mcp-e2e-paint.mjs
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const cmd = path.join(root, "cua-mcp.cmd");
const MARK = "CUA-E2E-42";
const PAINT_ID = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\mspaint.exe";

const child = spawn("cmd", ["/c", cmd], { stdio: ["pipe", "pipe", "pipe"] });
child.stderr.setEncoding("utf8");
child.stderr.on("data", (d) => process.stderr.write(`[server] ${d}`));

let buf = "";
const pending = new Map();
let nextId = 1;
const send = (o) => child.stdin.write(JSON.stringify(o) + "\n");
child.stdout.setEncoding("utf8");
child.stdout.on("data", (d) => {
  buf += d;
  let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl).trim();
    buf = buf.slice(nl + 1);
    if (!line) continue;
    let msg;
    try { msg = JSON.parse(line); } catch { continue; }
    if (msg.method !== undefined && msg.id !== undefined) {
      console.log(`[elicitation] ${String(msg.params?.message ?? "").slice(0, 120)}`);
      const content = Object.entries(msg.params?.requestedSchema?.properties ?? {}).map(([name, def]) => ({
        name, value: def?.type === "boolean" ? "true" : "",
      }));
      send({ jsonrpc: "2.0", id: msg.id, result: { action: "accept", content } });
      continue;
    }
    if (msg.id !== undefined && pending.has(msg.id)) {
      const { resolve } = pending.get(msg.id);
      pending.delete(msg.id);
      resolve(msg);
    }
  }
});
const request = (method, params, timeoutMs = 120000) => new Promise((resolve, reject) => {
  const id = nextId++;
  const t = setTimeout(() => { pending.delete(id); reject(new Error(`timeout: ${method}`)); }, timeoutMs);
  pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
  send({ jsonrpc: "2.0", id, method, params });
});

async function js(code, timeout = 90000) {
  const r = await request("tools/call", { name: "js", arguments: { code, timeout_ms: timeout, title: "e2e" } });
  if (r.error) throw new Error(`js error: ${JSON.stringify(r.error)}`);
  const texts = (r.result?.content ?? []).filter((p) => p.type === "text").map((p) => p.text);
  const images = (r.result?.content ?? []).filter((p) => p.type === "image");
  if (r.result?.isError) throw new Error(`js tool error: ${texts.join(" ").slice(0, 800)}`);
  return { text: texts.join("\n"), images };
}
const out = (label, v) => console.log(`== ${label} ==\n  ${String(v).slice(0, 500).replace(/\n/g, "\n  ")}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const hardStop = setTimeout(() => { console.error("E2E TIMEOUT"); child.kill(); process.exit(1); }, 420000);
try {
  const init = await request("initialize", { protocolVersion: "2025-06-18", capabilities: { elicitation: {} }, clientInfo: { name: "cua-e2e", version: "0.0.1" } });
  if (init.error) throw new Error(JSON.stringify(init.error));
  send({ jsonrpc: "2.0", method: "notifications/initialized" });
  console.log("== connected ==", JSON.stringify(init.result.serverInfo));

  // 0. warm up: a light sky RPC spawns the helper; when it returns, the helper
  //    is ready and the launch_app window-opened handler can register in time.
  let r = await js(`nodeRepl.write('windows=' + (await cua.listWindows({emit:false})).length)`);
  out("warmup", r.text);
  await sleep(1500);

  // 1. launch Paint through the native API (retry once on cold-helper timing)
  r = await js(`
    try { await cua.computer.launch_app({app: ${JSON.stringify(PAINT_ID)}}); nodeRepl.write('LAUNCH OK'); }
    catch (e) {
      await new Promise(r => setTimeout(r, 4000));
      try { await cua.computer.launch_app({app: ${JSON.stringify(PAINT_ID)}}); nodeRepl.write('LAUNCH OK (retry)'); }
      catch (e2) { nodeRepl.write('ERR: ' + (e2?.message || e2)); }
    }
  `, 150000);
  out("launch", r.text);
  if (!r.text.includes("LAUNCH OK")) throw new Error("launch_app failed: " + r.text);
  await sleep(1500);

  // 2. bind the Paint window
  r = await js(`
    const wins = await cua.listWindows({emit:false});
    const w = wins.find(x => /mspaint/i.test(x.app));
    if (!w) nodeRepl.write('NO_WINDOW');
    else { globalThis.__app = await cua.getApp({windowId: w.id}); nodeRepl.write('bound window ' + w.id + ': ' + (w.title||'')); }
  `);
  out("bind", r.text);
  if (r.text.includes("NO_WINDOW")) throw new Error("Paint window not found");

  // 3. take a screenshot FIRST: Windows coordinate/element clicks need the
  //    screenshot's coordinate mapping (an AX-only observation clears it).
  r = await js(`
    const shot = await globalThis.__app.getScreenshot();
    globalThis.__shot = shot;
    nodeRepl.write('screenshot regions: ' + (Array.isArray(shot) ? shot.map(s=>s.id).join(',') : 'single'));
  `);
  out("screenshot#1", r.text + `; images: ${r.images.length}`);

  // 4. click the ribbon "文本" (Text) tool — element index from AX state
  r = await js(`
    try {
      const st = await globalThis.__app.getAXStateAndScreenshot({disableDiffing: true});
      const m = st.state.match(/^[ \\t]*(\\d+)[ \\t]+button[^\\n]*?[ \\t]文本[ \\t]*$/m);
      if (!m) throw new Error('TEXT_TOOL_NOT_FOUND');
      await globalThis.__app.click(Number(m[1]));
      nodeRepl.write('clicked text tool [' + m[1] + ']');
    } catch (e) {
      // helper's human-input guard: refresh window state, then retry once
      if (!/user input was detected/.test(String(e?.message || e))) throw e;
      await globalThis.__app.getAXStateAndScreenshot({disableDiffing: true});
      const st2 = await globalThis.__app.getAXStateAndScreenshot({disableDiffing: true});
      const m2 = st2.state.match(/^[ \\t]*(\\d+)[ \\t]+button[^\\n]*?[ \\t]文本[ \\t]*$/m);
      if (!m2) throw new Error('TEXT_TOOL_NOT_FOUND');
      await globalThis.__app.click(Number(m2[1]));
      nodeRepl.write('clicked text tool [' + m2[1] + '] (after input-guard refresh)');
    }
  `);
  out("click text tool", r.text);
  if (r.text.includes("TEXT_TOOL_NOT_FOUND")) throw new Error("text tool element not found in AX state");
  await sleep(800);

  // 5. click the canvas, then type
  r = await js(`
    await globalThis.__app.click([300, 250]);
    await globalThis.__app.typeText(${JSON.stringify("Hello from standalone CUA MCP! " + MARK)});
    const state = await globalThis.__app.getAXState({disableDiffing: true});
    nodeRepl.write(state.includes(${JSON.stringify(MARK)}) ? 'VERIFIED: text on canvas' : 'MISSING: tail=' + state.slice(-400));
  `, 120000);
  out("type+verify", r.text);
  if (!r.text.includes("VERIFIED")) throw new Error("typed text not found in AX state");

  // 5. final screenshot proof
  r = await js(`await globalThis.__app.getScreenshot(); nodeRepl.write('done');`);
  out("screenshot#2", r.text + `; images: ${r.images.length}`);

  // 6. close via Alt+F4 and dismiss the save prompt (不保存)
  r = await js(`
    await globalThis.__app.pressKey('alt+F4');
    await new Promise(r => setTimeout(r, 1500));
    const wins = await cua.listWindows({emit:false});
    const dlg = wins.find(x => /mspaint|画图/i.test((x.app||'') + (x.title||'')));
    if (!dlg) nodeRepl.write('closed cleanly');
    else {
      const app2 = await cua.getApp({windowId: dlg.id});
      await app2.getScreenshot(); // fresh coordinate mapping for the dialog window
      const state = await app2.getAXState({disableDiffing: true});
      globalThis.__dlg = app2;
      nodeRepl.write('DIALOG:\\n' + state.slice(0, 1500));
    }
  `, 150000);
  out("close", r.text);

  if (r.text.includes("DIALOG:")) {
    // The save prompt is an owned dialog ("不保存(&N)") — use its Alt+N mnemonic
    r = await js(`
      await globalThis.__dlg.pressKey('alt+n');
      await new Promise(r => setTimeout(r, 1200));
      const left = (await cua.listWindows({emit:false})).filter(w => /mspaint/i.test(w.app));
      nodeRepl.write(left.length ? 'STILL_OPEN:' + left.length : 'dismissed');
    `);
    out("dismiss", r.text);
  }
  console.log("E2E PASS");
  child.stdin.end(); child.kill();
  clearTimeout(hardStop);
  process.exit(0);
} catch (e) {
  console.error("E2E FAIL:", e.message);
  child.kill();
  clearTimeout(hardStop);
  process.exit(1);
}

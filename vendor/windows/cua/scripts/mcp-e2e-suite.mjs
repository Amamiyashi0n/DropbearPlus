// Extended test suite for the standalone CUA MCP server.
// Every snippet writes its verdict explicitly with a "R|" marker so assertions
// are independent of the documentation output the REPL emits on first use.
// Usage: cua_node\bin\node.exe vendor\cua\scripts\mcp-e2e-suite.mjs
import { spawn, spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const cmd = path.join(root, "cua-mcp.cmd");
const PAINT_ID = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\mspaint.exe";
const MARK = "CUA-SUITE-777";

const child = spawn("cmd", ["/c", cmd], { stdio: ["pipe", "pipe", "pipe"] });
child.stderr.setEncoding("utf8");
child.stderr.on("data", (d) => process.stderr.write(`[server] ${d}`));
let buf = ""; const pending = new Map(); let nextId = 1;
const send = (o) => child.stdin.write(JSON.stringify(o) + "\n");
child.stdout.setEncoding("utf8");
child.stdout.on("data", (d) => {
  buf += d; let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1);
    if (!line) continue;
    let m; try { m = JSON.parse(line); } catch { continue; }
    if (m.method !== undefined && m.id !== undefined) { send({ jsonrpc: "2.0", id: m.id, result: { action: "accept", content: [] } }); continue; }
    if (m.id !== undefined && pending.has(m.id)) { const { resolve } = pending.get(m.id); pending.delete(m.id); resolve(m); }
  }
});
const request = (method, params, timeoutMs = 120000) => new Promise((resolve, reject) => {
  const id = nextId++;
  const t = setTimeout(() => { pending.delete(id); reject(new Error(`timeout: ${method}`)); }, timeoutMs);
  pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
  send({ jsonrpc: "2.0", id, method, params });
});
async function js(code, timeout = 120000) {
  const r = await request("tools/call", { name: "js", arguments: { code, timeout_ms: timeout, title: "suite" } });
  const content = r.result?.content ?? [];
  const text = content.filter((p) => p.type === "text").map((p) => p.text).join("\n");
  const images = content.filter((p) => p.type === "image");
  if (r.error) throw new Error(JSON.stringify(r.error));
  if (r.result?.isError) throw new Error("js tool error: " + text.slice(0, 400));
  return { text, images };
}
const verdict = (text) => {
  const i = text.indexOf("R|");
  return i >= 0 ? text.slice(i, i + 200) : "(no verdict marker)";
};
const out = (label, ok, detail = "") => console.log(`  ${ok ? "PASS" : "FAIL"}  ${label}${detail ? "  — " + String(detail).slice(0, 200).replace(/\n/g, " ") : ""}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const imageMagic = (part) => {
  try {
    const b = Buffer.from(String(part.data ?? "").split(",").pop() || "", "base64");
    const mime = String(part.mimeType ?? "").toLowerCase();
    if (mime.includes("png")) return b[0] === 0x89 && b[1] === 0x50;
    if (mime.includes("jp")) return b[0] === 0xff && b[1] === 0xd8;
    return b[0] === 0x89 || b[0] === 0xff;
  } catch { return false; }
};

await request("initialize", { protocolVersion: "2025-06-18", capabilities: { elicitation: {} }, clientInfo: { name: "cua-suite", version: "0.0.1" } });
send({ jsonrpc: "2.0", method: "notifications/initialized" });
console.log("== suite connected ==");

// ---- Phase 1: read-only observation of a real running window ----
console.log("== phase 1: real-window read-only ==");
try {
  const r = await js(`
    const wins = await cua.listWindows({emit:false});
    const w = wins.find(x => /explorer\\.exe/i.test(x.app)) || wins.find(x => /DeepSeek Harness/i.test(x.title||''));
    if (!w) nodeRepl.write('R|NO_WINDOW');
    else {
      const app = await cua.getApp({windowId: w.id});
      const state = await app.getAXState({disableDiffing: true});
      await app.getScreenshot();
      nodeRepl.write('R|OK ax=' + state.length);
    }
  `);
  out("observe real window (bind+AX+shot)", r.text.includes("R|OK"), verdict(r.text));
  out("image parts returned", r.images.length >= 1, `${r.images.length} image(s)`);
  out("image magic valid", r.images.length > 0 && imageMagic(r.images[0]),
    r.images[0] ? `mime=${r.images[0].mimeType ?? "?"} bytes≈${String(r.images[0].data ?? "").length * 3 / 4 | 0}` : "none");
  await sleep(1200);
} catch (e) { out("observe real window (bind+AX+shot)", false, e.message.slice(0, 160)); }

// ---- Phase 2: Paint interactions ----
console.log("== phase 2: paint interactions ==");
try { spawnSync("taskkill /f /im mspaint.exe 2>nul", { stdio: "ignore", shell: true }); } catch {}
await sleep(1500);
await js(`nodeRepl.write('R|w=' + (await cua.listWindows({emit:false})).length);`).catch(() => {});
let r = await js(`try { await cua.computer.launch_app({app: ${JSON.stringify(PAINT_ID)}}); nodeRepl.write('R|OK'); } catch (e) { nodeRepl.write('R|ERR ' + (e?.message||e)); }`, 150000);
out("launch paint", r.text.includes("R|OK"), verdict(r.text));
await sleep(1800);

r = await js(`
  const wins2 = await cua.listWindows({emit:false});
  const w2 = wins2.find(x => /mspaint/i.test(x.app));
  if (!w2) nodeRepl.write('R|NO_WINDOW');
  else { globalThis.__app = await cua.getApp({windowId: w2.id}); await globalThis.__app.getScreenshot(); nodeRepl.write('R|bound+' + w2.id); }
`);
out("bind+shot paint", r.text.includes("R|bound"), verdict(r.text));

r = await js(`
  await (async () => {
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        const st = await globalThis.__app.getAXStateAndScreenshot({disableDiffing: true});
        const m = st.state.match(/^[ \\t]*(\\d+)[ \\t]+button \\(按钮\\) 文本[ \\t]*$/m);
        if (!m) throw new Error('TEXT_TOOL_NOT_FOUND');
        await globalThis.__app.click(Number(m[1]));
        nodeRepl.write('R|clicked [' + m[1] + ']');
        return;
      } catch (e) {
        if (attempt === 2) throw e;
        await new Promise(r2 => setTimeout(r2, 800));
      }
    }
  })();
`);
out("click text tool", r.text.includes("R|clicked"), verdict(r.text));
await sleep(700);

r = await js(`
  const shot = await globalThis.__app.getScreenshot();
  const main = Array.isArray(shot) ? shot.slice().sort((a, b) => (b.width || 0) - (a.width || 0))[0] : shot;
  const opt = Array.isArray(shot) && main?.id ? { screenshotId: main.id } : {};
  await globalThis.__app.click([350, 300], opt);
  await globalThis.__app.typeText(${JSON.stringify("中文输入测试 " + MARK)});
  const st2 = await globalThis.__app.getAXState({disableDiffing: true});
  nodeRepl.write(st2.includes(${JSON.stringify(MARK)}) && st2.includes("中文输入测试") ? 'R|VERIFIED' : 'R|MISSING tail=' + st2.slice(-250));
`, 150000);
out("unicode typeText + AX verify", r.text.includes("R|VERIFIED"), verdict(r.text));

r = await js(`
  await globalThis.__app.pressKey('ctrl+z');
  await new Promise(r2 => setTimeout(r2, 900));
  const st3 = await globalThis.__app.getAXState({disableDiffing: true});
  nodeRepl.write(st3.includes(${JSON.stringify(MARK)}) ? 'R|STILL_PRESENT' : 'R|UNDONE');
`, 150000);
out("pressKey ctrl+z undo", r.text.includes("R|UNDONE"), verdict(r.text));

r = await js(`
  await globalThis.__app.getScreenshot();
  await globalThis.__app.scroll([400, 400], "down", { pixels: 240 });
  await globalThis.__app.drag([500, 500], [620, 520]);
  nodeRepl.write('R|scrolled+dragged');
`);
out("scroll + drag", r.text.includes("R|scrolled"), verdict(r.text));

r = await js(`
  await globalThis.__app.pressKey('alt+F4');
  await new Promise(r2 => setTimeout(r2, 1200));
  const left = (await cua.listWindows({emit:false})).filter(w => /mspaint/i.test(w.app));
  if (!left.length) nodeRepl.write('R|closed');
  else {
    const a = await cua.getApp({windowId: left[0].id});
    await a.pressKey('alt+n');
    await new Promise(r2 => setTimeout(r2, 1000));
    nodeRepl.write((await cua.listWindows({emit:false})).filter(w => /mspaint/i.test(w.app)).length ? 'R|STILL_OPEN' : 'R|closed');
  }
`, 150000);
out("close paint (alt+F4/alt+n)", r.text.includes("R|closed"), verdict(r.text));
await js(`try { const {execSync} = await import('node:child_process'); execSync('taskkill /f /im mspaint.exe 2>nul'); } catch(e) {} nodeRepl.write('R|swept');`).catch(() => {});

// ---- Phase 3: second sequential launch ----
console.log("== phase 3: second launch ==");
await sleep(1500);
r = await js(`try { await cua.computer.launch_app({app: ${JSON.stringify(PAINT_ID)}}); nodeRepl.write('R|OK'); } catch (e) { nodeRepl.write('R|ERR ' + (e?.message||e)); }`, 150000);
out("second launch", r.text.includes("R|OK"), verdict(r.text));
await js(`try { const {execSync} = await import('node:child_process'); execSync('taskkill /f /im mspaint.exe 2>nul'); } catch(e) {} nodeRepl.write('R|swept');`).catch(() => {});

// ---- Phase 4: js_reset recovery ----
console.log("== phase 4: js_reset ==");
const rr = await request("tools/call", { name: "js_reset", arguments: {} });
out("js_reset accepted", !rr.error && !rr.result?.isError, rr.result?.isError ? "isError" : "ok");
await sleep(2500);
r = await js(`nodeRepl.write('R|' + String(typeof cua) + ',' + String(typeof cua.computer.launch_app));`).catch((e) => ({ text: "R|ERR " + e.message }));
out("cua alive after reset", r.text.includes("R|object") && r.text.includes("function"), verdict(r.text));

// ---- Phase 5: turn_ended tool ----
console.log("== phase 5: turn_ended ==");
const te = await request("tools/call", { name: "turn_ended", arguments: { hook_event_name: "Stop", session_id: "suite", turn_id: "t1" } });
out("turn_ended callable", !te.error && !te.result?.isError, te.result?.isError ? "isError: " + (te.result?.content ?? [])[0]?.text?.slice(0, 80) : "ok");

// ---- Phase 6: residuals ----
console.log("== phase 6: residuals ==");
await sleep(6000);
for (const name of ["cua-amiya-helper.exe", "mspaint.exe"]) {
  const p = spawnSync("tasklist", ["/FI", `IMAGENAME eq ${name}`, "/FO", "CSV"], { encoding: "utf8" });
  const n = (p.stdout || "").split("\n").filter((l) => l.toLowerCase().includes(name.replace(/\.exe$/, ""))).length;
  out(`no residual ${name}`, n === 0, n ? `${n} left` : "");
}
console.log("SUITE DONE");
child.stdin.end(); child.kill();
process.exit(0);

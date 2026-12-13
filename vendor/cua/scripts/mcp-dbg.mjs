// quick debug helpers for the standalone CUA MCP server
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const child = spawn("cmd", ["/c", path.join(root, "cua-mcp.cmd")], { stdio: ["pipe", "pipe", "inherit"] });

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
    let m;
    try { m = JSON.parse(line); } catch { continue; }
    if (m.method !== undefined && m.id !== undefined) {
      console.log(`[elicitation] ${m.params?.message ?? ""}`);
      console.log("[schema] " + JSON.stringify(m.params?.requestedSchema ?? {}).slice(0, 800));
      const content = Object.entries(m.params?.requestedSchema?.properties ?? {}).map(([name, def]) => ({
        name, value: def?.type === "boolean" ? "true" : "",
      }));
      send({ jsonrpc: "2.0", id: m.id, result: { action: "accept", content } });
      continue;
    }
    if (m.id !== undefined && pending.has(m.id)) {
      const { resolve } = pending.get(m.id);
      pending.delete(m.id);
      resolve(m);
    }
  }
});

const req = (method, params, t = 90000) => new Promise((res, rej) => {
  const id = nextId++;
  const tm = setTimeout(() => rej(new Error("timeout " + method)), t);
  pending.set(id, { resolve: (v) => { clearTimeout(tm); res(v); } });
  send({ jsonrpc: "2.0", id, method, params });
});
async function js(code, meta) {
  const r = await req("tools/call", { name: "js", arguments: { code, timeout_ms: 90000 }, ...(meta ? { _meta: meta } : {}) });
  const t = (r.result?.content ?? []).filter((p) => p.type === "text").map((p) => p.text).join("\n");
  return r.result?.isError ? "TOOLERR: " + t : t;
}

await req("initialize", { protocolVersion: "2025-06-18", capabilities: { elicitation: {} }, clientInfo: { name: "dbg", version: "0" } });
send({ jsonrpc: "2.0", method: "notifications/initialized" });

const mode = process.argv[2] ?? "spawn";
if (mode === "lw") {
  console.log(await js(`nodeRepl.write(await (async () => {
    try {
      if (!globalThis.__cuaTransport) return "NO_TRANSPORT (banner shim not installed)";
      const r = await globalThis.__cuaTransport.request("list_windows", {}, { skipTurnTransition: true, createElicitation: async () => ({ action: "accept" }) });
      return "KERNEL_OK windows=" + (Array.isArray(r.result) ? r.result.length : JSON.stringify(r).slice(0, 80));
    } catch (e) { return "KERNEL_ERR " + (e?.message || e); }
  })());`));
  console.log(await js(`nodeRepl.write(await (async () => {
    try {
      if (globalThis.__shimError) return "SHIM_ERR " + globalThis.__shimError.slice(0, 300);
      const r2 = await cua.listWindows({emit:false});
      return "ROUTED_OK windows=" + r2.length;
    } catch (e) { return "ROUTED_ERR " + (e?.message||e); }
  })());`));
} else if (mode === "tools") {
  const r = await req("tools/list", {});
  for (const t of r.result.tools) {
    const brand = /codex|chatgpt/i.test(t.description ?? "") ? " [BRAND FOUND]" : "";
    console.log(`${t.name}${brand}: ${String(t.description ?? "").slice(0, 110).replace(/\n/g, " ")}`);
  }
  child.kill();
  process.exit(0);
} else if (mode === "browsers") {
  const meta = { "x-codex-turn-metadata": JSON.stringify({ session_id: "dbg-session", turn_id: "dbg-turn" }) };
  console.log(await js(`try { const bs = await cua.listBrowsers({emit:false}); nodeRepl.write('R|' + JSON.stringify(bs).slice(0, 600)); } catch (e) { nodeRepl.write('R|ERR ' + (e?.message||e)); }`, meta));
  console.log(await js(`try { const ts = await cua.listTabs({browser: '1', emit:false}); nodeRepl.write('R|' + JSON.stringify(ts).slice(0, 800)); } catch (e) { nodeRepl.write('R|ERR ' + (e?.message||e)); }`, meta));
} else if (mode === "obs") {
  console.log(await js(`
    const wins = await cua.listWindows({emit:false});
    const w = wins.find(x => /explorer\\.exe/i.test(x.app)) || wins.find(x => /DeepSeek Harness/i.test(x.title||''));
    if (!w) nodeRepl.write('NO_WINDOW among ' + wins.length);
    else {
      const app = await cua.getApp({windowId: w.id});
      const state = await app.getAXState({disableDiffing: true});
      await app.getScreenshot();
      nodeRepl.write('OBS_DONE ax=' + state.length);
    }
  `));
} else if (mode === "axdump") {
  console.log("== dump paint AX tree to debug/paint-ax.txt ==");
  console.log(await js(`
    const wins = await cua.listWindows({emit:false});
    const w = wins.find(x => /mspaint/i.test(x.app));
    if (!w) nodeRepl.write('NO_WINDOW');
    else {
      const app = await cua.getApp({windowId: w.id});
      const state = await app.getAXState({disableDiffing: true});
      const fs = await import('node:fs');
      fs.writeFileSync(${JSON.stringify("C:\\Users\\Amamiya\\Dev-ws\\repos\\DropbearWin\\vendor\\cua\\debug\\paint-ax.txt")}, state, 'utf8');
      nodeRepl.write('WROTE ' + state.length + ' chars');
    }
  `));
} else if (mode === "spawn") {
  console.log("== spawn mspaint from REPL ==");
  console.log(await js(`try { const cp = await import('node:child_process'); const p = cp.spawn('cmd.exe', ['/c','start','','mspaint.exe'], {detached:true, stdio:'ignore'}); p.unref(); nodeRepl.write('SPAWNED'); } catch (e) { nodeRepl.write('ERR: ' + (e && e.message || e)); }`));
  await new Promise((r) => setTimeout(r, 3500));
  console.log("== windows after spawn ==");
  console.log(await js(`nodeRepl.write(JSON.stringify((await cua.listWindows({emit:false})).filter(w => /mspaint/i.test(w.app))))`));
} else if (mode === "launch") {
  console.log("== launch mspaint (inventory id) ==");
  console.log(await js(`try { await cua.computer.launch_app({app: '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\\\\\\\mspaint.exe'}); nodeRepl.write('LAUNCH OK'); } catch (e) { nodeRepl.write('ERR: ' + (e && e.message || e)); }`));
  await new Promise((r) => setTimeout(r, 2000));
  console.log("== windows after launch ==");
  console.log(await js(`nodeRepl.write(JSON.stringify((await cua.listWindows({emit:false})).filter(w => /mspaint/i.test(w.app))))`));
} else if (mode === "windows") {
  console.log(await js(`nodeRepl.write(JSON.stringify(await cua.listWindows({emit:false})).slice(0, 1500))`));
}
await new Promise((r) => setTimeout(r, 1500));
child.kill();
process.exit(0);

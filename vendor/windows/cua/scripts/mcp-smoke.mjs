// End-to-end smoke test for the standalone CUA MCP server.
// Exercises the exact entry point an MCP client would use: cmd /c cua-mcp.cmd
// Usage (any Node >= 18, or the vendored cua_node runtime):
//   cua_node\bin\node.exe vendor\cua\scripts\mcp-smoke.mjs [--deep]
import { spawn, spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const cmd = path.join(root, "cua-mcp.cmd");
const deep = process.argv.includes("--deep");

const child = spawn("cmd", ["/c", cmd], { stdio: ["pipe", "pipe", "pipe"] });
child.stderr.setEncoding("utf8");
child.stderr.on("data", (d) => process.stderr.write(`[server] ${d}`));

let buf = "";
const pending = new Map();
let nextId = 1;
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
    if (msg.id !== undefined && pending.has(msg.id)) {
      const { resolve } = pending.get(msg.id);
      pending.delete(msg.id);
      resolve(msg);
    }
  }
});
const send = (o) => child.stdin.write(JSON.stringify(o) + "\n");
const request = (method, params, timeoutMs = 90000) => new Promise((resolve, reject) => {
  const id = nextId++;
  const t = setTimeout(() => { pending.delete(id); reject(new Error(`timeout: ${method}`)); }, timeoutMs);
  pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
  send({ jsonrpc: "2.0", id, method, params });
});

function resultSummary(resp) {
  if (resp.error) return `ERROR ${JSON.stringify(resp.error)}`;
  const parts = [];
  for (const p of resp.result?.content ?? []) {
    let text = p.text ?? JSON.stringify(p);
    if (text.length > 1200) text = `<${text.length} chars: ${text.slice(0, 300)}…>`;
    parts.push(text);
  }
  return `${resp.result?.isError ? "[isError] " : ""}${parts.join(" | ") || JSON.stringify(resp.result?.structuredContent ?? {})}`;
}

const hardStop = setTimeout(() => { console.error("SMOKE TIMEOUT"); child.kill(); process.exit(1); }, 200000);
try {
  const init = await request("initialize", {
    protocolVersion: "2025-06-18", capabilities: {},
    clientInfo: { name: "cua-standalone-smoke", version: "0.0.1" },
  });
  if (init.error) throw new Error(JSON.stringify(init.error));
  console.log("== initialize ==", JSON.stringify(init.result.serverInfo));
  send({ jsonrpc: "2.0", method: "notifications/initialized" });

  const tools = await request("tools/list", {});
  console.log("== tools ==", tools.result.tools.map((t) => t.name).join(", "));

  const steps = [
    ["typeof cua", "nodeRepl.write(String(typeof cua))"],
    ["cua keys", "nodeRepl.write(Object.keys(cua).sort().join(','))"],
    ["computer target", "nodeRepl.write(String(cua.computer ? cua.computer.target : null))"],
  ];
  if (deep) {
    steps.push(["listWindows", "nodeRepl.write(JSON.stringify(await cua.listWindows()).slice(0,900))"]);
    steps.push(["listApps count", "const a = await cua.listApps(); nodeRepl.write('apps=' + a.length + ' running=' + a.filter(x=>x.isRunning).map(x=>x.displayName).join('/'))"]);
    steps.push(["getState", "const s = await cua.getState({emit:false}); nodeRepl.write(JSON.stringify({apps:(s.apps||[]).length, errors:s.errors||[]}))"]);
  }
  for (const [label, code] of steps) {
    const r = await request("tools/call", { name: "js", arguments: { code } });
    console.log(`== ${label} ==`);
    console.log("  " + resultSummary(r));
    if (r.error || r.result?.isError) throw new Error(`${label} failed`);
  }
  console.log("SMOKE PASS");
  child.stdin.end();
  child.kill();
  clearTimeout(hardStop);

  if (deep) {
    await sleep(3000);
    for (const name of ["cua-amiya-helper.exe", "cua-amiya-helper-swift.exe"]) {
      let lines = [];
      try {
        const r = spawnSync("wmic", ["process", "where", `name='${name}'`, "get", "ExecutablePath", "/format:csv"], { encoding: "utf8" });
        lines = (r.stdout || "").split("\n").filter((l) => l.includes(name.replace(/\.exe$/, "")) && l.includes(root));
      } catch {}
      console.log(`== residual ${name} (ours) ==`, lines.length ? `${lines.length} left` : "none");
    }
  }
  process.exit(0);
} catch (e) {
  console.error("SMOKE FAIL:", e.message);
  child.kill();
  clearTimeout(hardStop);
  process.exit(1);
}

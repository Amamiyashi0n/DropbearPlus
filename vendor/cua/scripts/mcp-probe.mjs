// Direct probe: spawns node_repl.exe itself (bypassing cua-repl's launcher) so we can
// pass CLI args like --disable-sandbox, while reusing @oai/cua-repl's env builder.
// Usage: node.exe mcp-probe.mjs [--node-repl-arg=X ...] [--raw] [--deep]
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const binDir = path.join(root, "cua_node", "bin");
const nodeReplExe = path.join(binDir, "node_repl.exe");
const cuaReplDir = path.join(binDir, "node_modules", "@oai", "cua-repl");
const instructionsDir = pathToFileURL(path.join(cuaReplDir, "instructions") + path.sep);

const replArgs = [];
const raw = process.argv.includes("--raw");
const deep = process.argv.includes("--deep");
for (const a of process.argv) if (a.startsWith("--node-repl-arg=")) replArgs.push(a.slice("--node-repl-arg=".length));

const { create_launch_environment } = await import(pathToFileURL(path.join(cuaReplDir, "dist", "lib", "js", "oai_js_cua_repl", "src", "environment.js")));
// NOTE: environment.js resolves "#instructions/*" via the package import map, so we must
// import it through package resolution, not by file URL.
const env = create_launch_environment({
  env: {
    ...process.env,
    CUA_REPL_NODE_REPL_PATH: nodeReplExe,
    CUA_REPL_ENABLED_SURFACES: process.env.CUA_REPL_ENABLED_SURFACES || "computer",
    CUA_REPL_BROWSER_ENV: process.env.CUA_REPL_BROWSER_ENV || "codex-app",
    NODE_REPL_NODE_MODULE_DIRS: path.join(binDir, "node_modules"),
    NODE_REPL_TRUSTED_CODE_PATHS: path.join(binDir, "node_modules"),
    NODE_REPL_NODE_PATH: path.join(binDir, "node.exe"),
    NODE_REPL_DISABLE_ANALYTICS: "1",
  },
  instructions_directory: instructionsDir,
  platform: process.platform,
});
console.error(`[probe] spawning ${nodeReplExe} ${replArgs.join(" ")}`);

const child = spawn(nodeReplExe, replArgs, { env, stdio: ["pipe", "pipe", "pipe"] });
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
    try { msg = JSON.parse(line); } catch { console.log("[non-json]", line.slice(0, 200)); continue; }
    if (msg.id !== undefined && pending.has(msg.id)) {
      const { resolve } = pending.get(msg.id);
      pending.delete(msg.id);
      resolve(msg);
    } else console.log("[notification]", JSON.stringify(msg).slice(0, 200));
  }
});
const send = (o) => child.stdin.write(JSON.stringify(o) + "\n");
const request = (method, params, timeoutMs = 90000) => new Promise((resolve, reject) => {
  const id = nextId++;
  const t = setTimeout(() => { pending.delete(id); reject(new Error(`timeout: ${method}`)); }, timeoutMs);
  pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
  send({ jsonrpc: "2.0", id, method, params });
});

const hardStop = setTimeout(() => { console.error("PROBE TIMEOUT"); child.kill(); process.exit(1); }, 200000);
try {
  const init = await request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "cua-probe", version: "0.0.1" } });
  console.log("== initialize ==", JSON.stringify(init.result.serverInfo));
  send({ jsonrpc: "2.0", method: "notifications/initialized" });
  const steps = [
    ["typeof cua", "nodeRepl.write(String(typeof cua))"],
    ["cua keys", "nodeRepl.write(Object.keys(cua).sort().join(','))"],
    ["computer target", "nodeRepl.write(String(cua.computer ? cua.computer.target : null))"],
  ];
  if (deep) {
    steps.push(["listApps", "JSON.stringify(await cua.listApps()).slice(0,900)"]);
    steps.push(["getState", "const s = await cua.getState(); JSON.stringify({keys:Object.keys(s), apps:(s.apps||[]).length, errors:s.errors})"]);
  }
  for (const [label, code] of steps) {
    const r = await request("tools/call", { name: "js", arguments: { code } });
    console.log(`== ${label} ==${r.result?.isError ? " (isError)" : ""}`);
    console.log(raw ? JSON.stringify(r) : JSON.stringify(r.result ?? r.error));
  }
  console.log("PROBE DONE");
  child.kill();
  clearTimeout(hardStop);
  process.exit(0);
} catch (e) {
  console.error("PROBE FAIL:", e.message);
  child.kill();
  clearTimeout(hardStop);
  process.exit(1);
}

// Bisects the worker-spawn difference: windowsHide / unref / request meta.
import { spawn, execSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const helper = path.join(root, "cua_node", "bin", "node_modules", "@oai", "sky", "bin", "windows", "cua-amiya-helper.exe");
const PAINT_ID = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\mspaint.exe";

const variants = [
  ["plain", {}],
  ["windowsHide", { windowsHide: true }],
  ["unref", { unref: true }],
  ["windowsHide+unref", { windowsHide: true, unref: true }],
  ["meta", { meta: { "x-oai-cua-request-budget-ms": 10000 } }],
];

for (const [label, cfg] of variants) {
  try { execSync("taskkill /f /im mspaint.exe 2>nul", { stdio: "ignore", shell: true }); } catch {}
  await new Promise((r) => setTimeout(r, 1200));
  const child = spawn(helper, ["--parent-pid", String(process.pid)], {
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: !!cfg.windowsHide,
    env: { ...process.env, CODEX_CLI_PATH: path.join(root, "host", "cua-amiya-host.exe") },
  });
  if (cfg.unref) { child.unref(); ["stdin", "stdout", "stderr"].forEach((s) => child[s]?.unref?.()); }
  child.stderr.setEncoding("utf8"); let err = ""; child.stderr.on("data", (d) => { err += d; });
  let buf = ""; const pending = new Map(); let nextId = 1;
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (d) => {
    buf += d; let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1);
      if (!line) continue;
      let m; try { m = JSON.parse(line); } catch { continue; }
      if (typeof m.id === "number" && pending.has(m.id)) { const { resolve } = pending.get(m.id); pending.delete(m.id); resolve(m); }
    }
  });
  const call = (method, params, meta, timeout = 25000) => new Promise((resolve, reject) => {
    const id = nextId++;
    const t = setTimeout(() => { pending.delete(id); reject(new Error("TIMEOUT")); }, timeout);
    pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
    const req = { window_protocol_version: 1, id, method, params };
    if (meta) req.meta = meta;
    child.stdin.write(JSON.stringify(req) + "\n");
  });
  const t0 = Date.now();
  let out;
  try {
    const r = await call("list_windows", {}, cfg.meta);
    out = `OK (${(Array.isArray(r.result) ? r.result : []).length} windows)`;
  } catch (e) { out = e.message; }
  console.log(`  [${label}] list_windows (${Date.now() - t0}ms): ${out}${err ? " stderr:" + err.slice(0, 100) : ""}`);
  child.stdin.end(); child.kill();
}
try { execSync("taskkill /f /im mspaint.exe 2>nul", { stdio: "ignore", shell: true }); } catch {}
process.exit(0);

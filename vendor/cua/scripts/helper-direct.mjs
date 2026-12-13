// Direct helper driver: speaks the raw JSON-line protocol to
// cua-amiya-helper.exe, bypassing sky/node_repl entirely (diagnosis only).
// Usage: node.exe helper-direct.mjs [launches]
import { spawn, execSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const helper = path.join(root, "cua_node", "bin", "node_modules", "@oai", "sky", "bin", "windows", "cua-amiya-helper.exe");
const PAINT_ID = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\mspaint.exe";
const N = Number(process.argv[2] ?? 5);

const child = spawn(helper, ["--parent-pid", String(process.pid)], {
  stdio: ["pipe", "pipe", "pipe"],
  env: { ...process.env, CODEX_CLI_PATH: path.join(root, "host", "cua-amiya-host.exe") },
});
child.stderr.setEncoding("utf8");
child.stderr.on("data", (d) => process.stderr.write(`[helper:stderr] ${d}`));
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
    let m; try { m = JSON.parse(line); } catch { console.log("[helper:nonjson]", line.slice(0, 200)); continue; }
    if (typeof m.id === "number" && pending.has(m.id)) {
      const { resolve } = pending.get(m.id);
      pending.delete(m.id);
      resolve(m);
    } else {
      console.log("[helper:notify]", JSON.stringify(m).slice(0, 220));
    }
  }
});
const call = (method, params, timeout = 30000) => new Promise((resolve, reject) => {
  const id = nextId++;
  const t = setTimeout(() => { pending.delete(id); reject(new Error(`local timeout: ${method}`)); }, timeout);
  pending.set(id, { resolve: (v) => { clearTimeout(t); resolve(v); } });
  child.stdin.write(JSON.stringify({ window_protocol_version: 1, id, method, params }) + "\n");
});
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

try {
  const t0 = Date.now();
  const lw = await call("list_windows", {}, 60000);
  console.log(`list_windows ok in ${Date.now() - t0}ms: ${(Array.isArray(lw.result) ? lw.result : []).length ?? "?"} windows`);
} catch (e) {
  console.log("list_windows failed:", e.message);
}

for (let i = 1; i <= N; i++) {
  try { execSync("taskkill /f /im mspaint.exe 2>nul", { stdio: "ignore" }); } catch {}
  await sleep(1500);
  const t0 = Date.now();
  try {
    const r = await call("launch_app", { app: PAINT_ID }, 30000);
    const ok = !r.error;
    console.log(`launch #${i} (${Date.now() - t0}ms): ${ok ? "OK" : JSON.stringify(r.error).slice(0, 200)}`);
  } catch (e) {
    console.log(`launch #${i} (${Date.now() - t0}ms): ${e.message}`);
  }
}
try { execSync("taskkill /f /im mspaint.exe 2>nul", { stdio: "ignore" }); } catch {}
child.stdin.end();
child.kill();
process.exit(0);

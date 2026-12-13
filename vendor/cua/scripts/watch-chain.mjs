// Reproduces the worker-chain list_windows timeout while sampling helper/host
// process liveness every 500ms.
import { spawn, execSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const node = path.join(root, "cua_node", "bin", "node.exe");
const dbg = path.join(root, "scripts", "mcp-dbg.mjs");

const child = spawn(node, [dbg, "obs"], { stdio: ["ignore", "pipe", "pipe"] });
child.stdout.setEncoding("utf8"); child.stderr.setEncoding("utf8");
child.stdout.on("data", () => {}); child.stderr.on("data", () => {});
const sample = () => {
  try {
    const out = execSync(`wmic process where "name like 'cua-amiya%' or name='codex.exe'" get Name,ProcessId,ParentProcessId /format:csv`, { encoding: "utf8", timeout: 8000 });
    const rows = out.split("\n").filter((l) => /cua-amiya|codex\.exe/.test(l) && !l.startsWith("Node")).map((l) => "    " + l.trim().replace(/DESKTOP-2G8K68Q,/g, "").slice(0, 150));
    console.log(`  [t+${String(Date.now() - t0).padStart(5)}ms] ${rows.length ? rows.join("\n    ") : "(no cua-amiya/codex processes)"}`);
  } catch { console.log("  sample failed"); }
};
const t0 = Date.now();
const iv = setInterval(sample, 1500);
sample();
child.on("exit", () => { clearInterval(iv); console.log(`dbg exited after ${Date.now() - t0}ms`); process.exit(0); });
setTimeout(() => { clearInterval(iv); child.kill(); process.exit(0); }, 120000);

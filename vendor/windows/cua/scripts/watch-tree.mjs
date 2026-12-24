// Runs dbg lw while sampling the full vendor process tree twice per second.
import { spawn, execSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const node = path.join(root, "cua_node", "bin", "node.exe");
const child = spawn(node, [path.join(root, "scripts", "mcp-dbg.mjs"), "lw"], { stdio: ["ignore", "pipe", "pipe"] });
child.stdout.setEncoding("utf8"); child.stderr.setEncoding("utf8");
let last = "";
child.stdout.on("data", () => {}); child.stderr.on("data", () => {});
const t0 = Date.now();
const iv = setInterval(() => {
  try {
    const out = execSync(`wmic process where "ExecutablePath like '%DropbearWin%vendor%' or name like 'cua-amiya%'" get Name,ProcessId,ParentProcessId,CommandLine /format:csv`, { encoding: "utf8", timeout: 8000 });
    const rows = out.split("\n").filter((l) => /node|cua-amiya/.test(l) && !l.startsWith("Node"))
      .map((l) => l.trim().replace(/DESKTOP-2G8K68Q,/g, "").replace(/C:\\Users\\Amamiya\\Dev-ws\\repos\\DropbearWin\\vendor\\cua\\/g, "…/").slice(0, 190));
    const snap = rows.join("\n    ");
    if (snap !== last) { console.log(`[t+${String(Date.now() - t0).padStart(5)}ms]\n    ${snap || "(none)"}`); last = snap; }
  } catch {}
}, 700);
child.on("exit", () => { clearInterval(iv); console.log(`done ${Date.now() - t0}ms`); process.exit(0); });
setTimeout(() => { clearInterval(iv); child.kill(); process.exit(0); }, 60000);

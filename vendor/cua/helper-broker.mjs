// cua-amiya helper broker: a plain-process host for codex-amiya-helper.exe.
// Each TCP connection gets one fresh helper process; stdio is bridged raw.
// The helper only behaves correctly when spawned from an ordinary process
// chain (not from node_repl's kernel/worker), so the broker owns the spawn.
// Usage: node.exe helper-broker.mjs <helperExe> <port>
import { spawn } from "node:child_process";
import { createServer } from "node:net";

const [, , helperExe, portArg] = process.argv;
const port = Number(portArg) || 0;

const server = createServer((sock) => {
  const child = spawn(helperExe, ["--parent-pid", String(process.pid)], {
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
    env: process.env,
  });
  let closed = false;
  const endSock = () => { if (!closed) { closed = true; try { sock.end(); } catch {} } };
  sock.on("data", (d) => { try { child.stdin.write(d); } catch {} });
  child.stdout.on("data", (d) => { try { sock.write(d); } catch {} });
  child.stderr.on("data", () => { /* drain */ });
  sock.on("close", () => { try { child.kill(); } catch {} });
  sock.on("error", () => { try { child.kill(); } catch {} endSock(); });
  child.on("exit", endSock);
  child.on("error", endSock);
});

server.listen(port, "127.0.0.1", () => {
  const addr = server.address();
  process.stdout.write(`BROKER_READY ${addr.port}\n`);
});
// stay alive with the launcher; die if stdin closes (launcher death)
process.stdin.on("close", () => process.exit(0));
process.stdin.resume();

#!/usr/bin/env node
// Standalone CUA MCP server — ported from the OpenAI Codex desktop app.
//
// Speaks MCP over stdio (tools: js, js_reset, turn_ended, js_add_node_module_dir).
// The `js` tool runs JavaScript in a persistent NodeREPL kernel where the global
// `cua` API (from @oai/cua/tinyskyAlt) controls native Windows apps via
// @oai/sky -> cua-amiya-helper.exe.
//
// Usage (from any MCP client):
//   command: <repo>\vendor\cua\cua_node\bin\node.exe
//   args:    [<repo>\vendor\cua\cua-mcp.mjs]
// or via the cua-mcp.cmd wrapper with `cmd /c`.
//
// Environment knobs (all optional):
//   CUA_REPL_ENABLED_SURFACES  computer (default) | browser | browser,computer
//   CUA_REPL_BROWSER_ENV       amiya-app (default) | training | cloud | orbit
//   CUA_AMIYA_CLI_PATH         codex.exe used as app-server host (auto-detected if unset)
//   OAI_SKY_WINDOWS_API        windows (default) | windows_3 | windows_desktop
//
// How it works (port notes):
//   node_repl.exe is the real MCP server. We only build the same launch environment
//   @oai/cua-repl would (via its create_launch_environment) and spawn it with
//   --disable-sandbox, because the codex Windows sandbox service is unavailable
//   outside the desktop app. Trusted services (@oai/sky/service) are hosted through
//   a codex app-server process, so a usable CODEX_CLI_PATH is required.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { once } from "node:events";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.dirname(fileURLToPath(import.meta.url));
const binDir = path.join(root, "cua_node", "bin");
const nodeReplExe = path.join(binDir, "node_repl.exe");
const cuaReplDist = path.join(binDir, "node_modules", "@oai", "cua-repl",
  "dist", "lib", "js", "oai_js_cua_repl", "src", "environment.js");
const instructionsDir = pathToFileURL(path.join(binDir, "node_modules", "@oai", "cua-repl", "instructions") + path.sep);

function findCodexCli() {
  const candidates = [];
  if (process.env.CUA_AMIYA_CLI_PATH) candidates.push(process.env.CUA_AMIYA_CLI_PATH);
  if (process.env.CUA_AMIYA_CLI_PATH) candidates.push(process.env.CUA_AMIYA_CLI_PATH); // legacy alias
  candidates.push(path.join(root, "host", "cua-amiya-host.exe")); // branded vendored copy
  const npmGlobal = path.join(os.homedir(), "AppData", "Roaming", "npm", "node_modules",
    "@openai", "codex", "node_modules", "@openai", "codex-win32-x64",
    "vendor", "x86_64-pc-windows-msvc", "bin", "codex.exe");
  candidates.push(npmGlobal);
  for (const c of candidates) {
    try { if (c && existsSync(c)) return c; } catch { /* ignore */ }
  }
  return null;
}

function fail(message) {
  // stderr only: stdout carries the MCP protocol.
  console.error(`[cua-mcp] ${message}`);
  process.exit(1);
}

if (!existsSync(nodeReplExe)) fail(`node_repl.exe not found at ${nodeReplExe}`);

const codexCli = findCodexCli();
if (!codexCli) {
  fail("no usable CODEX_CLI_PATH: trusted services need a codex.exe app-server.\n" +
    "  Install the npm Codex CLI (npm i -g @openai/codex), or set CUA_AMIYA_CLI_PATH,\n" +
    "  or place codex.exe at vendor\\cua\\codex\\codex.exe.");
}
console.error(`[cua-mcp] CODEX_CLI_PATH = ${codexCli}`);

const baseEnv = {
  ...process.env,
  CODEX_CLI_PATH: codexCli,
  // allow CODEX_CLI_PATH into the (untrusted) kernel process env: the
  // kernel-side fallback sky client spawns the helper directly, and the helper
  // needs the codex app-server path to implement launch_app.
  NODE_REPL_UNTRUSTED_ENV_ALLOWLIST: [
    process.env.NODE_REPL_UNTRUSTED_ENV_ALLOWLIST,
    "CODEX_CLI_PATH", "CUA_MCP_PARENT_PID", "CODEX_HOME", "SystemRoot", "TEMP", "TMP", "CUA_AMIYA_BROKER_PORT",
  ].filter(Boolean).join(","),
  CUA_MCP_PARENT_PID: String(process.pid),
  // dedicated codex home for the helper: carries computer_use.default_app_access
  CODEX_HOME: process.env.CODEX_HOME || path.join(root, "amiya-home"),
  CUA_REPL_NODE_REPL_PATH: nodeReplExe,
  CUA_REPL_ENABLED_SURFACES: process.env.CUA_REPL_ENABLED_SURFACES || "computer",
  CUA_REPL_BROWSER_ENV: process.env.CUA_REPL_BROWSER_ENV || "codex-app",
  NODE_REPL_NODE_MODULE_DIRS: path.join(binDir, "node_modules"),
  NODE_REPL_TRUSTED_CODE_PATHS: path.join(binDir, "node_modules"),
  NODE_REPL_NODE_PATH: path.join(binDir, "node.exe"),
  NODE_REPL_DISABLE_ANALYTICS: process.env.NODE_REPL_DISABLE_ANALYTICS || "1",
};

const { create_launch_environment } = await import(pathToFileURL(cuaReplDist));

// Banner: official tinyskyAlt bootstrap + a launch_app reliability shim.
// The trusted-service helper (spawned by the codex-managed worker) hits a
// window-opened registration race ~50% of the time per helper process and
// never recovers within a session. The shim retries launch_app through a
// kernel-local WindowsHelperTransport (official @oai/sky transport, helper
// parented by the kernel process) with auto-approved elicitation and a fresh
// helper per retry, which converges.
const skyDist = path.join(binDir, "node_modules", "@oai", "sky", "dist", "project", "cua", "sky_js", "src");
const cuaDist = path.join(binDir, "node_modules", "@oai", "cua", "dist", "lib", "js", "oai_js_cua", "src");
const stubExe = path.join(binDir, "node_modules", "@oai", "sky", "bin", "windows", "cua-amiya-helper.exe");
const banner = `
await import("@oai/cua/tinyskyAlt");
try {
  if (typeof process === "undefined") {
    globalThis.process = { platform: "win32", arch: "x64", env: {}, once() {}, on() {}, off() {}, kill() {},
      pid: Number(globalThis.nodeRepl?.env?.CUA_MCP_PARENT_PID || 0) || 1 };
  }
  const net = await import("node:net");
  const BROKER_PORT = Number(globalThis.nodeRepl?.env?.CUA_AMIYA_BROKER_PORT || 0);
  if (!BROKER_PORT) throw new Error("CUA_AMIYA_BROKER_PORT missing");
  class __AmiyaTransport {
    constructor() { this.sock = null; this.buf = ""; this.pending = new Map(); this.nextId = 1; }
    async _ensure() {
      if (this.sock) return this.sock;
      const sock = net.connect(BROKER_PORT, "127.0.0.1");
      await new Promise((res, rej) => { sock.once("connect", res); sock.once("error", rej); });
      this.sock = sock;
      sock.setEncoding("utf8");
      sock.on("data", (d) => {
        this.buf += d;
        let nl;
        while ((nl = this.buf.indexOf("\\n")) >= 0) {
          const line = this.buf.slice(0, nl).trim();
          this.buf = this.buf.slice(nl + 1);
          if (!line) continue;
          try {
            const m = JSON.parse(line);
            if (typeof m.id === "number" && this.pending.has(m.id)) {
              const p = this.pending.get(m.id);
              this.pending.delete(m.id);
              clearTimeout(p.tm);
              p.res(m);
            }
          } catch {}
        }
      });
      const die = () => {
        this.sock = null;
        for (const [, p] of this.pending) { clearTimeout(p.tm); p.rej(new Error("helper connection closed")); }
        this.pending.clear();
      };
      sock.on("close", die);
      sock.on("error", die);
      return sock;
    }
    async request(method, params, options) {
      await this._ensure();
      const id = this.nextId++;
      const timeoutMs = options?.timeoutMs ?? 60000;
      return new Promise((res, rej) => {
        const tm = setTimeout(() => { this.pending.delete(id); rej(new Error("computer-use request timed out: " + method)); }, timeoutMs);
        this.pending.set(id, { res, rej, tm });
        this.sock.write(JSON.stringify({ window_protocol_version: 1, id, method, params, meta: { "x-oai-cua-request-budget-ms": timeoutMs } }) + "\\n");
      });
    }
    async close() { if (this.sock) { const s = this.sock; this.sock = null; try { s.destroy(); } catch {} } }
    async closeTransport() { await this.close(); }
  }
  const WCC = await import(${JSON.stringify(pathToFileURL(path.join(skyDist, "targets", "windows", "internal", "computer_use_client.js")).href)});
  const GA = await import(${JSON.stringify(pathToFileURL(path.join(cuaDist, "get_apps.js")).href)});
  const BW = await import(${JSON.stringify(pathToFileURL(path.join(cuaDist, "tinysky_alt", "bind_windows_app.js")).href)});
  let __client = null;
  const getClient = () => (__client ??= new WCC.WindowsComputerUseClient({ transport: new __AmiyaTransport() }));
  const dropClient = async () => { try { await getClient().closeTransport?.(); } catch {} __client = null; };
  const HANG_RE = /timed out|window-opened|not become ready|request timeout|exited with|connection closed/i;
  const withRetry = (fn) => async (...args) => {
    let lastErr;
    for (let i = 0; i < 3; i++) {
      try { return await fn(...args); }
      catch (e) {
        lastErr = e;
        if (!HANG_RE.test(String(e?.message || e)) || i === 2) throw e;
        await dropClient();
        await new Promise((r) => setTimeout(r, 900));
      }
    }
    throw lastErr;
  };
  const __origComputer = cua.computer;
  cua.listWindows = withRetry(async (o) => {
    const r = await getClient().list_windows();
    if (o?.emit !== false) nodeRepl.write(JSON.stringify(r));
    return r;
  });
  cua.listApps = withRetry(async (o) => {
    const r = await GA.get_apps(getClient());
    if (o?.emit !== false) nodeRepl.write(JSON.stringify(r));
    return r;
  });
  cua.getApp = withRetry(async (ref) => {
    const wid = typeof ref === "object" ? ref?.windowId : ref;
    const wins = await getClient().list_windows();
    const w = wins.find((x) => x.id === wid);
    if (!w) throw new Error("Window " + wid + " is unavailable.");
    return BW.bind_windows_app(getClient(), w);
  });
  cua.getState = withRetry(async (o) => {
    const apps = await GA.get_apps(getClient());
    const state = { apps, browsers: [] };
    if (o?.emit !== false) nodeRepl.write(JSON.stringify(state));
    return state;
  });
  cua.computer = new Proxy({}, {
    get(_t, key) {
      if (key === "launch_app") return withRetry((input) => getClient().launch_app(input));
      const v = Reflect.get(__origComputer, key);
      return typeof v === "function" ? v.bind(__origComputer) : v;
    },
    getPrototypeOf() { return Object.getPrototypeOf(__origComputer); },
  });
} catch (e) { try { globalThis.__shimError = String(e?.stack || e); } catch {} /* shim must never break the REPL */ }
`.trim();

const env = create_launch_environment({
  env: { ...baseEnv, NODE_REPL_JS_BANNER: banner },
  instructions_directory: instructionsDir,
  platform: process.platform,
});

// Rebrand the turn_ended tool description (its default text comes from
// node_repl.exe's embedded assets and mentions the upstream product).
try {
  const overrides = JSON.parse(env.NODE_REPL_TOOL_OVERRIDES);
  overrides.tools = overrides.tools ?? {};
  overrides.tools.turn_ended = {
    ...overrides.tools.turn_ended,
    description: "Notify trusted libraries that a cua-amiya turn ended. Repeated notifications for the same session and turn are ignored.",
  };
  env.NODE_REPL_TOOL_OVERRIDES = JSON.stringify(overrides);
} catch { /* keep official overrides on any parse failure */ }

// ---- helper broker: a plain-process home for the helper exe ----
// The helper only works when spawned from an ordinary process chain; the
// broker is this launcher's direct child and serves one fresh helper per
// TCP connection on loopback.
const brokerScript = path.join(root, "helper-broker.mjs");
const broker = spawn(process.execPath, [brokerScript, stubExe, "0"], {
  stdio: ["pipe", "pipe", "inherit"],
  windowsHide: true,
});
let brokerPort = 0;
await new Promise((resolve, reject) => {
  const t = setTimeout(() => reject(new Error("helper broker did not signal readiness")), 20000);
  broker.stdout.setEncoding("utf8");
  broker.stdout.on("data", (d) => {
    const m = /BROKER_READY (\d+)/.exec(d || "");
    if (m) { brokerPort = Number(m[1]); clearTimeout(t); resolve(); }
  });
  broker.on("exit", () => { clearTimeout(t); reject(new Error("helper broker exited during startup")); });
});
let child;
broker.on("exit", () => { try { child?.kill(); } catch {} });
const child = spawn(nodeReplExe, ["--disable-sandbox"], {
  env: { ...env, CUA_AMIYA_BROKER_PORT: String(brokerPort) },
  stdio: "inherit",
});
const forward = (sig) => child.kill(sig);
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, forward);
const [code, signal] = await once(child, "close");
if (signal) process.kill(process.pid, signal);
else process.exitCode = code != null && code >= 0 ? code : 1;

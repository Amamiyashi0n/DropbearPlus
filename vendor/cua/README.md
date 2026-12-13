> **当前入口已切换到 Rust**。请参阅[内嵌 CUA 使用说明](../../docs/cua-rust.md)。以下内容保留为旧版 Node 实现的历史参考。

# CUA components (vendored from OpenAI Codex desktop)

**Full API & operations reference: [`docs/MCP-INTERFACE.md`](docs/MCP-INTERFACE.md) (中文).**
DSH integration bundle: [`dsh-bundle/`](dsh-bundle) (installed as `@local/cua-amiya`, tools `mcp__cua-amiya__*`).

Copied from the installed Codex MSIX package
`C:\Program Files\WindowsApps\OpenAI.Codex_26.1123.13983.0_x64__2p2nqsd0c76g0\app\resources`
on 2026-12-03. Source tree is left untouched (WindowsApps is TrustedInstaller-owned).

## Layout

- `cua_node/` — self-contained CUA Node.js runtime (custom build `24.22.3-cua.1`):
  - `bin/node.exe`, `bin/node_repl.exe`
  - `bin/node_modules/@oai/cua` 0.2.9 — core CUA library (`tinyskyAlt` globals)
  - `bin/node_modules/@oai/cua-repl` 0.1.8 — MCP interface for NodeREPL (`cua_repl` server)
  - `bin/node_modules/@oai/sky` 0.8.0 — desktop/window control API
    - `.../sky/bin/windows/cua-amiya-helper.exe` — native executor
    - `.../sky/bin/windows/swift/x64/cua-amiya-helper-swift.exe` — Swift executor (sha256 in sibling `manifest.json`)
  - `bin/node_modules/@oai/browser-desktop` 0.1.1 — browser runtime (Playwright-based, wasm accessibility + zxing)
  - playwright / sharp / classic-level and other dependencies
- `plugins/computer-use/` — user-facing "Computer Use" plugin (skill + docs + turn_ended hooks)
- `plugins/unified-computer-use/` — unified plugin registering the `cua_repl` MCP server (js / js_reset / turn_ended)
- `native/` — Electron native support modules: `computer-use-app-icons.node`,
  `hid-topology-watcher.node`, `remote-control-device-key.node`, `shared-texture.node`

Not included (lives inside `app.asar`): the Electron main-process wiring that spawns
node_repl + `@oai/cua-repl` and sets `CUA_REPL_ENABLED_SURFACES` / `CUA_REPL_BROWSER_ENV` /
`CUA_REPL_CONFIRMATION_POLICY_CONFIG` / `SKY_ENABLE_AUDIO`.

Verification at copy time: 2169 files (cua_node + 2 plugins) byte-identical to source,
4 native modules copied separately; SHA256 spot checks all matched the source.
Note: the packaged swift `manifest.json` records sha256 `02fa13d3...` for
`cua-amiya-helper-swift.exe`, but the file as installed hashes to `9538d8eb...`
— identical in source and copy, so the discrepancy is upstream (likely post-build
signing), not a copy defect.

License: OpenAI proprietary code, vendored for local study only — do not redistribute.

---

# Standalone MCP server (ported)

The CUA runtime can now run **outside the Codex desktop app** as a stdio MCP
server exposing tools `js`, `js_reset`, `turn_ended`, `js_add_node_module_dir`.
The `js` tool evaluates JavaScript in a persistent NodeREPL kernel where the
global `cua` API controls native Windows apps (`cua.listApps()`,
`cua.listWindows()`, `cua.getApp({windowId})`, click/type/scroll via
`@oai/sky` → `cua-amiya-helper*.exe`).

## Run it

```
vendor\cua\cua-mcp.cmd          (wrapper: cmd /c <path>)
  = cua_node\bin\node.exe vendor\cua\cua-mcp.mjs
```

Requirements:
- A codex CLI executable — trusted services are hosted through a codex
  app-server process. Auto-detection order: `CUA_AMIYA_CLI_PATH` env →
  `vendor\cua\codex\codex.exe` (optional vendored copy) → npm global
  `@openai/codex` (`%APPDATA%\npm\node_modules\@openai\codex\node_modules\
  @openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe`).
  Verified working with npm codex 0.172.0 against the 26.1123.13983.0 runtime.
- Windows interactive session (screenshots / accessibility / input injection).

Environment knobs (all optional):
- `CUA_REPL_ENABLED_SURFACES` — `computer` (default) | `browser` | `browser,computer`.
- `CUA_REPL_BROWSER_ENV` — `amiya-app` (default) | `training` | `cloud` | `orbit`.
- `OAI_SKY_WINDOWS_API` — `windows` (default) | `windows_3` | `windows_desktop`.
- `OAI_SKY_WINDOWS_BIN` — override the swift helper executable path.

### Browser surface

Works standalone when three conditions hold: `CUA_REPL_ENABLED_SURFACES=browser,computer`,
the MCP client sends `_meta: {"x-codex-turn-metadata": "<JSON with session_id, turn_id>"}`
on each `tools/call` (the browser service rejects calls without turn metadata), and
Chrome runs the Codex browser extension (provides the `extension` browser instance).
Verified 2026-12-04: `cua.listBrowsers()` and `cua.listTabs()` enumerate the real
Chrome profile/tabs through the extension channel.

## MCP client config examples

Any stdio MCP client, e.g. `.mcp.json` / Claude Desktop style:

```json
{
  "mcpServers": {
    "cua": {
      "command": "cmd",
      "args": ["/c", "C:\\Users\\Amamiya\\Dev-ws\\repos\\DropbearWin\\vendor\\cua\\cua-mcp.cmd"],
      "env": {}
    }
  }
}
```

Codex CLI (`~/.codex/config.toml`):

```toml
[mcp_servers.cua]
command = 'C:\Users\Amamiya\Dev-ws\repos\DropbearWin\vendor\cua\cua_node\bin\node.exe'
args = ['C:\Users\Amamiya\Dev-ws\repos\DropbearWin\vendor\cua\cua-mcp.mjs']
```

Allow a generous startup timeout (the desktop app itself uses 120 s).

## Verify

```
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-smoke.mjs --deep
```

Inventory check (`listWindows`/`listApps`/`getState`). For a full interaction
E2E (launch Paint → click ribbon Text tool → type on canvas → verify AX state →
screenshots → Alt+F4 → dismiss save prompt):

```
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-e2e-paint.mjs
```

Last verified 2026-12-04: E2E PASS end-to-end, launch 6/6 product rounds,
helpers exit cleanly after session death (a few seconds' lag).

The full regression suite (`mcp-e2e-suite.mjs`, 17 checks) additionally covers:
read-only observation of an existing window (Explorer: bind + 13k-char AX tree +
JPEG screenshot with valid magic), Chinese `typeText` + AX verification,
`pressKey('ctrl+z')` undo verified behaviorally, `scroll`/`drag`, second
sequential `launch_app`, `js_reset` recovery (banner + shim reinstalled),
`turn_ended` tool call, and zero residual processes. Last run: 17/17 PASS.

`scripts\mcp-probe.mjs` is the low-level debug variant (custom `--node-repl-arg`),
`scripts\helper-direct.mjs` speaks the raw helper JSON-line protocol for
isolating helper issues, `scripts\mcp-dbg.mjs` runs ad-hoc snippets
(`obs`/`browsers`/`axdump` modes).

## Port notes (how the wiring was reconstructed)

Process tree when serving: `node.exe cua-mcp.mjs` → `node_repl.exe
--disable-sandbox` (the MCP server; Rust + embedded Node kernel) →
`codex.exe` app-server (hosts the trusted-service worker that runs
`@oai/sky/service`) → `cua-amiya-helper.exe` / `cua-amiya-helper-swift.exe`.

### launch_app reliability shim (banner)

`cua.computer.launch_app` originally failed ~50% of the time per session with
"accessibility window-opened handler did not become ready" (13.8 s timeout,
never recovers — a poisoned Rust lock in the helper). Root cause chain:

- The helper is spawned by the codex-managed trusted worker; in that context
  its window-opened WinEvent registration races (~50/50) during cold start.
- The same helper driven directly (any ordinary parent process) is 100% stable.
- `NODE_REPL_UNTRUSTED_ENV_ALLOWLIST` gates what reaches the kernel process,
  so the launcher allowlists `CODEX_CLI_PATH` / `CODEX_HOME` /
  `CUA_MCP_PARENT_PID` for the kernel-side helper.
- App approval ("Allow Codex to use X?") is answered through the request-option
  `createElicitation` callback; the helper's approval loop then re-sends the
  request with `x-oai-cua-approved-app` set.

The launcher therefore injects a `NODE_REPL_JS_BANNER` that keeps the official
`tinyskyAlt` bootstrap and wraps `cua.computer` in a proxy whose `launch_app`
retries through a kernel-local `WindowsHelperTransport` (official
`@oai/sky` transport) with a fresh helper per retry — converges to 100%
(verified 6/6 product rounds + full Paint E2E). `vendor\cua\amiya-home\config.toml`
additionally sets `computer_use.default_app_access = "allow"`.

Auto-approving elicitation means the standalone server grants itself app
access — appropriate for a single-user local automation server, but do not
expose it to untrusted callers.

Key env contract (from `@oai/cua-repl/dist/.../environment.js` +
`node_repl.exe` strings + app.asar):
- `CUA_REPL_NODE_REPL_PATH`, `CUA_REPL_ENABLED_SURFACES` — cua-repl launcher inputs.
- `NODE_REPL_TRUSTED_SERVICES` = `{"sky":"@oai/sky/service"[,"browser":"@oai/browser-desktop/service"]}`
- `NODE_REPL_JS_BANNER` = `await import("@oai/cua/tinyskyAlt")` (installs the `cua` global)
- `NODE_REPL_NODE_MODULE_DIRS` / `NODE_REPL_TRUSTED_CODE_PATHS` (win32 `;`-lists) — without
  the latter the kernel rejects trusted packages ("must resolve within a configured
  trusted module directory").
- `CODEX_CLI_PATH` — required by the trusted path; the MSIX-packaged codex.exe cannot
  be spawned from `C:\Program Files\WindowsApps` (os error 5), hence the npm CLI.
- `--disable-sandbox` — skip the codex Windows sandbox service (not installed
  outside the desktop app); the kernel then starts directly. NOTE: this also means
  `js` code runs unsandboxed with your user rights — same trust level as any other
  local MCP server, but do not expose this server to untrusted callers.
- The `js` tool returns text collected from `nodeRepl.write(...)` (and images from
  `nodeRepl.emitImage(...)`), not expression values; `cua.*` observation methods
  write their output automatically.

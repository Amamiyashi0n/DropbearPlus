# cua-amiya Computer Use

Connects **cua-amiya** — a standalone local stdio MCP server for Windows desktop
automation — so the agent gains the `js` tool, a persistent JavaScript REPL in
which the global `cua` API controls the desktop:

- Inventory: `cua.listApps()`, `cua.listWindows()`, `cua.getState()`
- Windows: `cua.getApp({windowId})` binds a window, then `getAXState()`
  (accessibility tree), `getScreenshot()` (images return into the chat),
  `click` / `typeText` / `pressKey` / `scroll` / `drag`
- Launch: `cua.computer.launch_app({app})` (auto-retrying shim included)
- Optional browser surface enumerates Chrome tabs through the vendor's browser
  extension

Requires the local `codex` CLI (npm `@openai/codex`) as the trusted-service
host, and an interactive Windows session. Tool calls have a 240 s budget to
cover helper cold-start retries. See `vendor\cua\docs\MCP-INTERFACE.md` in the
DropbearWin repository for the full API reference.

Note: this server approves its own app-access prompts (single-user local
automation semantics). Do not expose it to untrusted callers.

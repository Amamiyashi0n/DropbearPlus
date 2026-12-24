# Desktop, browser and screenshots (Windows-only)

> **Platform note**: CUA desktop control, loopback RDP session bootstrap, visual overlay, and cross-session screenshots are currently **Windows-only** (`probe.cua == true` on Windows, `false` on Linux). Calling these desktop actions on a Linux host returns a clear `"only supported on Windows"` error.

Check the intended WTS session before Windows desktop actions. On the dedicated endpoint use `js` with `cua.target()` to inspect the selection. Use `turn_ended` when finished.

- **Built-in `@oai/sky` + `@oai/cua`** (`--cua-mcp`, MCP `dropbear_cua_repl`, `qjs` globals `sky`, `cua`, `nodeRepl`, CLI `cua`):
  - Single-binary Win32 / UIAutomation / CDP engine with silent Session-0 -> target WTS desktop elevation (`--elevated` `TokenLinkedToken`).
  - **Cross-Session Targeting & Cold-Boot RDP Self-Healing**: `await cua.sessions()`, `cua.target()`, `cua.setTarget(sessionId | username | null)`, and `await cua.ensureSession(opts?)` (CLI `rdp`, MCP `dropbear_rdp`). Machine-bound DPAPI profile stored in `C:\ProgramData\DropbearPlus\rdp\profile.dpapi` (falls back to legacy `DropbearWin\rdp\profile.dpapi`).
  - **Windows Desktop (`cua` & `sky`)**: `launchApp`, `listWindows`, `getApp`, `focus`/`maximize`/`minimize`/`restore`/`close`, `getAXState`, `getScreenshot` (Baseline JPEG `quality=78` or PNG), `getAXStateAndScreenshot`, `click`, `drag`, `scroll`, `paste`, `pressKey`, `typeText`, `setValue`, `selectText`, `performSecondaryAction`.
  - **CDP Browser**: `listBrowsers`, `getBrowser`, `listTabs`, `createBrowserTab`, `getTab`.
  - **Visual Overlay (`--cua-overlay-daemon`)**: status pill, AI dart cursor, edge fades; hidden during screenshots, physical `Esc` cancels, `turn_ended` fades out.
- **Session Screenshot (`screenshot` / `dropbear_session_screenshot`)**: PNG / Baseline JPEG capture with `return_image: true`.
- **Persistent GUI launch**: `--desktop-launch [--session <id>] [--expect-user <u>] <prog> [args...]`.

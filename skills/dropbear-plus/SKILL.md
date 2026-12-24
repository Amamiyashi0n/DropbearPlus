---
name: dropbear-plus
description: Use when connecting to a DropbearPlus Windows or Linux host over SSH or MCP to inspect host context, run QuickJS or shell commands, transfer files via copyparty/SCP/SFTP, manage sessions/background tasks, or operate a Windows desktop via embedded CUA.
---

# DropbearPlus

## Remote discovery

Start with `ssh -T HOST __dropbear_plus_index__` or read `dropbear://index` via MCP.
Pick one topic by its description or tool name. Read its URI via `resources/read`,
call `dropbear_skill` with `{"target":"cua"}` on the general server, or run
`ssh -T HOST __dropbear_plus_skill__ cua`. Substitute the selected topic ID.
Legacy `__dropbear_win_*__` discovery commands remain accepted as aliases.

Check live `dropbear_context` or `__dropbear_plus_probe__` before acting.
Verify `os` (`windows` or `linux`), `host_user`, `access_token`, `shell`,
`cua` (`true` on Windows, `false` on Linux), and `sftp_default_dir`.
The SSH login label can differ from the OS process identity. Keep credentials out of commands and logs.
Cache static documentation by host and SHA-256. Refresh live context on reconnect.

## Choose a topic

| Topic | Task | General MCP tools |
| --- | --- | --- |
| [host](references/host.md) | Host OS identity, metrics and tools | `dropbear_context`, `dropbear_sysinfo` |
| [mcp](references/mcp.md) | Connect and inspect schemas | `dropbear_manifest`, `dropbear_skill` |
| [qjs](references/qjs.md) | Files, HTTPS and shell execution | Prefer `dropbear_qjs`, use `dropbear_exec` for host shell |
| wsl | Windows WSL tooling (Windows-only) | Check `wsl-bridge status`, read `dropbear://wsl-skill`, use `dropbear_wsl` |
| [transfer](references/transfer.md) | **copyparty (recommended)**, SCP and SFTP | Prefer `dropbear_copyparty` (HTTP/WebDAV/up2k/zip); fallback `scp -z` / `sftp` |
| [sessions](references/sessions.md) | User sessions (WTS/Linux) and detached `bg` | `dropbear_runas_user`, `dropbear_bg_start` |
| [cua](references/cua.md) | Desktop, RDP, browser and screenshots (**Windows-only**) | `dropbear_cua`, `dropbear_cua_repl`, `dropbear_rdp`, `dropbear_session_screenshot` |

Use `ssh -T HOST __dropbear_plus_mcp_serve__` for general MCP.
For a persistent Windows desktop REPL use `ssh -T HOST __dropbear_plus_cua_mcp_serve__`.
Its tools are `js`, `js_reset`, `js_add_node_module_dir` and `turn_ended`.
Read `tools/list` on the connected endpoint for supported arguments.

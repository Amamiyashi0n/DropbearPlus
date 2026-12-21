---
name: dropbear-win
description: Use when connecting to a DropbearWin Windows host over SSH or MCP to inspect host context, run QuickJS or WSL, transfer files, or operate a desktop via embedded CUA.
---

# DropbearWin

## Remote discovery

Start with `ssh -T HOST __dropbear_win_index__` or read `dropbear://index` via MCP.
Pick one topic by its description or tool name. Read its URI via `resources/read`,
call `dropbear_skill` with `{"target":"cua"}` on the general server, or run
`ssh -T HOST __dropbear_win_skill__ cua`. Substitute the selected topic ID.
On older hosts use `__dropbear_win_manifest__` and `__dropbear_win_skill__`.

Check live `dropbear_context` or `__dropbear_win_probe__` before acting.
The SSH login label can differ from the Windows token. Verify user, session,
shell and working directory. Keep credentials out of commands and logs.
Cache documentation by host and SHA-256. Refresh live context on reconnect.

## Choose a topic

| Topic | Task | General MCP tools |
| --- | --- | --- |
| [host](references/host.md) | Identity and available tools | `dropbear_context`, `dropbear_sysinfo` |
| [mcp](references/mcp.md) | Connect and inspect schemas | `dropbear_manifest`, `dropbear_skill` |
| [qjs](references/qjs.md) | Files, HTTP and exact argv | Prefer `dropbear_qjs`, use `dropbear_exec` for Windows shell features |
| wsl | Linux git, cargo and pipelines | Check `wsl-bridge status`, read `dropbear://wsl-skill`, use `dropbear_wsl` |
| [transfer](references/transfer.md) | **copyparty (recommended)**, SCP and SFTP | Prefer `dropbear_copyparty` (HTTP/WebDAV/up2k/zip); fallback `scp -z` / `sftp` (`sftp_default_dir`) |
| [sessions](references/sessions.md) | WTS users and background tasks | `dropbear_runas_user`, `dropbear_bg_start` |
| [cua](references/cua.md) | Desktop, RDP, browser and screenshots | `dropbear_cua`, `dropbear_cua_repl`, `dropbear_rdp`, `dropbear_session_screenshot` |

Use `ssh -T HOST __dropbear_win_mcp_serve__` for general MCP.
For a persistent desktop REPL use `ssh -T HOST __dropbear_win_cua_mcp_serve__`.
Its tools are `js`, `js_reset`, `js_add_node_module_dir` and `turn_ended`.
Read `tools/list` on the connected endpoint for supported arguments.

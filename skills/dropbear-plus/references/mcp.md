# Embedded MCP reference

DropbearPlus serves both MCP endpoints directly from the single native binary on **Windows and Linux** (no separate runtime, unpacked helper files, or HTTP listener required). Desktop CUA control tools (`dropbear_cua`, `dropbear_rdp`, `dropbear_session_screenshot`) and `dropbear_wsl` are currently **Windows-only**.

| Endpoint | Local stdio | Remote stdio over authenticated SSH |
| --- | --- | --- |
| `dropbear-plus` | `dropbear-plus --mcp` | `ssh -T user@host __dropbear_plus_mcp_serve__` |
| `cua_repl` (Windows CUA) | `dropbear-plus --cua-mcp [--user <name>\|--session <id>]` | `ssh -T user@host "__dropbear_plus_cua_mcp_serve__ --user <name>"` |

Legacy SSH commands `__dropbear_win_mcp_serve__` and `__dropbear_win_cua_mcp_serve__` remain accepted as aliases. Keep stdin and stdout connected without allocating a PTY (`-T`).

Both endpoints expose `dropbear://index`. Read a topic with `resources/read` and `{"uri":"dropbear://skill/transfer"}`. On the general server, clients with only tool support can call `dropbear_skill` with `{"target":"index"}` then the chosen topic ID.

## Execution

1. Use `dropbear_copyparty` (**recommended for file transfers**) to manage the embedded HTTP/1.1 + WebDAV + `up2k` + streaming zip/tar + share-link server.
2. Use `dropbear_qjs` for cross-platform JavaScript, files, HTTPS (`WinHTTP` on Windows, `rustls` TLS 1.2/1.3 on Linux), and exact-argv process execution.
3. Use `dropbear_wsl` (**Windows-only**) for Linux tooling inside WSL on Windows hosts.
4. Use `dropbear_exec` for native host shell commands (`cmd`/`powershell` on Windows, `bash`/`sh`/`zsh` on Linux).

`dropbear_context` reports live `os` (`windows` or `linux`), `host_user`, `access_token`, `service_manager`, `cua` availability, and sessions. `dropbear-exec-v1` is an independent SSH subsystem with DBX1/DBX2 framing.

## `dropbear_qjs` parameters

Supply `code`, `expr`, or `file` as the entry point. Optional fields: `cwd`, `args`, `stdin`, `module`, `script`, `std`, `include`, `env` (string-to-string map), `memory_limit` (bytes or K/M/G, default 256 MiB), `stack_size` (default 2 MiB).

## Desktop (Windows-only)

Use `dropbear_cua`, `dropbear_rdp`, `dropbear_session_screenshot`, or `dropbear_cua_repl` / `--cua-mcp` on Windows hosts. On Linux hosts these desktop control actions return a clear Windows-only error (`probe.cua == false`).

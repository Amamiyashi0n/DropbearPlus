# DropbearPlus — Agent Operational Guide

DropbearPlus is a cross-platform (**Windows & Linux**) single-binary SSH2 / SFTP v3 / SCP / HTTP (`copyparty`) server written in Rust (`russh` + `tokio` + `rquickjs`):
- **Cross-Platform Core**: Native SSH2, SFTP v3 (POSIX modes on Linux, drive-letter normalization on Windows), SCP + gzip-staged `scp -z`, `dropbear-exec-v1` (DBX1/DBX2), and embedded `copyparty` HTTP/WebDAV/`up2k`.
- **Embedded QuickJS-NG (`qjs`)**: ESM (`-m`/`.mjs`, top-level `await`), CJS `require`, `fs` (streaming + atomic writes), `proc` (exact-argv exec/spawn + user switching), `fetch` (WinHTTP on Windows, `rustls` TLS 1.2/1.3 on Linux), `crypto`, `net`, `http`, `env`, `hash`, `nodeRepl`.
- **Dual-Platform Services & Zero-Downtime Hot-Upgrade**:
  - **Linux**: `systemd` system/user units (`--install-autostart`, `--uninstall`), `/proc` TCP 22 inspection (`--check-port22`), and Unix `SOCK_SEQPACKET` + `SCM_RIGHTS` FD-passing Supervisor+Worker hot-upgrade (`--supervisor`, `--hot-upgrade`, `--hot-reload`, `--hot-status`).
  - **Windows**: Windows SCM (`--service`, `--install-autostart`, `--uninstall`), IPHelper port 22 takeover, and Named-Pipe + `WSADuplicateSocketW` hot-upgrade.
- **Embedded MCP & In-Binary Skills**: `--mcp` or `ssh -T HOST __dropbear_plus_mcp_serve__` (legacy `__dropbear_win_*__` aliases accepted).
- **Windows-Only Desktop Control (CUA) & WSL Bridge**: `--cua-mcp`, `cua`, `rdp`, `screenshot`, `--desktop-launch`, and embedded `wsl-bridge` are currently **Windows-only** (`probe.cua == true` on Windows, `false` on Linux).

> See [docs/README.md](docs/README.md) for the full repository layout.

## Operating a Host
1. **Discover** with `ssh -T HOST __dropbear_plus_index__` (or MCP `dropbear://index`) and check live OS & capabilities via `__dropbear_plus_probe__` / `dropbear_context`.
2. **File Transfer**: Prefer `dropbear_copyparty` / `copyparty`; fall back to `scp -z` or `sftp`.
3. **Scripting & Shell**: Prefer `dropbear_qjs` (`qjs -`) for file edits, JSON/TOML, HTTPS, and exact-argv process control; use `dropbear_exec` for native POSIX shell (Linux) or Windows shell / `dropbear_wsl` (Windows).

## Build & Test (Three First-Class Workflows)
See [docs/common/building.md](docs/common/building.md) and [scripts/README.md](scripts/README.md):
```bash
./scripts/linux/build.sh --test                     # Linux -> Linux (single unified cache)
./scripts/windows/build-from-linux.sh --test        # Linux -> Windows (MinGW-w64 cross)
./scripts/build.sh --check-env --target all         # Inspect toolchains/targets
./scripts/build.sh --test-only                      # Host unit tests only
./scripts/build.sh --test --target all              # Linux x64/arm64 + Windows x64/x86
```
```powershell
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -CheckEnv -Target windows
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Test -Target win-x64 -BuildWslBridge
```

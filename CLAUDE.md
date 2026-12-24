# DropbearPlus — Agent Operational Guide

DropbearPlus is a cross-platform (**Windows & Linux**) single-binary SSH2 / SFTP v3 / SCP / HTTP (`copyparty`) server written in Rust (`russh` + `tokio` + `rquickjs`).
- **Windows & Linux**: SSH2, SFTP v3, SCP (`-z`), DBX, `copyparty`, QuickJS-NG (`qjs`, WinHTTP / `rustls` HTTPS), stdio MCP (`--mcp`), in-binary Skills, `sysinfo`, `runas-user`, `bg`, OS service (`systemd` / Windows SCM), and zero-downtime hot-upgrade (`SCM_RIGHTS` / `WSADuplicateSocketW`).
- **Windows-Only**: CUA desktop/browser automation (`--cua-mcp`, `cua`, `rdp`, `screenshot`, `--desktop-launch`) and embedded `wsl-bridge`.

> See [docs/README.md](docs/README.md) for source layout and [README.md](README.md) for quick start.

## Build & Test
```bash
./scripts/build.sh --test-only
./scripts/build.sh --test --target linux-x64
./scripts/build.sh --test --target all
```

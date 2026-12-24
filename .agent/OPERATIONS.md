# DropbearPlus — Operations, Build & Dual-Platform Verification Runbook

## 1. Execution Stack Priority

1. **`[TIER 1 — PRIMARY]` Built-in `qjs` (`dropbear_qjs` / `qjs -`)**:
   - Cross-platform engine for file I/O (`fs.readFile`, `fs.writeFile`, `fs.writeAtomic`), JSON/TOML/Base64/SHA-256, TCP/UDP/HTTP/HTTPS (`WinHTTP` on Windows, `rustls` TLS 1.2/1.3 on Linux), and exact-argv process orchestration (`proc.exec`, `proc.spawn`, `proc.sessions`).
2. **`[TIER 2 — WINDOWS WSL]` `wsl-bridge` (`dropbear_wsl` / `wsl-bash`, Windows-only)**:
   - Linux/POSIX toolchains on Windows hosts.
3. **`[TIER 2 Linux / TIER 3 Windows]` Host Shell (`dropbear_exec`)**:
   - Linux: native POSIX shell (`bash`/`sh`/`zsh`).
   - Windows: `cmd.exe` / `powershell.exe` fallback for Windows-specific tools.

## 2. Unified Single-Cache Build & Unit Test Pipeline

All host unit tests (`cargo test --lib --bins`), Linux targets (`linux-x64`, `linux-arm64`), `vendor/windows/wsl-bridge`, and Windows targets (`win-x64`, `win-x86`) share **one unified Cargo cache** at `${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target`.

```bash
# Check toolchain readiness for all build matrices
./scripts/build.sh --check-env --target all

# Host unit tests only
./scripts/build.sh --test-only

# Linux -> Linux (static musl if musl-gcc present, else gnu)
./scripts/linux/build.sh --test

# Linux -> Windows cross-compilation (MinGW-w64)
./scripts/windows/build-from-linux.sh --test

# Unified full Linux + Windows release build
./scripts/build.sh --test --target all

# Local dev build without committing first
./scripts/build.sh --target linux-x64 --allow-dirty
```

```powershell
# Native Windows -> Windows build (no WSL required; -Toolchain auto|msvc|gnu)
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -CheckEnv -Target windows
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Test -Target win-x64 -BuildWslBridge

# Optional: Windows delegating cross-build into WSL (calls scripts/build.sh)
powershell -ExecutionPolicy Bypass -File scripts/windows/build-via-wsl.ps1 -TestOnly
powershell -ExecutionPolicy Bypass -File scripts/windows/build-via-wsl.ps1 -Test -Target all -Deploy
```

## 3. Zero-Downtime Hot-Upgrade

- **Linux**: Unix `SOCK_SEQPACKET` + `SCM_RIGHTS` FD passing (`--supervisor`, `--hot-status`, `--hot-reload`, `--hot-upgrade <new_bin>`), managed by `systemd` (`--install-autostart` / `--uninstall`).
- **Windows**: Named Pipe + `WSADuplicateSocketW` (`--service`, `--hot-status`, `--hot-reload`, `--hot-upgrade <new_exe>`), managed by Windows SCM.

## 4. Verification Discipline

1. **Cross-Platform Loopback E2E (Linux & Windows, zero GUI actions)**:
   - `python3 tests/common/e2e_native.py dist/dropbear-plus-linux-x64-*`
   - `python3 tests/common/e2e_cua_stdio.py dist/dropbear-plus-linux-x64-*`
   - Windows: `python tests\common\e2e_native.py dist\dropbear-plus-windows-x64-*.exe`
2. **Windows Live CUA / RDP E2E (Windows isolated session ONLY)**:
   - `node tests\windows\live\e2e_cua_rdp_live.js --user <isolated_user>`

# QuickJS and command execution

1. **[TIER 1 — PRIMARY] Built-in `qjs` (`dropbear_qjs` / `qjs -` stdin / `-e|-p|<file>`)**:
   - Works identically on **Windows and Linux** for file I/O & atomic patching, JSON/TOML/text edits, SHA-256/Base64, TCP/UDP/HTTP/HTTPS, and exact-argv subprocess orchestration without shell quote mangling.
   - **`fs`**: `read`/`readFile`, `write`/`writeFile`, `writeAtomic` (`ReplaceFileW` on Windows preserving DACL; permission-preserving atomic rename on Linux), `append`, `readBytes`, `writeBytes`, `readJson`, `writeJson`, `exists`, `stat`, `lstat`, `realpath`, `symlink`, `readlink`, `chmod`, `ls`/`readdir`, `mkdir`, `rm`, `copy`, `rename`, `open/read/write/seek/fstat/fsync/close`, `walk`, `glob`.
   - **`proc`**: `proc.exec(file, args?, opts?)`, `proc.spawn(file, args?, opts?)` (detached `bg: true`), `proc.sessions()`, `proc.pid`, `proc.kill(pid, signal?)`.
   - **Modules & Web APIs**: ESM (`.mjs` / `-m`, top-level `await`, dynamic `import()`), CJS `require()`, `qjs:std`/`qjs:os`/`qjs:bjson` (`--std`), concurrent `fetch` (**WinHTTP** on Windows, **rustls TLS 1.2/1.3** on Linux), `Headers`/`Response`, `URL`/`URLSearchParams`, `TextEncoder`/`TextDecoder`, `crypto`, `net`, `http`, `hash`, `base64`, `sleep`, timers.
2. **[TIER 2 — WINDOWS WSL] `wsl-bridge` (`dropbear_wsl` / `wsl-bash`, Windows-only)**:
   - On Windows hosts with WSL installed, bridges to Linux/POSIX toolchains.
3. **[TIER 2 on Linux / TIER 3 on Windows] Host Shell (`dropbear_exec` / SSH exec)**:
   - **Linux**: executes via POSIX shell (`bash`/`sh`/`zsh`, auto-staging scripts >64 KiB).
   - **Windows**: executes via `cmd.exe` / `powershell.exe` (auto-unwrapping and staging scripts >7.5 KiB).
- **Upstream SSH non-PTY compatibility**: unwraps leading `cd [--|/d] '<path>' && <rest>`, supports trailing `2>&1`, `2>/dev/null`, `2>nul` on built-ins, and provides exact-argv structured execution via `dropbear-exec-v1` (DBX1/DBX2).

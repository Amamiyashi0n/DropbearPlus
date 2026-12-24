# User sessions and background processes

## `runas-user` / `dropbear_runas_user`
- `runas-user --list` — JSON list of active sessions (`session_id`, `domain`, `username`, `state`).
  - **Windows**: enumerates logged-on WTS desktop sessions.
  - **Linux**: queries `loginctl` / `who` / current login session.
- `runas-user [--admin|--elevated] [--in-session] [--detach] [--log <f>] --active <cmd>`
- `runas-user [--admin|--elevated] [--in-session] [--detach] [--log <f>] <user> <cmd>`
- `runas-user [--admin|--elevated] [--detach] [--log <f>] --session <id> <cmd>`
- **Windows-only**: `-p <pwd> <user> <cmd>` force-logon for non-logged-in local user; `--in-session` binds the WTS desktop session.
- **Linux**: switches UID/GID directly via `/etc/passwd` + `initgroups` when running as `root`, or falls back to `sudo -n -u <user>` when non-root.

## Detached Background (`bg` / `dropbear_bg_start`)
- `bg [--log <file>] [--active|--user <u|id>|--admin|--in-session] <cmd>` — survives SSH disconnect and returns `{"detached":true,"pid":...}`.
  - **Windows**: uses `CREATE_BREAKAWAY_FROM_JOB`.
  - **Linux**: creates a new session via `setsid()` with stdin detached and optional log redirection.

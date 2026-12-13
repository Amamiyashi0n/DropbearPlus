# Windows identity and background processes

Use when a task needs a user's `USERPROFILE`, `HKCU`, Git/SSH keys, or Credential Manager:
- `runas-user --list` — JSON list of logged-on WTS sessions (`session_id`, `domain`, `username`, `state`)
- `runas-user [--admin|--elevated] [--in-session] [--detach] [--log <f>] --active <cmd>`
- `runas-user [--admin|--elevated] [--in-session] [--detach] [--log <f>] <user> <cmd>`
- `runas-user [--admin|--elevated] [--detach] [--log <f>] --session <id> <cmd>`
- `runas-user [--admin|--elevated] [--detach] [--log <f>] -p <pwd> <user> <cmd>` (force-logon non-logged-in user)

## Detached Background (`bg` / `dropbear_bg_start`)
- `bg [--log <file>] [--active|--user <u|id>|--admin|--in-session] <cmd>` — uses `CREATE_BREAKAWAY_FROM_JOB`, survives SSH disconnect, returns `{"detached":true,"pid":...}`.

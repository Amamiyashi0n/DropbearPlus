# File Transfer (Recommended: embedded `copyparty`)

- **RECOMMENDED (Primary): Embedded `copyparty` (`dropbear_copyparty` / `--copyparty` / `copyparty.exe`)**
  - Prefer `copyparty` for interactive browsing, large/resumable uploads (`up2k` with SHA-512 chunk verification & deduplication), multi-file or folder downloads (`?zip=crc` / `?tar=gz` streaming archives), password-protected temporary share links (`/s/<key>/`), WebDAV mounts (`rclone` / Windows Explorer), and Markdown viewing/editing (`?v` / `?edit`).
  - **MCP (`dropbear_copyparty`)**:
    - Start in-process (stopped automatically when MCP closes): `{"action":"start","bind":"127.0.0.1","port":0,"volumes":["C:\\Share::r,ops:rwmda."],"accounts":["ops:<password>"]}` (or `"reuse_dropbear_account":true`).
    - Start detached (outlives MCP session): add `"detached":true` and specify a fixed `"port"` such as `3923`.
    - Manage: `status`, `scan`, `search` (`query`, `limit`), `recent_uploads` (`filter`, `limit`), `create_share` (`paths`, `perms`, `password`, `expires_minutes`), `list_shares`, `delete_share` (`share_key`), `stop`.
  - **CLI / SSH**:
    - `copyparty -p 3923 -a ops:<password> -v "C:\Share::r,ops:rwmda."`
    - `copyparty --reuse-dropbear-account -v "C:\Share::r"`
    - Check `probe.copyparty` and `probe.transfer_preference` for live capability details.
  - Notes: `up2k` and `PUT` stream with constant 64 KiB buffers (use them for multi-GB files). `multipart/form-data` spools to a temp file and loads into memory (default 512 MiB cap).

- **Fallback (SSH-only / No HTTP Port / Low Bandwidth): Compressed SCP (`scp -z` / `-C`)**
  - **Download (`scp -z -f <path>`, `-zr` for dirs)**: Server gzip-compresses each file to a staged temp `.gz` on disk first, streams exact compressed bytes (`<name>.gz`), and auto-cleans the stage file.
  - **Upload (`scp -z -t <dest>`, `-zd` for dirs)**: Client sends gzip-compressed payload; server stages `.gz` to disk, validates `1f 8b` magic, atomically decompresses to `<dest>` (stripping `.gz` in dir mode), and removes the temp stage file.
  - **Standard OpenSSH client**: Pass `-O -C` (`scp -O -C ...`) to enable SSH transport-layer zlib compression.

- **Fallback: Native SFTP v3 (`sftp`) and Legacy SCP (`scp -O`, `-r`)**
  - Built in. Use `/` paths (`C:/...` or `/C:/...`) from POSIX clients.
  - **Default transfer dir** (`probe.sftp_default_dir`): 3-tier priority -> (1) active/logged-on user `AppData\Local\Temp`, (2) built-in Administrator (`RID -500`) `AppData\Local\Temp`, (3) ephemeral `<exe_dir>\temp` (wiped on startup/shutdown). Never defaults to `C:\Windows\TEMP`.

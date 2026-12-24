# File Transfer (Recommended: embedded `copyparty`)

- **RECOMMENDED (Primary): Embedded `copyparty` (`dropbear_copyparty` / `--copyparty` / `copyparty`)**
  - Supported on **both Windows and Linux**.
  - Prefer `copyparty` for interactive browsing, large/resumable uploads (`up2k` with SHA-512 chunk verification & deduplication), multi-file or folder downloads (`?zip=crc` / `?tar=gz` streaming archives), password-protected temporary share links (`/s/<key>/`), WebDAV mounts, and Markdown viewing/editing (`?v` / `?edit`).
  - **MCP (`dropbear_copyparty`)**:
    - Start in-process (stopped automatically when MCP closes): `{"action":"start","bind":"127.0.0.1","port":0,"volumes":["/srv/share::r,ops:rwmda."],"accounts":["ops:<password>"]}` (or `"reuse_dropbear_account":true`).
    - Start detached (outlives MCP session): add `"detached":true` and specify a fixed `"port"` such as `3923`.
    - Manage: `status`, `scan`, `search`, `recent_uploads`, `create_share`, `list_shares`, `delete_share`, `stop`.
  - **CLI / SSH**:
    - Linux: `copyparty -p 3923 -a ops:<password> -v "/srv/share::r,ops:rwmda."`
    - Windows: `copyparty -p 3923 -a ops:<password> -v "C:\Share::r,ops:rwmda."`
    - `copyparty --reuse-dropbear-account -v ".:/::r"`

- **Fallback (SSH-only / No HTTP Port / Low Bandwidth): Compressed SCP (`scp -z` / `-C`)**
  - Works natively on both Windows and Linux (preserving POSIX permissions on Linux).
  - **Download (`scp -z -f <path>`, `-zr` for dirs)**: server gzip-compresses each file to a staged `.gz`, streams exact bytes, and auto-cleans.
  - **Upload (`scp -z -t <dest>`, `-zd` for dirs)**: server stages `.gz`, validates `1f 8b` magic, atomically decompresses to `<dest>`, and cleans up.

- **Fallback: Native SFTP v3 (`sftp`) and Legacy SCP (`scp -O`, `-r`)**
  - Built in on both platforms.
  - **Linux**: uses native POSIX paths (`/path/to/file`, `~/...`) and real Unix file modes; default dir is `$TMPDIR` / `/tmp`.
  - **Windows**: accepts `C:/...` or `/C:/...`; 3-tier default transfer dir avoids `C:\Windows\TEMP`.

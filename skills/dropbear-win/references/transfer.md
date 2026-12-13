# SCP and SFTP

- **RECOMMENDED (Low Bandwidth): Compressed SCP (`scp -z` / `-C`, compress-to-disk before transfer)** — always prefer compressed SCP over raw SFTP/SCP when link bandwidth is limited:
  - **Download (`scp -z -f <path>`, `-zr` for dirs)**: Server gzip-compresses each file to a staged temp `.gz` on disk first, streams exact compressed bytes (`<name>.gz`), and auto-cleans the stage file.
  - **Upload (`scp -z -t <dest>`, `-zd` for dirs)**: Client sends gzip-compressed payload; server stages `.gz` to disk, validates `1f 8b` magic, atomically decompresses to `<dest>` (stripping `.gz` in dir mode), and removes the temp stage file.
  - **Standard OpenSSH client**: Pass `-O -C` (`scp -O -C ...`) to enable SSH transport-layer zlib compression.
- Native SFTP v3 (`sftp`) and Legacy SCP (`scp -O`, `-r`) built in. Use `/` paths (`C:/...` or `/C:/...`) from POSIX clients.
- **Default transfer dir** (`probe.sftp_default_dir`): 3-tier priority -> (1) active/logged-on user `AppData\Local\Temp`, (2) built-in Administrator (`RID -500`) `AppData\Local\Temp`, (3) ephemeral `<exe_dir>\temp` (wiped on startup/shutdown). Never defaults to `C:\Windows\TEMP`.

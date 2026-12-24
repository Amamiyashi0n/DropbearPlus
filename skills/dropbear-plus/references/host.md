# Host queries

Run standalone via SSH exec: `uname [-a|-s]`, `sysinfo`, `cpuinfo`, `meminfo`, `diskinfo`, `toolsinfo`.
- **Windows**: merges `HKLM`+`HKCU` Registry `PATH` on every connection, reports WTS session ID / `windows_user`, `GlobalMemoryStatusEx`, and `GetDiskFreeSpaceExW`.
- **Linux**: reads `/proc/meminfo`, `/proc/cpuinfo`, `statvfs`, `/proc/sys/kernel/*`, `geteuid`/`getegid`, and scans POSIX `PATH` executables.
Discovered tool paths are exposed in `probe.tools` and `toolsinfo`.

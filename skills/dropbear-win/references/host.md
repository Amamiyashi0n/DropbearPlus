# Host queries

Run standalone via SSH exec: `uname [-a|-n|-r|-v|-m|-o]`, `sysinfo`, `cpuinfo`, `meminfo`, `diskinfo`, `toolsinfo`.
Server refreshes merged `HKLM`+`HKCU` `PATH` on every connection and exposes discovered paths in `probe.tools`.

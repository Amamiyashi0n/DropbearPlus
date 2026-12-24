# DropbearPlus 原生 MCP（Windows & Linux）

通用 MCP（`dropbear-plus`）与专用 CUA REPL（`cua_repl`，桌面控制仅 Windows 支持）均内嵌在单二进制中，通过 stdio JSON-RPC 2.0 提供服务，无外部脚本或 HTTP 依赖。

| 服务 | 本地 stdio | SSH 远程 stdio |
| --- | --- | --- |
| 通用 MCP（Windows & Linux） | `dropbear-plus --mcp` | `ssh -T user@host __dropbear_plus_mcp_serve__` |
| 专用 CUA REPL（桌面控制仅 Windows） | `dropbear-plus --cua-mcp [--user <name>\|--session <id>]` | `ssh -T user@host "__dropbear_plus_cua_mcp_serve__ --user <name>"` |

兼容旧版 SSH 命令 `__dropbear_win_mcp_serve__` 与 `__dropbear_win_cua_mcp_serve__`。使用 SSH 连接时务必传 `-T` 禁用 PTY。

## 远程主题索引与自发现

```sh
ssh -T HOST __dropbear_plus_index__
ssh -T HOST __dropbear_plus_probe__
ssh -T HOST __dropbear_plus_skill__ transfer
```

先读取 `dropbear_context` 或 `__dropbear_plus_probe__`，核实目标主机的 `os`（`windows` / `linux`）、`host_user`、`service_manager`、`cua` 开关以及 `sftp_default_dir`。

## 工具分工

| 用途 | 工具 | 平台支持 |
| --- | --- | --- |
| 推荐文件传输（HTTP/WebDAV/`up2k`/zip·tar/分享） | `dropbear_copyparty` | Windows & Linux |
| 脚本、文件、HTTPS（WinHTTP / `rustls`）、精确 argv 进程 | `dropbear_qjs` | Windows & Linux |
| 宿主 Shell 命令（`cmd`/`powershell` 或 `bash`/`sh`/`zsh`） | `dropbear_exec` | Windows & Linux |
| 主机上下文、系统监控、用户切换、脱离后台 | `dropbear_context`、`dropbear_sysinfo`、`dropbear_runas_user`、`dropbear_bg_start` | Windows & Linux |
| 远程文档索引与清单 | `dropbear_guide`、`dropbear_manifest`、`dropbear_skill` | Windows & Linux |
| Windows WSL 工具链桥接 | `dropbear_wsl` | 仅 Windows |
| 桌面自动化、无头 RDP、会话截图 | `dropbear_cua`、`dropbear_cua_repl`、`dropbear_rdp`、`dropbear_session_screenshot` | 仅 Windows |

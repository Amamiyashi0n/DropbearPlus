# DropbearPlus 内嵌 CUA（仅 Windows 支持）

> **平台边界**：CUA 桌面自动化、UIAutomation 辅助功能树、CDP 浏览器会话绑定、视觉遮罩、无头回环 RDP 登录保活与跨会话截图目前**仅支持 Windows**。在 Linux 主机上，通用 SSH / SFTP / SCP / `copyparty` / `qjs` / MCP / `systemd` / 热升级全部原生可用，桌面控制动作将返回明确的 Windows-only 错误提示。

## Windows 使用方式

Windows 发布包为 `dropbear-plus-windows-x64-<ver>.exe` 与 `dropbear-plus-windows-x86-<ver>.exe`，无需 Node.js 或外部 Helper：

```json
{
  "mcpServers": {
    "cua_repl": {
      "command": "C:\\Program Files\\DropbearPlus\\cua-mcp.exe",
      "args": []
    }
  }
}
```

便携使用可直接指向主 EXE 并传 `"args": ["--cua-mcp"]`（可选 `--session ID` 或 `--user NAME`）。

## 运行时模块

- `src/cua/mod.rs`、`src/cua/entry.rs`：跨平台 CLI/JSON/协议外壳与 `cua-mcp.exe` 硬链接入口（Linux 上返回 Windows-only 错误）。
- `src/cua/windows/{mod,ax,cdp,overlay,rdp,screenshot}.rs`：Windows 原生 Win32 / UIAutomation / CDP / 遮罩 / 回环 RDP / GDI 截图实现。
- `src/qjs/cua_repl.rs`：每连接独立 QuickJS REPL、目标会话选择与超时中断恢复。
- `src/agent/mcp.rs`：JSON-RPC 2.0 stdio MCP 服务（`js`、`js_reset`、`js_add_node_module_dir`、`turn_ended`）。

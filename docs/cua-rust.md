# DropbearWin 内嵌 CUA

每个架构只需一个 DropbearWin EXE。启动 `dist/dropbear-win-x64.exe --cua-mcp` 或 `dist/dropbear-win-x86.exe --cua-mcp` 即可使用 stdio MCP。该模式不会监听 SSH 端口或注册服务。

通过 `--install-autostart` 安装时只需 DropbearWin 主 EXE。安装器在受管目录内建立 `cua-mcp.exe` NTFS 硬链接，保留 `cua.exe` 桌面命令及 `cua-repl.cmd` 兼容入口。客户端可使用下列固定路径。

```json
{
  "mcpServers": {
    "cua_repl": {
      "command": "C:\\Program Files\\DropbearWin\\cua-mcp.exe",
      "args": []
    }
  }
}
```

把示例路径替换为实际文件位置。可选参数为 `--session ID` 或 `--user NAME`，只能选择一项。保留 `vendor/cua/cua-mcp.cmd` 作为仓库内的 Windows 兼容入口。便携使用时，把 `command` 指向主程序，设置 `"args": ["--cua-mcp"]`。不要将 stdio 直接转给不可信的调用方，JavaScript 可使用宿主的文件、进程及网络 API。

## 构建与验收

```bash
bash scripts/build-cross.sh --test --architecture all
python3 tests/e2e_cua_stdio.py dist/dropbear-win-x64.exe dist/dropbear-win-x86.exe
```

第二条命令需要 Windows Python 或可运行 PE 的 WSL 互操作环境。测试只发送 MCP 请求，使用合成图片数据和无对应会话的测试用户名，不点击桌面，不建立 RDP 连接。覆盖 MCP 初始化、工具枚举、通知、状态保留、图片、重置、超时恢复、重复回合结束、SDK 导入、只读 WTS 会话枚举、ping 和 EOF。实际窗口、剪贴板及浏览器交互需在隔离桌面另行验收。现有 tests/live/e2e_cua_rdp_live.js 依赖完整主程序，会操作机器级 RDP 配置，不能当作无副作用测试。

## 运行时

- src/cua/entry.rs 处理安装目录中的硬链接入口。跨会话调用及遮罩按需通过同一个 EXE 的专用子命令处理。
- src/lib.rs 共享 Rust 实现，src/agent/mcp.rs 负责 JSON-RPC。src/qjs/cua_repl.rs 为每个连接持有一个按需初始化的 QuickJS 运行时、目标选择和模块目录。
- `js` 支持顶层 await、跨请求变量及文本和图片输出。为保持 DropbearWin 客户端兼容，默认保留表达式回显，不在首次请求自动注入长文档。可调用 `await cua.help()`。
- `timeout_ms` 为正整数。到期时中断 JS 执行并释放旧解释器，下一条请求可重新使用服务。同步 Win32 或外部进程调用可能延迟返回，超时不会撤销已完成的桌面操作。
- `js_reset` 丢弃当前连接的 JS 绑定，保留目标和模块目录。它不会关闭用户窗口或删除共享的浏览器观察文件。不同连接仍可访问同一个物理桌面。
- `js_add_node_module_dir` 接受 dir 或 path，作用于 CommonJS require 和 ESM 动态 import。支持 JS 模块，不提供 Node 原生扩展 ABI。
- `turn_ended` 按 session_id 和 turn_id 组合去重，保存最近 128 个标识。未指定桌面目标时沿用主程序的全会话停止提示行为。

## 移植范围

Rust 接管启动、协议、会话和原生桌面操作。QuickJS-NG 及内嵌 JS API 保留以支持调用方提交的脚本。浏览器使用已有 CDP 实现。旧 Node 入口、helper-broker、第三方插件、host 和 amiya-home 留在 vendor/cua 下作参考，构建及运行无需它们。未移植 Codex app-server 的外部服务、扩展握手及 Node 私有运行时，未复刻旧启动器的自动批准逻辑。

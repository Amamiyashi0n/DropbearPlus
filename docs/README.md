# DropbearPlus 仓库目录结构与维护入口

[项目首页](../README.md) · [原生 MCP](agent-mcp.md) · [Linux 服务](linux-service.md) · [Windows 服务](windows-service.md) · [Windows CUA](cua-windows.md)

## 按功能查找

| 功能模块 | 主入口 | 相关文件 |
| --- | --- | --- |
| 核心版本与跨平台路径 | [core/version.rs](../src/core/version.rs) | [core/paths.rs](../src/core/paths.rs) |
| CLI 参数与 Shim 路由 | [cli/mod.rs](../src/cli/mod.rs) | [main.rs](../src/main.rs) · [lib.rs](../src/lib.rs) |
| SSH 登录、Shell、执行与子系统 | [ssh/server.rs](../src/ssh/server.rs) | [ssh/account.rs](../src/ssh/account.rs) · [ssh/exec.rs](../src/ssh/exec.rs) · [ssh/dbx.rs](../src/ssh/dbx.rs) |
| 文件传输（SFTP/SCP/copyparty） | [copyparty/mod.rs](../src/copyparty/mod.rs) | [ssh/sftp.rs](../src/ssh/sftp.rs) · [ssh/scp.rs](../src/ssh/scp.rs) |
| OS 抽象层（监控与进程/会话） | [platform/sysinfo.rs](../src/platform/sysinfo.rs) · [platform/proc.rs](../src/platform/proc.rs) | [sysinfo_linux.rs](../src/platform/sysinfo_linux.rs) · [sysinfo_windows.rs](../src/platform/sysinfo_windows.rs) · [proc_linux.rs](../src/platform/proc_linux.rs) · [proc_windows.rs](../src/platform/proc_windows.rs) · [wsl.rs](../src/platform/wsl.rs) |
| 服务生命周期与零停机热升级 | [service/mod.rs](../src/service/mod.rs) · [service/hot_upgrade.rs](../src/service/hot_upgrade.rs) | [service/linux/](../src/service/linux/) · [service/windows/](../src/service/windows/) · [service/port22.rs](../src/service/port22.rs) |
| QuickJS 与持久 REPL | [qjs/mod.rs](../src/qjs/mod.rs) | [qjs/host.rs](../src/qjs/host.rs) · [qjs/io.rs](../src/qjs/io.rs) · [qjs/net.rs](../src/qjs/net.rs) · [qjs/modules.rs](../src/qjs/modules.rs) · [qjs/cua_repl.rs](../src/qjs/cua_repl.rs) |
| 远程发现、Skill 索引与 MCP | [agent/mod.rs](../src/agent/mod.rs) · [agent/mcp.rs](../src/agent/mcp.rs) | [agent/skill_index.rs](../src/agent/skill_index.rs) · [agent/agent-mcp.json](../src/agent/agent-mcp.json) · [skills/dropbear-plus/](../skills/dropbear-plus/) |
| Windows 桌面控制（CUA，仅 Windows） | [cua/mod.rs](../src/cua/mod.rs) | [cua/entry.rs](../src/cua/entry.rs) · [cua/ax.rs](../src/cua/ax.rs) · [cua/cdp.rs](../src/cua/cdp.rs) · [cua/overlay.rs](../src/cua/overlay.rs) · [cua/rdp.rs](../src/cua/rdp.rs) · [cua/screenshot.rs](../src/cua/screenshot.rs) |

## 目录树

```text
DropbearPlus/
├── Cargo.toml / Cargo.lock          主工程（package: dropbear-plus）
├── build.rs                         版本注入、copyparty 静态资源嵌入、Windows WSL 桥接嵌入
├── .cargo/config.toml               Windows MinGW 与 Linux ARM64 交叉链接器配置
├── .github/workflows/release.yml    多平台自动发布（Linux x64/arm64 + Windows x64/x86）
├── src/
│   ├── main.rs                      精简入口（调用 cli::run）
│   ├── lib.rs                       库导出树
│   ├── core/                        version.rs / paths.rs
│   ├── cli/                         mod.rs（CLI 解析、Help 与 Shim 路由）
│   ├── ssh/                         account.rs / server.rs / exec.rs / dbx.rs / sftp.rs / scp.rs
│   ├── platform/                    sysinfo{,_linux,_windows}.rs / proc{,_linux,_windows}.rs / wsl.rs
│   ├── service/
│   │   ├── mod.rs / hot_upgrade.rs / port22.rs
│   │   ├── linux/                   mod.rs (systemd) / hot_upgrade.rs (SCM_RIGHTS)
│   │   └── windows/                 mod.rs (SCM) / hot_upgrade.rs (NamedPipe) / install_cleanup.rs / reinstall.rs / ssh_migration.rs / startup.rs
│   ├── qjs/                         mod.rs / host.rs / io.rs / net.rs / modules.rs / cua_repl.rs / js/
│   ├── copyparty/                   mod.rs / config.rs / http.rs / vfs.rs / auth.rs / state.rs / archive.rs / assets.rs / web/
│   ├── agent/                       mod.rs / skill_index.rs / mcp.rs / agent-mcp.json
│   └── cua/                         Windows 专属桌面/浏览器/RDP/遮罩/截图引擎
├── skills/dropbear-plus/            内嵌跨平台操作 Skill 与主题文档
├── docs/                            架构、MCP、Linux 服务、Windows 服务与 CUA 文档
├── scripts/                         build.sh / build-cross.sh / build-via-wsl.ps1
├── tests/                           e2e_native.py / e2e_cua_stdio.py / live/
└── vendor/                          wsl-bridge / cua（历史参考包）
```

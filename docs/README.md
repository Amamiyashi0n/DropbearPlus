# DropbearPlus 仓库目录结构与维护入口

[项目首页](../README.md) · [多平台构建](common/building.md) · [原生 MCP](common/agent-mcp.md) · [Linux 服务](linux/service.md) · [Windows 服务](windows/service.md) · [Windows CUA](windows/cua.md)

仓库全层级（`src/platform/`、`src/service/`、`src/qjs/net/`、`src/cua/`、`docs/`、`scripts/`、`tests/`、`vendor/`）均按 **通用层（`common` / 模块根）+ `linux/` + `windows/`** 的对称多平台规则组织。

## 按功能查找

| 功能模块 | 通用入口 | Linux 实现 | Windows 实现 |
| --- | --- | --- | --- |
| 核心版本与跨平台路径 | [core/version.rs](../src/core/version.rs) · [core/paths.rs](../src/core/paths.rs) | POSIX 路径与权限 | Win32 / ProgramData 路径 |
| CLI 参数与 Shim 路由 | [cli/mod.rs](../src/cli/mod.rs) · [main.rs](../src/main.rs) · [lib.rs](../src/lib.rs) | `qjs`/`copyparty`/`bg`/`runas-user` 软链 | 全部 CLI Shim 与 CUA 硬链接 |
| SSH 登录、Shell、SFTP/SCP/DBX | [ssh/server.rs](../src/ssh/server.rs) · [account.rs](../src/ssh/account.rs) · [exec.rs](../src/ssh/exec.rs) · [sftp.rs](../src/ssh/sftp.rs) · [scp.rs](../src/ssh/scp.rs) · [dbx.rs](../src/ssh/dbx.rs) | POSIX Shell 与权限位 | Windows Shell 与盘符规范化 |
| 内嵌文件传输（copyparty） | [copyparty/mod.rs](../src/copyparty/mod.rs) | `setsid` 脱离与 `mtime` | 原生 HTTP/WebDAV/`up2k` |
| OS 抽象层（监控 / 进程 / WSL） | [platform/sysinfo.rs](../src/platform/sysinfo.rs) · [platform/proc.rs](../src/platform/proc.rs) · [platform/wsl.rs](../src/platform/wsl.rs) | [platform/linux/](../src/platform/linux/)（`proc.rs` · `sysinfo.rs`） | [platform/windows/](../src/platform/windows/)（`proc.rs` · `sysinfo.rs` · `wsl.rs`） |
| 服务生命周期与零停机热升级 | [service/mod.rs](../src/service/mod.rs) · [hot_upgrade.rs](../src/service/hot_upgrade.rs) · [port22.rs](../src/service/port22.rs) | [service/linux/](../src/service/linux/)（`systemd` + `SCM_RIGHTS`） | [service/windows/](../src/service/windows/)（SCM + Named Pipe） |
| QuickJS 与网络/HTTPS | [qjs/mod.rs](../src/qjs/mod.rs) · [host.rs](../src/qjs/host.rs) · [io.rs](../src/qjs/io.rs) · [modules.rs](../src/qjs/modules.rs) · [cua_repl.rs](../src/qjs/cua_repl.rs) | [qjs/net/linux.rs](../src/qjs/net/linux.rs)（`rustls` TLS 1.2/1.3） | [qjs/net/windows.rs](../src/qjs/net/windows.rs)（WinHTTP） |
| 远程发现、Skill 索引与 MCP | [agent/mod.rs](../src/agent/mod.rs) · [mcp.rs](../src/agent/mcp.rs) · [skill_index.rs](../src/agent/skill_index.rs) · [skills/dropbear-plus/](../skills/dropbear-plus/) | 动态回报 Linux/UID/GID 与 `cua: false` | 动态回报 Windows/WTS 与 `cua: true` |
| 桌面控制（CUA，仅 Windows） | [cua/mod.rs](../src/cua/mod.rs) · [cua/entry.rs](../src/cua/entry.rs) | 返回 `only supported on Windows` | [cua/windows/](../src/cua/windows/)（`ax` · `cdp` · `overlay` · `rdp` · `screenshot`） |

## 完整目录树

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
│   ├── copyparty/                   mod.rs / config.rs / http.rs / vfs.rs / auth.rs / state.rs / archive.rs / assets.rs / web/
│   ├── agent/                       mod.rs / skill_index.rs / mcp.rs / agent-mcp.json
│   ├── platform/
│   │   ├── mod.rs / sysinfo.rs / proc.rs / wsl.rs
│   │   ├── linux/                   mod.rs / proc.rs / sysinfo.rs
│   │   └── windows/                 mod.rs / proc.rs / sysinfo.rs / wsl.rs
│   ├── service/
│   │   ├── mod.rs / hot_upgrade.rs / port22.rs
│   │   ├── linux/                   mod.rs (systemd) / hot_upgrade.rs (SCM_RIGHTS)
│   │   └── windows/                 mod.rs (SCM) / hot_upgrade.rs (NamedPipe) / install_cleanup.rs / reinstall.rs / ssh_migration.rs / startup.rs
│   ├── qjs/
│   │   ├── mod.rs / host.rs / io.rs / modules.rs / cua_repl.rs / js/
│   │   └── net/                     mod.rs / linux.rs (rustls) / windows.rs (WinHTTP)
│   └── cua/
│       ├── mod.rs / entry.rs        跨平台 CLI/JSON/协议外壳与 cua-mcp 入口
│       └── windows/                 mod.rs / ax.rs / cdp.rs / overlay.rs / rdp.rs / screenshot.rs
├── skills/dropbear-plus/            编译期内嵌的跨平台操作 Skill 与主题文档
├── docs/
│   ├── README.md                    本导航与目录说明
│   ├── common/                      building.md / agent-mcp.md
│   ├── linux/                       service.md
│   └── windows/                     service.md / cua.md
├── scripts/
│   ├── README.md                    三条构建链路说明
│   ├── build.sh                     统一多平台构建与测试驱动（CI 与各平台共用入口）
│   ├── linux/                       build.sh（Linux → Linux）
│   └── windows/                     build.ps1（Windows → Windows 原生） / build-from-linux.sh（Linux → Windows） / build-via-wsl.ps1（Windows → WSL） / build-cross.sh（兼容入口）
├── tests/
│   ├── README.md                    测试分层说明
│   ├── common/                      e2e_native.py / e2e_cua_stdio.py
│   └── windows/live/                e2e_cua_rdp_live.js（隔离会话实机验证）
└── vendor/
    ├── README.md                    伴随包平台归属说明
    └── windows/                     wsl-bridge/（嵌入 Windows 构建） / cua/（历史参考包）
```

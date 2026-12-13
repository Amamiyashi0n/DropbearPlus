# DropbearWin 仓库目录树

[项目首页](../README.md) · [远程发现与 MCP](agent-mcp.md) · [Rust CUA](cua-rust.md) · [Windows 服务](windows-service.md)

## 按任务查找

| 要修改的功能 | 入口 | 相关文件 |
| --- | --- | --- |
| 主程序参数、内嵌 CUA 启动 | [main.rs](../src/main.rs) | [共享库及兼容导出](../src/lib.rs) · [CUA 参数分发](../src/cua/entry.rs) |
| SSH 登录、会话和子系统 | [server.rs](../src/ssh/server.rs) | [认证](../src/ssh/account.rs) · [命令分发](../src/ssh/exec.rs) · [结构化执行](../src/ssh/dbx.rs) |
| 传输和默认目录 | [sftp.rs](../src/ssh/sftp.rs) | [SCP 与压缩传输](../src/ssh/scp.rs) |
| 远程 Skill 和主题 | [主说明](../skills/dropbear-win/SKILL.md) · [主题文档](../skills/dropbear-win/references/) | [索引注册](../src/agent/skill_index.rs) · [发现与摘要](../src/agent/mod.rs) |
| MCP 工具和资源 | [请求处理](../src/agent/mcp.rs) | [嵌入式描述](../src/agent/agent-mcp.json) · [协议参考](../skills/dropbear-win/references/mcp.md) |
| 桌面与浏览器 | [CUA 调度](../src/cua/mod.rs) | [辅助功能树](../src/cua/ax.rs) · [CDP](../src/cua/cdp.rs) · [遮罩](../src/cua/overlay.rs) · [截图](../src/cua/screenshot.rs) · [RDP](../src/cua/rdp.rs) |
| 脚本与持久会话 | [QuickJS](../src/qjs/mod.rs) · [CUA REPL](../src/qjs/cua_repl.rs) | [模块加载](../src/qjs/modules.rs) · [宿主接口](../src/qjs/host.rs) · [脚本 I/O](../src/qjs/io.rs) · [网络](../src/qjs/net.rs) · [内嵌 JS](../src/qjs/js/) |
| 安装、升级、卸载 | [Windows 服务](../src/service/mod.rs) | [重装与身份恢复](../src/service/reinstall.rs) · [旧文件识别](../src/service/install_cleanup.rs) · [热升级](../src/service/hot_upgrade.rs) |
| Windows 运行环境 | [系统信息](../src/platform/sysinfo.rs) | [用户会话](../src/platform/win_runas.rs) · [WSL 监管](../src/platform/wsl.rs) |

## 目录树

下面展开主工程。第三方包、生成物和 Git 内部数据只列入口。

```text
DropbearWin/
├── README.md                       项目首页
├── AGENTS.md / CLAUDE.md           协作与构建指引
├── LICENSE / LICENSES/             许可文本
├── Cargo.toml / Cargo.lock         主工程与依赖
├── build.rs                        编译时嵌入 WSL 桥接程序
├── .cargo/config.toml              交叉链接器配置
├── .gitattributes / .gitignore     Git 文件规则
├── .github/workflows/release.yml   发布流水线
├── .agent/                         运维、CUA 行为说明及历史记录
├── src/
│   ├── main.rs                     dropbear-win
│   ├── lib.rs                      共享库
│   ├── ssh/
│   │   ├── mod.rs
│   │   ├── account.rs / server.rs / exec.rs
│   │   └── dbx.rs / scp.rs / sftp.rs
│   ├── agent/
│   │   ├── mod.rs / skill_index.rs
│   │   └── mcp.rs / agent-mcp.json
│   ├── cua/
│   │   ├── mod.rs / entry.rs
│   │   ├── ax.rs / cdp.rs / overlay.rs
│   │   └── rdp.rs / screenshot.rs
│   ├── qjs/
│   │   ├── mod.rs / cua_repl.rs
│   │   ├── host.rs / io.rs / modules.rs / net.rs
│   │   └── js/
│   │       └── path.js / runtime.js / web.js
│   ├── service/
│   │   └── mod.rs / hot_upgrade.rs / install_cleanup.rs / reinstall.rs
│   └── platform/
│       └── mod.rs / sysinfo.rs / win_runas.rs / wsl.rs
├── skills/dropbear-win/
│   ├── SKILL.md
│   ├── agents/openai.yaml
│   └── references/
│       ├── host.md / mcp.md / qjs.md
│       └── cua.md / sessions.md / transfer.md
├── docs/
│   └── README.md / agent-mcp.md / cua-rust.md / windows-service.md
├── scripts/
│   └── build-cross.sh / build-via-wsl.ps1
├── tests/
│   ├── e2e_native.py               Windows 临时 SSH 回环实例
│   ├── e2e_cua_stdio.py            MCP 标准输入输出
│   └── live/e2e_cua_rdp_live.js    隔离环境的真实桌面测试
├── vendor/
│   ├── wsl-bridge/                 配套 Rust 子工程及其 Skill
│   └── cua/                        原版 CUA 参考包
├── build/build-manifest.json       本地校验清单
└── dist/
    ├── dropbear-win-x64-0.1.0.git<sha8>.exe
    └── dropbear-win-x86-0.1.0.git<sha8>.exe
```

## 维护约定

- 从仓库根目录运行 [构建脚本](../scripts/build-cross.sh)。用 `--test-only` 跑宿主单测，用 `--test` 跑单测并构建 Windows 产物。Windows 可使用 [PowerShell 入口](../scripts/build-via-wsl.ps1)。
- [本机回环测试](../tests/e2e_native.py)验证 SSH、文件传输和远程索引。[标准输入输出测试](../tests/e2e_cua_stdio.py)覆盖主程序及其 CUA 硬链接。需要真实桌面、RDP 和浏览器的测试单独放在 [tests/live/](../tests/live/)。
- 新增远程主题时，同步更新 Skill 导航、主题注册和 MCP 资源清单。WSL 主题直接引用 [子工程 Skill](../vendor/wsl-bridge/skills/wsl-bridge/SKILL.md)。运行时读取编译进程序的内容。
- [vendor/cua/](../vendor/cua/) 保留原始布局与二进制文件，Rust CUA 的实现位于 [src/cua/](../src/cua/)。修改 Rust 版无需同步修改旧 Node 包。
- [运维说明](../.agent/OPERATIONS.md)与 [CUA 行为说明](../.agent/CUA-PARITY.md)记录维护细节。[交接记录](../.agent/HANDOVER.md)和[早期反馈](../.agent/AGENT-FEEDBACK-2026-12-05.md)描述对应日期的情况。

# DropbearWin

版本从 `0.1.0` 开始，`--version`、SSH 和 MCP 共用 `DropbearWin-0.1.0.git<提交号前8位>`。正式构建前先执行 `git commit`。构建脚本检查工作区和暂存区，发现未提交的修改或新文件就停止。单独运行 `--test-only` 仍可测试开发中的修改。完整提交号见 `build/build-manifest.json` 的 `gitCommit` 和远端清单的 `git_commit`。

`DropbearWin` 是使用 **Rust**（`russh` + `tokio` + `windows-sys`）构建的原生 Windows 单二进制 SSH2 / SFTP v3 / SCP 服务端，内置 QuickJS-NG（`qjs`）、跨会话原生桌面与 CDP 浏览器自动化引擎（`cua` / `@oai/sky` / `@oai/cua` / `--cua-mcp`）、`127.0.0.1` 无头回环 RDP 登录保活与机器级 DPAPI 零会话冷启动自愈（`rdp`）、原生 stdio MCP（`--mcp`）、滚动零停机热升级（`--hot-upgrade`）及零依赖 Rust-mux `wsl-bridge`（WSL1/WSL2）。

---

[目录树](docs/README.md) · [远程 MCP](docs/agent-mcp.md) · [Rust CUA](docs/cua-rust.md) · [Windows 服务](docs/windows-service.md)

## 内嵌 Rust CUA

主程序通过 `--cua-mcp` 提供 stdio 服务。执行 `--install-autostart` 会同步建立 `cua-mcp.exe` 硬链接，更新和卸载由同一个安装流程管理。详见[安装与旧版清理范围](docs/windows-service.md)。

默认发布包只有 `dropbear-win-x64-0.1.0.git<提交号前8位>.exe` 和 `dropbear-win-x86-0.1.0.git<提交号前8位>.exe`。安装后服务仍使用固定文件名，下面的便携命令请替换成实际下载的文件名。按系统架构选一个即可，CUA、QuickJS、MCP、Skill 与 WSL 桥接程序均已内嵌。CUA 无需 Node.js 或外部 Helper。

```powershell
& (Get-Item .\dist\dropbear-win-x64-*.exe).FullName --cua-mcp
```

## 内置 qjs 运行时

`qjs -e` / `-p`、脚本文件和 stdin 都在同一套宿主绑定上运行。没有脚本时，终端打开行式 REPL，管道按脚本读取到 EOF。传 `-i` 可在主入口之后进入 REPL，`-I FILE` 按指定次序预加载，`--std` 挂载 `std`、`os`、`bjson`。默认堆上限 256 MiB，`--memory-limit` / `--stack-size` 接受字节数或 K/M/G 后缀。

- `.mjs` 默认按 ESM 执行，`-m` / `--script` 可显式选择模式。ESM 支持顶层 `await` 和动态 `import()`。`require()` 支持相对路径、JSON、`node_modules` 和循环 CommonJS 引用。
- 内置 `path` 同时提供 `posix` / `win32`。可导入 `qjs:std`、`qjs:os`、`qjs:bjson`，以及 `fs`、`path`、`proc`、`child_process`、`net`、`http` / `https`、`crypto`、`url`、`util`、`events`。
- 二进制文件直接以字节视图传递。大文件用 `fs.open/read/write/seek/close` 分块处理，另有 `fstat/fsync`、`stat/lstat`、`realpath`、`walk/glob`。`env.chdir/set/unset` 仅更改本运行时，后续 I/O 和子进程使用更新后的目录或环境。
- 定时器和 Promise 在独立脚本中也会推进。全局提供 UTF-8 `TextEncoder/TextDecoder`、`URL/URLSearchParams`、基于 WinHTTP 的异步 `fetch`、`Headers/Response` 及 SHA-256、HMAC、随机数和 UUID。
- SSH 子系统 `dropbear-qjs-v1` 的 `QJS1` JSON 头可传 `module`、`script`、`std`、`include`（数组）、`interactive`、`memory-limit` 和 `stack-size`。非 PTY 命令也可直接使用相同的 qjs 命令行参数。


## 核心特性

- **单二进制 Rust 异步服务端（内置 `qjs` + 内置 MCP + 零拆包 Skill）**：
  - 基于 `russh` + `tokio` 实现 SSH2 服务端、密码认证、公钥认证、`exec`/`shell`、`direct-tcpip` 端口转发及原生 **SFTP v3**。
  - 内置 **QuickJS-NG（`qjs`）**（`"qjs": true`，支持 `-e`/`-p`/`<file>`/`-` stdin 零落盘及 `fs`/`env`/`hash` 宿主 API）与原生 **stdio MCP 服务端**（`--mcp` / `__dropbear_win_mcp_serve__`），所有 Skill 与 MCP 均内嵌于单 exe 中，不在磁盘拆包释放冗余文件。
- **SSH 账号与密钥**：
  - 使用 `account.conf` 两行格式：用户名 + `pbkdf2-sha256$<iterations>$<salt_hex>$<digest_hex>`（默认 100,000 次迭代，带并发 `Semaphore` 限流）。
  - 支持 `authorized_keys`（OpenSSH 公钥格式）认证，自动加载或生成 `hostkey_ed25519_openssh`。
- **Windows 原生运维能力**：
  - **Windows SCM 服务**：内置 `--service [name]`、`--install-autostart`、`--uninstall`、`--service-name`。
  - **实时注册表 `PATH` 刷新**：每次命令执行动态合并 `HKLM` 与 `HKCU` 环境变量 `Path`。
  - **长命令自动暂存**：超过 7.5 KB 的 `cmd`/`powershell` 命令自动落盘至临时脚本执行，绕过 Windows `cmd.exe` 8 KB 命令行上限。
  - **跨会话桌面自动化（CUA）与无头回环 RDP 自愈**：内置 `cua` / `--cua-mcp [--user <name>|--session <id>]`（原生暴露 `@oai/sky`、`@oai/cua`、`nodeRepl`，支持 UIAutomation 18 层树、紧凑 Baseline JPEG 多分块截图、CDP 浏览器控制与 `"Cua is using your computer · Esc to cancel"` 视觉遮罩）与内置 `rdp`（`127.0.0.1` TLS/CredSSP 回环登录保活、`turn_ended` 0% 空闲 DWM 抑制，经 `rdp save-profile --user <u> --password-stdin` 机器级 DPAPI 封存后支持开机零会话冷启动自动登录）。
  - **滚动零停机热升级**：内置 Supervisor + Named-Pipe Worker 架构（`--hot-upgrade <exe>`、`--hot-status`），升级期间不断开在途 SSH 会话并自动原子同步安装目录。
  - **静默用户切换与脱离启动**：内置 `runas-user`（`--list`、`--active`、`--session <id>`、`--admin`/`--elevated`、`--in-session`、`-p <pwd>`）、`bg`（`CREATE_BREAKAWAY_FROM_JOB`，断连不退出并返回 JSON `pid`）及本地 `--desktop-launch`。
  - **结构化执行子系统**：内置 `dropbear-exec-v1`（支持 DBX1 与 Base64 编码的 DBX2，传递精确 argv、工作目录、环境和原始二进制 `stdin`）。
- **内嵌 Agent 自发现与 Skill**：
  - 编译期内嵌 Skill 与 MCP 描述。发现端点直接返回内容及 SHA-256，不释放到磁盘。MCP 客户端连接方式见 [原生 MCP](docs/agent-mcp.md)。
  - SSH 登录横幅列出运行版本、可用工具和发现命令，并提供 [远程主题索引](docs/agent-mcp.md#远程主题索引) `__dropbear_win_index__`、`__dropbear_win_probe__`、`__dropbear_win_guide__`、`__dropbear_win_skill__`、`__dropbear_win_manifest__`、`__dropbear_win_mcp__` 及只读查询命令 `uname`/`sysinfo`/`cpuinfo`/`meminfo`/`diskinfo`/`toolsinfo`。
- **内嵌 WSL 桥接程序（WSL1 和 WSL2）**
  - 两个版本都内嵌 x64 版桥接程序和静态 Linux Broker。WSL 功能需要支持 x64 的 Windows 和已配置的 WSL 环境。
  - 安装或运行时可释放 `wsl-bridge.exe`，供 `wsl-bridge` 和 `wsl-bash` 使用。

---

## 快速开始

### 1. 初始化账号与前台启动

```powershell
# 初始化或更新账号（默认写入数据目录的 account.conf）
.\dropbear-win-x64.exe --data-dir C:\ProgramData\DropbearWin --set-account <user> <password>

# 前台监听（默认 0.0.0.0:22）
.\dropbear-win-x64.exe -p 22222 -b 127.0.0.1 --data-dir C:\ProgramData\DropbearWin
```

### 2. 安装 / 卸载 Windows 服务

**从便携版确认重装会注销旧服务，并用本次配置替换旧 SSH 账号、主机密钥和授权公钥。** 仅更新程序时请使用 `--hot-upgrade`。详见[重新安装](docs/windows-service.md#从便携版重新安装)。

```powershell
# 以管理员权限安装并启动 DropbearWin 自动服务（默认端口 22）
.\dropbear-win-x64.exe --install-autostart

# 指定自定义端口或服务名
.\dropbear-win-x64.exe --service-name DropbearWin --port 22 --install-autostart

# 停止并卸载服务（保留 C:\ProgramData\DropbearWin 下的账号与主机密钥）
.\dropbear-win-x64.exe --uninstall
```

### 3. 连接与常用内置命令

文件传输**推荐优先使用内嵌 Rust `copyparty`**（`copyparty` / `--copyparty` / MCP `dropbear_copyparty`），提供原版 Web 前端、`up2k` 断点续传与 SHA-512 去重、WebDAV 挂载、流式 ZIP/TAR 下载和带密码分享链接；不便开 HTTP 端口或受限 SSH 链路下回退至 `scp -z` / `scp -O -C` 或 SFTP v3。SFTP 和 SCP 的默认传输目录可通过 `__dropbear_win_probe__` 的 `sftp_default_dir` 查询。服务优先使用已登录用户的临时目录，其次是内置管理员的临时目录。最后回退到 `<exe_dir>\temp`，该目录会在启动和退出时清理。需要持久保存的文件请指定绝对路径。

```sh
# 推荐：内嵌 copyparty HTTP/WebDAV/up2k 文件传输
dropbear-win-x64.exe --copyparty -p 3923 -a ops:<password> -v "C:\Share::r,ops:rwmda."
dropbear-win-x64.exe --copyparty --reuse-dropbear-account -v "C:\Share::r"

# 回退：基础命令执行与 SFTP v3 / SCP 文件传输
ssh user@windows-host whoami
sftp user@windows-host

# Agent 自发现与内嵌 Skill 查询
ssh -T user@windows-host __dropbear_win_index__
ssh -T user@windows-host __dropbear_win_skill__ cua
ssh user@windows-host __dropbear_win_probe__
ssh user@windows-host __dropbear_win_guide__
ssh user@windows-host __dropbear_win_skill__
ssh user@windows-host __dropbear_win_manifest__

# 只读系统信息
ssh user@windows-host sysinfo
ssh user@windows-host toolsinfo

# 用户切换与后台脱离进程
ssh user@windows-host runas-user --list
ssh user@windows-host runas-user --active whoami
ssh user@windows-host bg --log C:\Windows\Temp\job.log cmd /c "echo ok"

# WSL1/WSL2 直通（桥接程序已内嵌）
ssh user@windows-host wsl-bridge status
ssh user@windows-host wsl-bridge skill
ssh user@windows-host wsl-bash -c "whoami && uname -r"
```

### 4. CLI 参数一览

| 参数 | 说明 |
| --- | --- |
| `-p, --port <port>` | 监听端口（默认 `22`） |
| `-b, --bind <addr>` | 绑定地址（默认 `0.0.0.0`） |
| `--data-dir <dir>` | 指定数据目录（优先级高于 `DROPBEAR_WIN_DATA_DIR` / 默认目录） |
| `--set-account <user> <pass>` | 生成/更新 PBKDF2-HMAC-SHA256 `account.conf` 并退出 |
| `--service [name]` | 以 Windows SCM 服务模式运行（默认 `DropbearWin`） |
| `--install-autostart` / `--uninstall` | 安装并启动 / 停止并删除 Windows 服务 |
| `--service-name <name>` | 指定 Windows 服务名 |
| `--mcp` / `--cua-mcp [--user USER] [--session ID]` | 启动通用 stdio MCP 或持久化 CUA JavaScript REPL MCP 服务 |
| `rdp <status\|ensure\|disconnect\|save-profile\|get-profile\|clear-profile>` | 内置 `127.0.0.1` 无头回环 RDP 会话引导与 DPAPI 凭据库管理 |
| `cua <sessions\|windows\|ax\|screenshot\|click\|type\|paste\|key\|launch...>` | 跨 WTS 会话原生桌面与 CDP 浏览器控制 |
| `screenshot [--user USER\|--session ID] [--format jpeg\|png] [--include-overlay]` | 跨 WTS 会话 PNG / Baseline JPEG 桌面或窗口截图 |
| `--hot-upgrade <new_exe>` / `--hot-status` | 滚动零停机热切换 Worker 代际或查询运行代际状态 |
| `--desktop-launch [--session ID] [--expect-user USER] <prog> [args...]` | 在目标交互桌面会话中以用户令牌启动程序（拒绝 Session 0） |
| `--dropbear-win-probe\|guide\|skill\|manifest\|mcp` | 本地打印对应 Agent 自发现信息并退出 |

---

## 构建（Pure Rust 交叉编译）

构建仅需 Rust 工具链（`x86_64-pc-windows-gnu` 与 `x86_64-unknown-linux-musl`）及 `mingw-w64` 交叉编译工具链，不再依赖 Autoconf / Makefile / 旧版 C Dropbear。

### 构建依赖（Debian WSL / Linux 容器）

```bash
sudo apt-get update && sudo apt-get install -y python3 file gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu x86_64-unknown-linux-musl
```

### 统一单缓存测试与交叉编译

所有宿主机单元测试、`vendor/wsl-bridge` 以及 `dropbear-win`（`x64` / `x86`）统一共享**唯一** Cargo 编译缓存 `${DROPBEAR_BUILD_ROOT:-~/.cache/dropbear-win}/target`（自动清扫意外残留的 `./target`、`wsl-bridge-target`、`test-target` 并修剪过期构建哈希，避免多份缓存膨胀）：

```bash
# 仅运行宿主机单元测试（复用同一缓存）
./scripts/build-cross.sh --test-only

# 运行单元测试 + 全架构交叉编译（输出至 dist/）
./scripts/build-cross.sh --test

# 仅快速编译 x64 架构
./scripts/build-cross.sh --architecture x64
```

构建流程如下。
1. `rustc --target x86_64-unknown-linux-musl` 编译静态 Linux Broker（`vendor/wsl-bridge/src/broker-linux.bin`）。
2. 在 Cargo 缓存中编译 x64 版 WSL 桥接程序，由 `build.rs` 嵌入主程序。
3. 校验内嵌内容后，将两份主程序放入 `dist/`，将 SHA-256 清单写入 `build/build-manifest.json`。指定 `--architecture x64` 或 `x86` 时只输出对应架构。

Windows 侧可通过 `powershell -ExecutionPolicy Bypass -File scripts/build-via-wsl.ps1 -TestOnly` 或 `powershell -ExecutionPolicy Bypass -File scripts/build-via-wsl.ps1 -Test -Deploy` 委托 `wsl-bridge.exe` 执行同一单缓存流水线；推送 `v*` Tag 会触发 `.github/workflows/release.yml` 在 `debian:trixie` 容器中自动构建并发布 GitHub Release。

---

## 原生回环回归

Windows 端准备 Python 和 `paramiko` 后运行：

```powershell
# 本机回环测试和 CUA 标准输入输出测试
python tests\e2e_native.py (Get-Item .\dist\dropbear-win-x64-*.exe).FullName
python tests\e2e_cua_stdio.py (Get-ChildItem .\dist\dropbear-win-*.exe).FullName

# Tier-2 隔离测试机真实无头 RDP + 桌面 CUA + 遮罩 + CDP 回归（仅在专用测试主机隔离会话运行）
# 先设置测试账号 RDP_E2E_USER，并通过密钥管理器设置 RDP_E2E_PASS
node tests\live\e2e_cua_rdp_live.js --user $env:RDP_E2E_USER
```

`e2e_native.py` 仅启动临时数据目录与隔离 DPAPI 目录下的回环实例，不触碰生产 22 端口，也不执行任何 GUI 桌面操作。

## 仓库结构与许可

[完整目录树和维护入口](docs/README.md)列出源码、测试和内嵌资源的位置。

| 目录 | 职责 |
| --- | --- |
| [src/ssh/](src/ssh/) | SSH 身份验证、会话、命令、SFTP、SCP 和 DBX |
| [src/agent/](src/agent/) | 远程发现、Skill 索引和两个 MCP 端点 |
| [src/cua/](src/cua/) | Windows 桌面、浏览器、截图、遮罩和 RDP |
| [src/qjs/](src/qjs/) | QuickJS、内嵌 JS 和持久化 CUA REPL |
| [src/service/](src/service/) | 安装、清理、SCM 和热升级 |
| [src/platform/](src/platform/) | 系统信息、Windows 用户令牌和 WSL 桥接 |
| [skills/dropbear-win/](skills/dropbear-win/) | 内嵌操作指南和按需读取的主题文档 |
| [scripts/](scripts/) · [tests/](tests/) | 构建脚本和回归测试 |
| [vendor/](vendor/) | WSL 桥接子工程与原版 CUA 参考包 |

许可与版权见 [LICENSE](LICENSE)；目标仓库初始化时的 [MPL 2.0 许可文本](LICENSES/MPL-2.0.txt) 单独保留。

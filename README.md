# DropbearPlus

`DropbearPlus` 是基于 **Rust**（`russh` + `tokio` + `rquickjs`）构建的跨平台（**Windows & Linux**）单二进制 SSH2 / SFTP v3 / SCP / HTTP（内嵌 `copyparty`）服务端，内置 QuickJS-NG（`qjs`）、原生 stdio MCP（`--mcp`）、编译期内嵌 Skill、滚动零停机热升级（`--hot-upgrade`）以及 Windows 原生跨会话 CUA 桌面控制（`--cua-mcp` / `cua` / `rdp` / `screenshot`，**当前仅 Windows 支持**）。

版本遵循 **SemVer 2.0.0** 构建元数据规范：核心版本自 `0.0.1` 起，完整版本串为 `0.0.1+git.<提交号前8位>`（开发未提交工作区为 `0.0.1+git.<提交号前8位>.dirty`），由 `--version`、SSH 横幅（`SSH-2.0-DropbearPlus-0.0.1+git.<提交号前8位>`，符合 RFC 4253）、MCP 与 `build-manifest.json`（`semver` / `serverVersion`）共享；因 GitHub Releases 会把上传文件名中的 `+` 替换为 `.`，发布产物文件名统一使用 `0.0.1-git.<提交号前8位>`（Git tag 为 `v0.0.1`）。

---

[目录结构](docs/README.md) · [多平台构建](docs/common/building.md) · [原生 MCP](docs/common/agent-mcp.md) · [Linux 服务与热升级](docs/linux/service.md) · [Windows 服务与热升级](docs/windows/service.md) · [Windows CUA](docs/windows/cua.md)

## 平台能力矩阵

| 能力 | Windows (`x64` / `x86`) | Linux (`x64` / `arm64`) |
| --- | --- | --- |
| SSH2 / SFTP v3 / SCP / `scp -z` / `direct-tcpip` | 原生支持 | 原生支持（保留 POSIX 路径与权限） |
| 结构化执行子系统 `dropbear-exec-v1` (DBX1/DBX2) | 原生支持 | 原生支持 |
| 内嵌 `copyparty` (HTTP/WebDAV/`up2k`/流式 zip·tar/分享) | 原生支持 | 原生支持（含 `setsid` 脱离与 `mtime`） |
| 内嵌 QuickJS-NG (`qjs`, ESM/CJS/`fs`/`proc`/`net`/`fetch`) | 原生支持（WinHTTP HTTPS） | 原生支持（`rustls` TLS 1.2/1.3 HTTPS） |
| 内嵌 stdio MCP (`--mcp`) 与零拆包 Skill (`__dropbear_plus_*__`) | 原生支持 | 原生支持（自动回报真实 OS 与能力） |
| 系统监控 (`uname`/`sysinfo`/`cpuinfo`/`meminfo`/`diskinfo`/`toolsinfo`) | Win32 API + Registry PATH | `/proc` + `statvfs` + POSIX PATH |
| 用户切换与后台脱离 (`runas-user` / `bg`) | WTS 令牌 + `CREATE_BREAKAWAY_FROM_JOB` | `/etc/passwd` UID/GID 切换 + `setsid` |
| 系统服务 (`--install-autostart` / `--uninstall` / `--check-port22`) | Windows SCM + IPHelper | `systemd`（系统/用户单元）+ procfs |
| 滚动零停机热升级 (`--supervisor` / `--hot-upgrade` / `--hot-reload` / `--hot-status`) | Named Pipe + `WSADuplicateSocketW` | Unix `SOCK_SEQPACKET` + `SCM_RIGHTS` FD 传递 |
| 桌面控制 CUA / 截图 / 无头回环 RDP (`--cua-mcp` / `cua` / `rdp` / `screenshot`) | 原生支持 | **暂仅 Windows 支持**（调用返回清晰提示） |
| 内嵌 `wsl-bridge` (`wsl-bridge` / `wsl-bash`) | 原生内嵌 | 不适用（Linux 原生即 POSIX 环境） |

## 快速开始

### Linux

```bash
# 1. 初始化 SSH 账号（默认写入 <exe_dir>/dropbear-plus-data/account.conf，权限 0600）
./dropbear-plus --data-dir /var/lib/dropbear-plus --set-account <user> <password>

# 2. 前台启动（支持 --supervisor 开启零停机热升级）
./dropbear-plus -b 0.0.0.0 -p 22222 --data-dir /var/lib/dropbear-plus
./dropbear-plus --supervisor -b 0.0.0.0 -p 22222 --data-dir /var/lib/dropbear-plus

# 3. 安装 / 卸载 systemd 服务（root 安装系统服务，普通用户安装 user 服务）
sudo ./dropbear-plus --port 22 --install-autostart
sudo ./dropbear-plus --uninstall

# 4. 零停机热升级与状态查询
./dropbear-plus --hot-status
./dropbear-plus --hot-upgrade /path/to/new-dropbear-plus
```

### Windows

```powershell
# 1. 初始化账号并前台启动
.\dropbear-plus-windows-x64.exe --data-dir C:\ProgramData\DropbearPlus --set-account <user> <password>
.\dropbear-plus-windows-x64.exe -p 22222 -b 127.0.0.1 --data-dir C:\ProgramData\DropbearPlus

# 2. 管理员权限安装 / 卸载 Windows SCM 服务
.\dropbear-plus-windows-x64.exe --install-autostart
.\dropbear-plus-windows-x64.exe --uninstall

# 3. 启动内嵌 Windows CUA stdio MCP
.\dropbear-plus-windows-x64.exe --cua-mcp
```

### 常用 SSH 与内置命令

```sh
# 推荐文件传输：内嵌 copyparty（Windows & Linux 通用）
dropbear-plus --copyparty -p 3923 -a ops:<password> -v "/srv/share::r,ops:rwmda."
dropbear-plus --copyparty --reuse-dropbear-account -v ".:/::r"

# Agent 自发现与内嵌 Skill（兼容旧版 __dropbear_win_*__ 别名）
ssh -T user@host __dropbear_plus_index__
ssh -T user@host __dropbear_plus_probe__
ssh -T user@host __dropbear_plus_guide__
ssh -T user@host __dropbear_plus_skill__ transfer
ssh -T user@host __dropbear_plus_manifest__

# 只读系统信息、用户会话与脱离后台进程
ssh user@host sysinfo
ssh user@host toolsinfo
ssh user@host runas-user --list
ssh user@host bg --log /tmp/job.log "sleep 10 && echo done"
```

## 构建与测试

所有目标共用统一单缓存 `${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target`：

```bash
# 1. Linux 编译 Linux（宿主机单测 + linux-x64）
./scripts/linux/build.sh --test

# 2. Linux 交叉编译 Windows（win-x64 + win-x86，含内嵌 wsl-bridge）
./scripts/windows/build-from-linux.sh --check-env
./scripts/windows/build-from-linux.sh --test

# 3. 单命令全平台 / 环境自检 / 仅单测
./scripts/build.sh --check-env --target all
./scripts/build.sh --test-only
./scripts/build.sh --test --target all

# 本地开发期允许未提交变更构建（仅调试用）
./scripts/build.sh --target linux-x64 --allow-dirty
```

```powershell
# 4. Windows 原生编译 Windows（无需 WSL，支持 -Toolchain auto|msvc|gnu）
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -CheckEnv -Target windows
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Test -Target win-x64 -BuildWslBridge
```

详见 [docs/common/building.md](docs/common/building.md)。

### 端到端回环测试（Linux & Windows）

需要 Python 3 和 `paramiko`：

```bash
python3 tests/common/e2e_native.py ./dist/dropbear-plus-linux-x64-*
python3 tests/common/e2e_cua_stdio.py ./dist/dropbear-plus-linux-x64-*
```

## 仓库目录结构

详见 [docs/README.md](docs/README.md)：

| 目录 | 职责 |
| --- | --- |
| `src/core/` | 版本标识、跨平台路径与环境变量兼容层 |
| `src/cli/` | 统一命令行路由与多名称 shim 分发 |
| `src/ssh/` | SSH2 认证、会话、POSIX/Windows 命令执行、SFTP v3、SCP (`-z`) 与 DBX |
| `src/platform/` | 跨平台 OS 抽象层（`linux/` + `windows/`，含 `proc`、`sysinfo`、`wsl`） |
| `src/service/` | 服务与热升级（`linux/` systemd + `SCM_RIGHTS`，`windows/` SCM + Named Pipe，`port22`） |
| `src/qjs/` | QuickJS-NG 引擎、内嵌 JS 模块、`net/{linux,windows}`（`rustls` / WinHTTP）与 CUA REPL |
| `src/copyparty/` | 内嵌纯 Rust `copyparty` HTTP/WebDAV/`up2k` 文件服务与前端资源 |
| `src/agent/` | 跨平台 Agent 自发现、Skill 索引与 stdio MCP 服务端 |
| `src/cua/` | 跨平台协议外壳与 `windows/` 专属桌面/UIAutomation/CDP/RDP/截图引擎（仅 Windows 支持） |
| `skills/dropbear-plus/` | 编译期内嵌的跨平台操作指南与主题文档 |
| `docs/` | 分层文档：`common/` · `linux/` · `windows/` |
| `scripts/` | 统一入口 `build.sh` 与平台目录 `linux/` · `windows/` |
| `tests/` | 分层测试：`common/`（跨平台回环）· `windows/live/`（Windows 隔离实机） |
| `vendor/` | 平台归属伴随包：`windows/wsl-bridge/` · `windows/cua/` |

许可与版权见 [LICENSE](LICENSE) 与 [LICENSES/](LICENSES/)。

# Linux 服务、端口检查与零停机热升级

`DropbearPlus` 在 Linux 上以单二进制方式运行，提供原生 `systemd` 服务管理、基于 `/proc` 的 TCP 22 占用检查、POSIX 用户切换与 `setsid` 脱离后台进程，以及基于 Unix `SOCK_SEQPACKET` + `SCM_RIGHTS` 文件描述符传递的滚动零停机热升级。

## 路径约定

| 模式 | 二进制安装目录 | 数据目录（`0700`，密钥/账号 `0600`） | systemd 单元 |
| --- | --- | --- | --- |
| Root（系统服务） | `/usr/local/lib/dropbear-plus/`（软链 `/usr/local/bin/dropbear-plus`） | `/var/lib/dropbear-plus` | `/etc/systemd/system/dropbear-plus.service` |
| 非 Root（用户服务） | `~/.local/lib/dropbear-plus/`（软链 `~/.local/bin/dropbear-plus`） | `~/.local/share/dropbear-plus` | `~/.config/systemd/user/dropbear-plus.service` |
| 便携模式 | 任意目录 | `<exe_dir>/dropbear-plus-data`（或 `--data-dir`） | 无 |

受管安装会在 `<install_dir>/bin/` 创建 `qjs`、`copyparty`、`bg`、`runas-user` 符号链接，不会覆盖系统原有的 `/usr/local/bin/qjs` 等第三方程序。

## 安装与卸载

```bash
# 初始化账号并安装系统服务
sudo ./dropbear-plus --set-account ops '<password>' --port 22 --install-autostart

# 检查 TCP 22 占用（只读，读取 /proc/net/tcp{,6} 与 /proc/<pid>/fd）
sudo ./dropbear-plus --check-port22

# 停止并卸载服务（默认保留账号与主机密钥；追加 --purge-data 清除已知数据文件）
sudo ./dropbear-plus --uninstall
```

在未运行 `systemd` PID 1 的容器环境中，`--install-autostart` 仍会完成二进制、Shims、数据目录与 unit 文件部署，并打印可直接运行的 `--supervisor` 启动命令。

## 零停机热升级（`SCM_RIGHTS`）

在 `--supervisor` 或 `--service` 模式下：
1. **Supervisor** 长期持有 TCP 监听套接字，并在运行时目录（`/run/dropbear-plus/` 或 `$XDG_RUNTIME_DIR/dropbear-plus/`）打开权限 `0600` 的控制套接字 `ctl-<service>.sock`。
2. **Worker** 从 `<data_dir>/workers/dropbear-worker-g<N>-p<PID>` 启动，与 Supervisor 建立 `AF_UNIX` `SOCK_SEQPACKET` 通道。每个新接入的 TCP 连接都由 Supervisor 通过 `SCM_RIGHTS` 传递 FD 给当前活跃 Worker。
3. 执行 `--hot-upgrade <new_binary>` 时，Supervisor 校验 ELF 头、拉起新一代 Worker 并等待 `ready` 握手，随后原子切换活跃路由（0 ms 监听空窗），同步替换已安装二进制，再向旧 Worker 发送 `drain` 使其在现有 SSH 会话全部自然结束后退出。

```bash
./dropbear-plus --hot-status
./dropbear-plus --hot-reload
./dropbear-plus --hot-upgrade /tmp/dropbear-plus-linux-x64-new
```

## 平台限制说明

桌面控制（`cua` / `--cua-mcp` 桌面动作 / `rdp` / `screenshot` / `--desktop-launch`）与 `wsl-bridge` 当前仅支持 Windows；在 Linux 上调用对应动作会明确返回 `"only supported on Windows"`，并在 `__dropbear_plus_probe__` 中标记 `"cua": false`。

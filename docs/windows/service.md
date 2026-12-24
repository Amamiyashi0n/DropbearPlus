# Windows 服务与热升级

`DropbearPlus` 在 Windows 上可以前台运行，也可以由 Windows SCM 作为服务运行（默认服务名 `DropbearPlus`，安装目录 `C:\Program Files\DropbearPlus`，数据目录 `C:\ProgramData\DropbearPlus`）。SSH 账号独立于 Windows 账号，服务默认以 LocalSystem 身份执行。用 `__dropbear_plus_probe__` 核对实际 Windows 身份。

Linux 端的 `systemd` 服务与 `SCM_RIGHTS` 热升级请见 [../linux/service.md](../linux/service.md)。

## 双击启动与故障排查

双击发布版 EXE 后，窗口显示版本、架构、管理员权限、路径和每一步的耗时。出现 `[OK]` 或 `[ERROR]` 后，按回车或关闭窗口才退出诊断。首次设置时密码输入不回显。若出现 UAC，详细安装过程会显示在管理员窗口。

- 选择安装服务后，等待 SSH 工作进程就绪再关闭窗口。服务在后台运行，随 Windows 自动启动。
- 首次使用时若不安装服务，可在第二个提示选择临时后台运行。此模式会显示 PID 和停止命令，关闭诊断窗口后仍运行，注销后不会自动启动。两个提示都拒绝则不启动。
- 双击已安装的程序会查询服务状态，避免重复监听。同一目录外的新安装包仍走原有重装确认流程。
- 诊断日志位于 `%TEMP%\DropbearPlus-startup-*.log`。临时后台服务另有 `%TEMP%\DropbearPlus-portable-*.log`。已安装服务的日志默认在 `%ProgramData%\DropbearPlus\service.log`，使用自定义数据目录时保存在该目录。诊断日志仅记录运行步骤，不录制键盘输入。
- 如果双击连第一行都没有显示，从已打开的 PowerShell 在发布目录执行 `& (Get-Item .\dropbear-plus-windows-x64-*.exe).FullName --startup-console`，查看系统加载错误和 `$LASTEXITCODE`。系统加载程序失败时可能还没有创建日志。常规命令行、MCP 与服务模式不增加暂停。

## 安装与配置

在管理员 PowerShell 中运行：

```powershell
.\dropbear-plus-windows-x64.exe --install-autostart
# 也可分开指定地址与端口
.\dropbear-plus-windows-x64.exe --install-autostart --bind 127.0.0.1 --port 22222
sc.exe qc DropbearPlus
sc.exe query DropbearPlus
```

内置安装把 EXE 放到系统盘的 `Program Files\DropbearPlus`，将 `account.conf`、`hostkey_ed25519_openssh` 和 `authorized_keys` 迁移到 `%ProgramData%\DropbearPlus` 后注册自动启动服务（兼容读取旧版 `DropbearWin` 目录）。即使 Windows 服务已经删除，默认安装也会用本次便携版的 SSH 账号和密钥替换 ProgramData 中残留的旧身份。缺少新主机密钥时会重新生成，缺少新授权公钥时不会继承旧授权。启动失败时会尝试恢复旧身份。日志、RDP 配置和其他用户文件不受影响。显式指定的数据目录仍按原配置使用。无有效账号时，可先用 `--setup` 或 `--set-account <user> <pass>` 初始化。安装会生成 CLI shims 和 `uninstall-dropbear-service.cmd`。MCP 直接用 EXE 的 `--mcp` 或 `--cua-mcp`，无外置脚本。

### 从 Windows OpenSSH 切换到 DropbearPlus

在目标机的本地管理员终端运行 `.\dropbear-plus-windows-x64.exe --check-port22` 可以只读检查 TCP 22。指定 `--bind 127.0.0.1` 可检查特定地址。端口空闲或由受管 DropbearPlus 占用时，按常规安装或重装流程处理。

双击 EXE 确认安装，或在本地交互终端运行 `--install-autostart`。仅当监听 PID 与 Windows 独立服务 `sshd` 的 PID 一致，且服务程序为 `sshd.exe` 时，安装器才提示切换。切换会影响 SSH 会话，DropbearPlus 使用自己的账号和主机密钥。按回车或输入 `N` 取消，输入 `Y` 后安装器会再次核对端口归属，正常停止 OpenSSH，并启动设为自动启动的 DropbearPlus。确认新服务持有监听端口且工作进程就绪后，安装器才将 `sshd` 启动类型设为禁用。若新服务启动或验证失败，安装器会尝试恢复 OpenSSH。

其他程序占用、多个 PID 冲突或无法核实身份时，安装器保留原程序并报告冲突。通过 SSH 或非交互模式安装不会自动停止 OpenSSH。使用其他端口、仅前台运行、热升级或开机启动时均不会触发迁移。

卸载 DropbearPlus 后，如需恢复 OpenSSH，在管理员 PowerShell 中执行 `Set-Service -Name sshd -StartupType Automatic` 和 `Start-Service -Name sshd`。如果原先手动启动，请将 `Automatic` 换成 `Manual`。

### 从便携版重新安装

从桌面等位置运行新版 EXE，使用它旁边的 `dropbear-plus-data`（兼容旧版 `dropbear-win-data`）。需要重新设置账号时可以运行 `--setup`。检测到同名受管服务后，确认 `Uninstall and reinstall? [y/N]` 将停止并注销原服务，替换主程序和 SSH 身份，再重新注册和启动服务。已有 SSH 会话会断开。

- 输入 `Y` 或 `Yes` 确认。输入 `N`、`No` 或直接回车取消并退出。其他输入会重新询问。非交互执行 `--install-autostart` 时不会询问。
- 默认安装使用便携版的账号和授权公钥。便携目录中缺少 `authorized_keys` 时清除原服务的授权公钥，缺少主机密钥时生成新密钥。客户端收到密钥变更警告时，先在目标机核对新指纹。
- 安装器在受保护的数据目录内暂存并校验新身份。服务报告运行后清除旧身份备份。启动失败时尝试恢复原文件和服务。若恢复失败，请查看错误信息及数据目录中的 `.ssh-reinstall`，不要直接删除恢复文件。
- 显式指定 `--data-dir` 会直接使用指定目录。重装不会清空其他用户文件、日志或 RDP 配置。只更新程序并保留账号时使用 `--hot-upgrade`。

首次安装时拒绝注册可继续前台运行。前台测试可使用 `-b 127.0.0.1 -p 22222 --data-dir <dir>`。

也可手工注册，由 SCM 以 `--service [name]` 启动。例如：

```powershell
New-Service -Name DropbearPlus -DisplayName 'DropbearPlus SSH Service' -BinaryPathName '"C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe" --service DropbearPlus --data-dir C:\ProgramData\DropbearPlus' -StartupType Automatic
Start-Service DropbearPlus
```

手工注册不迁移数据，请先初始化所选目录。排障时检查 SCM 状态及数据目录中的 `service.log`。

## 内嵌 CUA 的安装与清理

安装只需主程序。受管安装、服务启动和同步安装文件的热升级均会维护 `cua-mcp.exe` 硬链接以及 `cua-mcp.cmd`、`cua-repl.cmd`。这三个入口运行同一份内嵌 Rust CUA，卸载也会移除它们。可直接将 MCP 客户端指向 `C:\Program Files\DropbearPlus\cua-mcp.exe`。参见 [CUA 使用说明](cua.md)。

刷新入口成功后才清理安装目录顶层的旧版文件。仅删除主程序与已知入口的指定格式 `.prev` 备份，以及与已知 SHA-256 匹配的旧启动器、broker、host、helper 和 node_repl。跳过子目录、重解析点和内容不匹配的文件。被占用的文件记录到 pending，下次维护重试。安装输出、服务日志及热升级的 `install_maintenance.install_cleanup` 提供清理记录。旧版 Supervisor 的兼容维护结果见 service.log。

此清理不会递归移除旧运行时目录、用户资料或仓库中的 vendor/windows/cua。原有的 Codex notify 修复逻辑仍会处理旧版 cua-amiya-helper.exe 的通知包装。原有便携版迁移流程在满足条件时仍会清理便携副本及已迁移的数据文件。

## 热升级与卸载

服务以 Supervisor + Worker 模式运行时：

```bat
"C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe" --hot-status
"C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe" --hot-upgrade C:\Staging\dropbear-plus-windows-x64.exe
```

升级后新连接由新 Worker 处理，旧 Worker 继续处理已有连接。核对活动代数、PID、版本与 `synced_installed`，并用 SHA-256 确认安装文件已更新。旧版 Rust Supervisor 的安装维护结果由新 Worker 写入 `service.log`。

在本机管理员终端执行 `--uninstall` 停止并删除服务及安装文件，默认保留数据。明确希望删除账号、主机密钥和日志时才追加 `--purge-data`，它只清除允许列表中的文件，不递归清空数据目录。正在使用的文件可能需重启后才能删除。不要通过将被卸载的 SSH 服务执行此操作。

## 执行令牌与桌面会话

普通非 PTY 命令默认继承服务端令牌。`--default-user-session`、`DROPBEAR_DEFAULT_USER_SESSION` 或 `%ProgramData%\DropbearPlus\exec_policy.conf` 可选择已登录用户令牌。SSH exec 前缀 `--system` 明确选择服务端令牌。对前台实例来说这是启动该实例的身份，不会提权成 LocalSystem。

启动桌面程序前用 `runas-user --list` 核实会话，再调用 `--desktop-launch --session <id> --expect-user <user> <exe> [args...]`。该命令不会创建新的登录会话或解锁桌面。客户端配置见 [原生 MCP](../common/agent-mcp.md)。

# 多平台构建指南（Linux / 交叉编译 Windows / Windows 原生）

[项目首页](../../README.md) · [目录结构](../README.md) · [构建脚本索引](../../scripts/README.md)

`DropbearPlus` 支持三条独立的构建链路，统一输出到 `dist/` 并生成相同格式的 `build/build-manifest.json`（含 `buildMode`、`toolchain`、`cuaSupported`、`wslBridgeEmbedded` 与 `sha256`）：

## 1. Linux 编译 Linux（`linux-to-linux`）

入口：[scripts/linux/build.sh](../../scripts/linux/build.sh)（或 `./scripts/build.sh --target linux-x64|linux-arm64|linux`）。

```bash
# 环境自检
./scripts/linux/build.sh --check-env --target linux

# 宿主机单测 + Linux x64 发布包（有 musl-gcc 时编译静态 musl，否则自动回退 gnu）
./scripts/linux/build.sh --test

# 显式使用 glibc 动态链接 / 交叉编译 ARM64
./scripts/linux/build.sh --gnu-linux
./scripts/linux/build.sh --target linux-arm64 --test
```

依赖：
- `linux-x64`（静态 musl）：`rustup target add x86_64-unknown-linux-musl` + `musl-tools`（缺少 `musl-gcc` 时自动回退 `x86_64-unknown-linux-gnu`）。
- `linux-arm64`（静态 musl）：`rustup target add aarch64-unknown-linux-musl` + `aarch64-linux-musl-cross`（自动探测 `/opt/sdk/aarch64-linux-musl/bin` 与 `/opt/sdk/aarch64-linux-musl-cross/bin`；无 musl 交叉 GCC 时可回退 `aarch64-unknown-linux-gnu` + `/opt/sdk/aarch64-none-linux-gnu` 或 `libc6-dev-arm64-cross`）。

## 2. Linux 交叉编译 Windows（`linux-to-windows`）

入口：[scripts/windows/build-from-linux.sh](../../scripts/windows/build-from-linux.sh)（或 `./scripts/build.sh --target win-x64|win-x86|windows`；旧入口 `scripts/windows/build-cross.sh` 自动转发到此脚本）。

```bash
# 检查交叉工具链是否齐全
./scripts/windows/build-from-linux.sh --check-env

# 交叉编译 Windows x64 + x86（自动编译并内嵌 static musl Linux broker 与 wsl-bridge.exe）
./scripts/windows/build-from-linux.sh --test

# 仅编 x64；或跳过 wsl-bridge 构建独立 EXE
./scripts/windows/build-from-linux.sh --target win-x64
./scripts/windows/build-from-linux.sh --target win-x64 --skip-wsl-bridge
```

依赖（Debian / Ubuntu / Kali）：
```bash
rustup target add x86_64-pc-windows-gnu i686-pc-windows-gnu x86_64-unknown-linux-musl
sudo apt-get install gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64 \
  gcc-mingw-w64-i686 binutils-mingw-w64-i686 clang libclang-dev
```

说明：
- 默认会对 `wsl-bridge.exe` 执行 `x86_64-w64-mingw32-objdump` PE DLL 导入检查，强制要求仅依赖系统 Windows DLL（`-C link-arg=-static-libgcc`）；对主程序若有非系统 DLL 依赖则输出告警。
- `--no-wsl-bridge`：优先复用缓存的 `wsl-bridge.exe`，无缓存时降级为独立包（`wslBridgeEmbedded: false`）。
- `--skip-wsl-bridge`：强制不内嵌 `wsl-bridge.exe`。

## 3. Windows 原生编译 Windows（`windows-to-windows`，无需 WSL）

入口：[scripts/windows/build.ps1](../../scripts/windows/build.ps1)（支持 Windows PowerShell 5.1 与 PowerShell 7+）。

```powershell
# 环境自检（自动识别 MSVC 或 MinGW-w64）
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -CheckEnv -Target windows

# 宿主机单测 + 原生编译本机架构（默认 -Toolchain auto，优先 MSVC）
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Test

# 指定 MSVC 或 GNU 工具链、双架构，并可选编译内嵌 wsl-bridge（复用仓库内 broker-linux.bin）
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Toolchain msvc -Target windows -BuildWslBridge -Test
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Toolchain gnu  -Target win-x64 -NoWslBridge

# 指定已有 wsl-bridge.exe 并部署/热升级
powershell -ExecutionPolicy Bypass -File scripts\windows\build.ps1 -Target win-x64 -WslBridgePath C:\path\wsl-bridge.exe -Deploy
```

依赖：
- **MSVC**（默认）：Visual Studio Build Tools（勾选 “使用 C++ 的桌面开发”）+ `rustup target add x86_64-pc-windows-msvc`（编 `win-x86` 再加 `i686-pc-windows-msvc`）。
- **GNU**：MinGW-w64（MSYS2 / winlibs 加入 `PATH`）+ `rustup target add x86_64-pc-windows-gnu`（编 `win-x86` 再加 `i686-pc-windows-gnu`）；脚本会自动覆盖 `.cargo/config.toml` 中面向 Linux 交叉环境的链接器名称。
- **win-x86**：额外需要 LLVM / `libclang`（`rquickjs/bindgen`）。
- **wsl-bridge**：原生 Windows 无需 WSL 或 musl；传入 `-BuildWslBridge` 时直接复用已入库的 `vendor/windows/wsl-bridge/src/broker-linux.bin`。

## 4. 可选：Windows 委托 WSL 交叉编译 / 单命令全矩阵

- Windows 委托 WSL：[scripts/windows/build-via-wsl.ps1](../../scripts/windows/build-via-wsl.ps1)（在 WSL 中调用 `scripts/build.sh`）。
- Linux 单命令编全部平台：`./scripts/build.sh --test --target all`（CI [.github/workflows/release.yml](../../.github/workflows/release.yml) 使用此入口）。
- 开发期未提交工作区允许追加 `--allow-dirty` / `-AllowDirty`；正式发布必须先 `git commit`。

# Build Scripts

Three first-class build workflows (plus optional Windows → WSL delegation) share one unified manifest schema (`build/build-manifest.json`) and one unified Cargo cache per host:

| Workflow | Script | Default Target | Cache Directory |
| --- | --- | --- | --- |
| **Linux → Linux** | `scripts/linux/build.sh` | `linux-x64` (`musl` static if `musl-gcc` available, else `gnu`) | `${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target` |
| **Linux → Windows** | `scripts/windows/build-from-linux.sh` | `windows` (`win-x64` + `win-x86` via MinGW-w64) | `${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target` |
| **Windows → Windows** (native, no WSL) | `scripts/windows/build.ps1` | `host` (`auto`: `msvc` or `gnu`) | `${env:DROPBEAR_PLUS_BUILD_ROOT:-%LOCALAPPDATA%\dropbear-plus}\target` |
| **Unified Linux driver** (CI & `--target all`) | `scripts/build.sh` | `host` | `${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target` |
| Optional Windows → WSL cross-build | `scripts/windows/build-via-wsl.ps1` | `windows` | WSL unified cache |
| Legacy alias | `scripts/windows/build-cross.sh` | forwards to `build-from-linux.sh` | — |

See [docs/common/building.md](../docs/common/building.md) for prerequisites, `--check-env` / `-CheckEnv`, and `wsl-bridge` embedding flags.

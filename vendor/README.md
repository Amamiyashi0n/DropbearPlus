# Vendor Packages

Third-party and companion bundles are organized by target platform:

| Path | Platform | Status |
| --- | --- | --- |
| `windows/wsl-bridge/` | Windows only | Companion Rust binary cross-compiled by `scripts/build.sh` and embedded into Windows release executables via `build.rs`. |
| `windows/cua/` | Windows only | Historical Node/native reference bundle kept intact for parity audits; not embedded in release builds. |

Linux builds do not require or embed any package under `vendor/windows/`.

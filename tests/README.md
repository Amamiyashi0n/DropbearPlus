# Tests

Tests are grouped by platform scope:

| Path | Scope | Purpose |
| --- | --- | --- |
| `common/e2e_native.py` | Linux & Windows | Loopback SSH2, SFTP, SCP (`-z`), DBX1/2, `qjs`, MCP, `bg`, `sysinfo`, Windows-only CUA gating, and Linux `SCM_RIGHTS` zero-downtime hot-upgrade. |
| `common/e2e_cua_stdio.py` | Linux & Windows | Embedded `--cua-mcp` and `cua-mcp` shim JSON-RPC stdio contract (full sessions check on Windows, clean Windows-only error on Linux). |
| `windows/live/e2e_cua_rdp_live.js` | Windows only | Live isolated-session CUA + headless loopback RDP verification. |

## Quick Run

```bash
# Cross-platform loopback suites (requires Python 3 + paramiko)
python3 tests/common/e2e_native.py ./dist/dropbear-plus-linux-x64-*
python3 tests/common/e2e_cua_stdio.py ./dist/dropbear-plus-linux-x64-*
```

```powershell
# Windows loopback + optional isolated-session live CUA/RDP
python tests\common\e2e_native.py .\dist\dropbear-plus-windows-x64-*.exe
python tests\common\e2e_cua_stdio.py .\dist\dropbear-plus-windows-x64-*.exe
node tests\windows\live\e2e_cua_rdp_live.js --user <isolated_user>
```

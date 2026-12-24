"""Exercise embedded CUA REPL and its shim link over stdio without controlling the desktop.
Works on both Windows (full CUA sessions check) and Linux (REPL works; desktop actions cleanly report Windows-only)."""
import json
import os
import shutil
import tempfile
from pathlib import Path
import subprocess
import sys

IS_WINDOWS = os.name == "nt"


def exercise(executable, *flags):
    user = "__dbp_cua_stdio_fixture__"
    requests = []

    def request(method, **params):
        requests.append(dict(jsonrpc="2.0", id=len(requests) + 1, method=method, params=params))

    def tool(name, **args):
        request("tools/call", name=name, arguments=args)

    request("initialize", protocolVersion="2024-11-05", capabilities={},
            clientInfo={"name": "stdio-check", "version": "1"})
    request("tools/list")
    tool("js_add_node_module_dir", dir="fixtures")
    tool("js", code="let v = await Promise.resolve(41); nodeRepl.write(cua.target().user)")
    tool("js", code="v + 1")
    tool("js", code="await nodeRepl.emitImage(new Uint8Array([137,80,78,71,13,10,26,10]))")
    tool("js_reset")
    tool("js", code="typeof v")
    tool("js", code="while(true) {}", timeout_ms=100)
    tool("js", code="nodeRepl.write('恢复成功')")
    tool("turn_ended", session_id="stdio", turn_id="1")
    tool("turn_ended", session_id="stdio", turn_id="1")
    if IS_WINDOWS:
        tool("js", code=(
            'const {sky} = await import("@oai/sky"); '
            'const {cua: sdk} = await import("@oai/cua"); '
            'nodeRepl.write([sdk === cua, typeof sky.list_windows, '
            'Array.isArray(await cua.sessions({emit:false}))].join(","))'
        ))
    else:
        tool("js", code=(
            'const {sky} = await import("@oai/sky"); '
            'const {cua: sdk} = await import("@oai/cua"); '
            'nodeRepl.write([sdk === cua, typeof sky.list_windows].join(","))'
        ))
    request("ping")
    frames = [json.dumps(req).encode() + b"\n" for req in requests]
    frames.insert(1, b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
    run = subprocess.run([str(executable), *flags, "--user", user], input=b"".join(frames),
                         capture_output=True, timeout=20, check=True)
    messages = [json.loads(line) for line in run.stdout.splitlines()]
    assert [msg["id"] for msg in messages] == list(range(1, len(requests) + 1)), messages
    results = [msg["result"] for msg in messages]
    assert results[0]["serverInfo"]["name"] == "cua_repl"
    assert {t["name"] for t in results[1]["tools"]} == {
        "js", "js_add_node_module_dir", "js_reset", "turn_ended"
    }
    assert [r for r in results if r.get("isError")] == [results[8]], results
    assert user in results[3]["content"][0]["text"]
    assert results[4]["content"][0]["text"] == "42"
    assert any(b.get("mimeType") == "image/png" for b in results[5]["content"])
    assert "undefined" in results[7]["content"][0]["text"]
    assert "timed out" in results[8]["content"][0]["text"]
    assert "恢复成功" in results[9]["content"][0]["text"]
    expected_sdk = "true,function,true" if IS_WINDOWS else "true,function"
    assert results[-2]["content"][0]["text"] == expected_sdk
    assert results[-1] == {}
    print(f"{executable.name}: {len(messages)} replies verified, clean EOF")


def exercise_embedded(source):
    with tempfile.TemporaryDirectory(dir=source.parent) as tmp:
        exe = Path(tmp) / source.name
        shutil.copy2(source, exe)
        if not IS_WINDOWS:
            os.chmod(exe, 0o755)
        exercise(exe, "--cua-mcp")
        alias = Path(tmp) / ("cua-mcp.exe" if IS_WINDOWS else "cua-mcp")
        os.link(exe, alias)
        assert os.path.samefile(exe, alias)
        exercise(alias)
        response = subprocess.run(
            [str(alias), "--cua", "--json-stdin"], input=b'{"action":"sessions"}',
            capture_output=True, timeout=20,
        )
        if IS_WINDOWS:
            assert response.returncode == 0
            assert json.loads(response.stdout)["ok"]
        else:
            assert response.returncode != 0
            assert b"Windows" in response.stderr


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit("usage: python3 tests/common/e2e_cua_stdio.py BINARY [...]")
    for item in sys.argv[1:]:
        path = Path(item).resolve(strict=True)
        exercise_embedded(path)

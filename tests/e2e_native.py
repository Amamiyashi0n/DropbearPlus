"""Cross-platform (Windows & Linux) loopback E2E for the DropbearPlus Rust binary.
Requires Python 3 and paramiko."""

import base64
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time
from threading import Thread

import paramiko


IS_WINDOWS = os.name == "nt"
LOOPBACK = "127.0.0.1"
TIMEOUT = 15
PYTHON = sys.executable


def wait_until_listening(server, port, hostkey_path=None):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if server.poll() is not None:
            raise RuntimeError(f"foreground server exited with {server.returncode}")
        if hostkey_path is None or hostkey_path.is_file():
            try:
                with socket.create_connection((LOOPBACK, port), timeout=0.5) as probe_sock:
                    probe_sock.settimeout(0.5)
                    if probe_sock.recv(8).startswith(b"SSH-2.0-"):
                        return
            except OSError:
                pass
        time.sleep(0.05)
    raise TimeoutError(f"foreground server did not listen on {LOOPBACK}:{port}")


def connect(client, port, user, password, host_key):
    client.get_host_keys().add(f"[{LOOPBACK}]:{port}", host_key.get_name(), host_key)
    client.connect(
        LOOPBACK,
        port=port,
        username=user,
        password=password,
        look_for_keys=False,
        allow_agent=False,
        timeout=TIMEOUT,
        banner_timeout=TIMEOUT,
        auth_timeout=TIMEOUT,
    )


def ssh_call(client, *, command=None, subsystem=None, stdin=b""):
    with client.get_transport().open_session(timeout=TIMEOUT) as channel:
        channel.settimeout(TIMEOUT)
        if subsystem is None:
            channel.exec_command(command)
        else:
            channel.invoke_subsystem(subsystem)
        if stdin:
            channel.sendall(stdin)
        channel.shutdown_write()
        stdout = channel.makefile("rb").read()
        stderr = channel.makefile_stderr("rb").read()
        return channel.recv_exit_status(), stdout, stderr


def ssh_ok(client, **kwargs):
    status, stdout, stderr = ssh_call(client, **kwargs)
    assert (status, stderr) == (0, b""), (status, stdout, stderr)
    return stdout


def check_remote_index(ssh, exe):
    raw = ssh_ok(ssh, command="__dropbear_plus_index__")
    # Legacy alias must match byte-for-byte.
    assert ssh_ok(ssh, command="__dropbear_win_index__") == raw
    manifest = json.loads(ssh_ok(ssh, command="__dropbear_plus_manifest__"))
    assert hashlib.sha256(raw).hexdigest() == manifest["index_sha256"]
    assert raw == subprocess.check_output([exe, "--dropbear-plus-index"], timeout=TIMEOUT)
    topics = json.loads(raw)["topics"]
    documents = {"dropbear://index": raw}
    for topic in topics:
        body = ssh_ok(ssh, command="__dropbear_plus_skill__ " + topic["id"])
        assert len(body) == topic["bytes"]
        assert hashlib.sha256(body).hexdigest() == topic["sha256"]
        documents[topic["uri"]] = body
    assert ssh_ok(ssh, command="__dropbear_plus_skill__") == documents["dropbear://skill"]
    assert ssh_call(ssh, command="__dropbear_plus_skill__ ../host")[0] != 0
    descriptor = json.loads(ssh_ok(ssh, command="__dropbear_plus_mcp__"))
    for endpoint, key in [("ssh_stdio_command", "resources"), ("cua_ssh_stdio_command", "cua_repl_resources")]:
        calls = [("initialize", {}), ("resources/list", {})]
        calls.extend(("resources/read", {"uri": uri}) for uri in documents)
        if key == "resources":
            calls.extend(tool_call("dropbear_skill", target=t) for t in ("index", "cua"))
        wire = b"".join(
            json.dumps({"jsonrpc": "2.0", "id": i, "method": name, "params": params}).encode() + b"\n"
            for i, (name, params) in enumerate(calls, 1)
        )
        output = ssh_ok(ssh, command=descriptor[endpoint], stdin=wire)
        results = [json.loads(line)["result"] for line in output.splitlines()]
        assert len(results) == len(calls)
        assert "resources" in results[0]["capabilities"]
        assert [r["uri"] for r in results[1]["resources"]] == descriptor[key]
        for uri, result in zip(documents, results[2:]):
            item = result["contents"][0]
            assert item["uri"] == uri and item["text"].encode() == documents[uri]
        if key == "resources":
            assert tool_text(results[-2]).encode() == raw
            assert tool_text(results[-1]).encode() == documents["dropbear://skill/cua"]


def check_ssh(client, version, port):
    assert client.get_transport().remote_version == f"SSH-2.0-{version}"
    probe = json.loads(ssh_ok(client, command="__dropbear_plus_probe__"))
    assert probe["agent_discovery"]["server_version"] == version
    assert probe["default_port"] == port
    if IS_WINDOWS:
        assert probe["os"] == "windows"
        assert probe["cua"] is True
        assert probe["default_token_policy"] == "match-ssh-user"
    else:
        assert probe["os"] == "linux"
        assert probe["posix_shell"] is True
        assert probe["cua"] is False
        assert probe["service_manager"] == "systemd"
    assert ssh_ok(client, command="--system echo native-ssh").strip() == b"native-ssh"


def check_token_policy(client):
    status, stdout, stderr = ssh_call(client, command="echo policy-bypass")
    assert status != 0 and stdout == b"", (status, stdout, stderr)
    assert b"match-ssh-user" in stderr and b"--system" in stderr, stderr
    assert ssh_ok(client, command="--system echo policy-bypass").strip() == b"policy-bypass"


def check_qjs(client, work, binary):
    exe = json.dumps(PYTHON)
    code = """
const exe = %s;
fs.writeFile("state.txt", "old");
fs.writeAtomic("state.txt", "native 雪");
const child = proc.exec(exe, [
  "-c", "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read()[::-1])"
], {cwd: env.cwd(), stdin: new Uint8Array([0, 33, 255]), stdoutPath: "child.bin"});
print(JSON.stringify({state: fs.readFile("state.txt"), status: child.exitCode,
                      child: Array.from(child.stdoutBytes),
                      written: Array.from(fs.readBytes("child.bin"))}));
""" % exe
    cmd = f"cd -- '{work}' && --system qjs -"
    data = json.loads(ssh_ok(client, command=cmd, stdin=code.encode("utf-8")))
    assert data == {
        "state": "native 雪",
        "status": 0,
        "child": [255, 33, 0],
        "written": [255, 33, 0],
    }, data
    assert (work / "state.txt").read_text(encoding="utf-8") == "native 雪"
    assert (work / "child.bin").read_bytes() == b"\xff!\0"

    bad = f'proc.exec({exe}, ["-c", "print(42)"], {{stdoutPath: "missing/child.bin"}});'
    status, stdout, stderr = ssh_call(client, command=cmd, stdin=bad.encode("utf-8"))
    assert status != 0 and stdout == b"" and b"stdoutPath" in stderr, (status, stdout, stderr)
    assert not (work / "missing").exists()

    lib = work / "qjslib"
    lib.mkdir()
    (lib / "value.json").write_text('{"value":42}', encoding="utf-8")
    (lib / "nested.cjs").write_text('module.exports = require("./value.json").value;', encoding="utf-8")
    (lib / "include.js").write_text('globalThis.fromInclude = require("./nested");', encoding="utf-8")
    (lib / "late.mjs").write_text('export const marker = "dynamic";', encoding="utf-8")
    expected_plat = "win32" if IS_WINDOWS else "linux"
    (lib / "entry.mjs").write_text(f"""
import path, {{join, win32}} from 'node:path';
import {{sprintf, open}} from 'qjs:std';
import os, {{sleepAsync}} from 'qjs:os';
import {{write, read}} from 'qjs:bjson';
import {{sha256}} from 'node:crypto';
const check = (v, label) => {{ if (!v) throw Error(label); }};
check(path === require('path') && join('a','..','b') === 'b', 'native path identity');
check(win32.relative('C:\\\\A', 'c:/a/b') === 'b', 'win32 relative');
check(fromInclude === 42 && sprintf('%04d', 12) === '0012', 'include and CJS');
check(__filename.endsWith('entry.mjs') && __dirname.endsWith('qjslib'), 'entry filename');
check(typeof std === 'object' && os.platform === '{expected_plat}', '--std platform');
check(import.meta.url.endsWith('/qjslib/entry.mjs'), 'module URL');
const pipe = std.popen('echo m4-pipe', 'r');
check(pipe.getline() === 'm4-pipe' && pipe.close() === 0, 'stdio process pipe');
check(os.getcwd()[1] === 0 && os.stat('qjslib/entry.mjs')[0].is_file, 'os result convention');
proc.kill(proc.pid, 0);
const stream = open('stream.bin', 'w+');
stream.puts('line 1\\n雪\\n');
stream.seek(0);
check(stream.getline() === 'line 1' && stream.readAsString() === '雪\\n', 'std stream');
stream.close();
check(read(write({{ok:true}})).ok, 'bjson');
const fd = fs.open('stream.bin', 'w+');
check(fs.write(fd, new Uint8Array([0, 10, 255, 33]), 1, 2) === 2, 'fd write');
fs.seek(fd, 0);
const buf = new Uint8Array(4);
check(fs.read(fd, buf.subarray(1, 4), 0, 2) === 2 && String(buf) === '0,10,255,0', 'fd positional view');
check(fs.fstat(fd).size === 2, 'fd metadata');
fs.fsync(fd);
fs.close(fd);
env.set('Dropbear_M4', 'yes');
const getEnv = 'import os; print(os.getenv("Dropbear_M4", "unset"))';
check(proc.exec(ARGS[0], ['-c', getEnv]).stdout.trim() === 'yes', 'child env set');
env.unset('Dropbear_M4');
check(proc.exec(ARGS[0], ['-c', getEnv]).stdout.trim() === 'unset', 'child env unset');
env.chdir('qjslib');
check(require('./value.json').value === 42 && fs.readJson('value.json').value === 42, 'relative file/cwd');
check(typeof fs.lstat('value.json').mtimeMs === 'number', 'mtime');
check(fs.glob('*.json').includes('value.json'), 'glob');
const {{marker}} = await import('./late');
await sleepAsync(2);
check(marker === 'dynamic' && sha256('abc').startsWith('ba7816bf'), 'dynamic import and sha256');
check(crypto.randomUUID().match(/^[\\da-f-]{{36}}$/), 'uuid');
check(hash.hmacSha256('key','abc') === '9c196e32dc0175f86f4b1cb89289d6619de6bee699e4c378e68309ed97a1a6ab', 'hmac');
const a = new Uint8Array(4);
const enc = new TextEncoder().encodeInto('雪a', a);
check(enc.read === 2 && enc.written === 4 && new TextDecoder().decode(a) === '雪a', 'utf8');
const url = new URL('/payload?q=a+b', ARGS[1]);
check(url.searchParams.get('q') === 'a b', 'query decoding');
url.searchParams.set('n', '雪');
const response = await fetch(url);
check(response.ok && response.url === url.href && response.statusText === 'M4 loopback', 'fetch metadata');
check(response.headers.get('X-M4') === 'native' && (await response.json()).value === 42, 'fetch body');
let n = 0;
const id = setInterval(() => {{
  if (++n === 2) {{ clearInterval(id); print('m4-native-ok'); }}
}}, 2);
""", encoding="utf-8")

    class LoopbackHttp(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            payload = b'{"value":42}'
            self.send_response(200, "M4 loopback")
            self.send_header("X-M4", "native")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with ThreadingHTTPServer((LOOPBACK, 0), LoopbackHttp) as http:
        listener = Thread(target=http.serve_forever, daemon=True)
        listener.start()
        try:
            url = f"http://{LOOPBACK}:{http.server_port}"
            opts = ["--std", "--memory-limit", "256M", "--stack-size", "4M", "-I", "qjslib/include.js"]
            ran = subprocess.run(
                [binary, "--qjs", *opts, "qjslib/entry.mjs", PYTHON, url],
                cwd=work, check=False, capture_output=True, timeout=TIMEOUT,
            )
            assert (ran.returncode, ran.stdout.strip(), ran.stderr) == (0, b"m4-native-ok", b""), ran

            line_repl = subprocess.run(
                [binary, "--qjs", "-i", "-e", "globalThis.count = 40"],
                input=b"count + 2\n", cwd=work, capture_output=True, timeout=TIMEOUT,
            )
            assert (line_repl.returncode, line_repl.stdout.strip(), line_repl.stderr) == (0, b"42", b""), line_repl
            (lib / "mode.mjs").write_text("print(this === globalThis ? 'classic' : 'module');", encoding="utf-8")
            forced = subprocess.check_output(
                [binary, "--qjs", "--script", "qjslib/mode.mjs"], cwd=work, timeout=TIMEOUT
            )
            assert forced.strip() == b"classic", forced

            header = {
                "file": "qjslib/entry.mjs", "cwd": str(work), "args": [PYTHON, url],
                "std": True, "module": True, "include": ["qjslib/include.js"],
                "memory-limit": "256M", "stack-size": 4194304,
            }
            framed = b"QJS1\n" + json.dumps(header).encode() + b"\n"
            assert ssh_ok(client, subsystem="dropbear-qjs-v1", stdin=framed).strip() == b"m4-native-ok"
        finally:
            http.shutdown()
            listener.join()

    assert ssh_ok(client, command=f"cd -- '{work}' && --system qjs -m -").strip() == b""
    assert ssh_ok(
        client,
        command=f"cd -- '{work}' && --system qjs -m -",
        stdin=b"import {sleepAsync} from 'qjs:os';\nawait sleepAsync(2);\nprint('m4-ssh-module');\n",
    ).strip() == b"m4-ssh-module"


def check_cd_redirections(client, work):
    out = ssh_ok(client, command=f"cd -- '{work}' && --system qjs -p 'env.cwd()'")
    assert Path(out.decode().strip()).samefile(work), out
    sessions = ssh_ok(client, command=f"cd -- '{work}' && runas-user --list 2>&1")
    assert isinstance(json.loads(sessions), list)
    null_sink = "nul" if IS_WINDOWS else "/dev/null"
    assert ssh_ok(client, command=f"uname >{null_sink}") == b""

    bad = "runas-user --e2e-unknown"
    status, stdout, stderr = ssh_call(client, command=bad)
    assert status != 0 and not stdout and b"--e2e-unknown" in stderr
    assert ssh_call(client, command=f"{bad} >{null_sink} 2>&1") == (status, b"", b"")
    assert ssh_call(client, command=f"{bad} 2>&1 >{null_sink}") == (status, stderr, b"")


def check_sftp(client, work):
    remote = (work / "sftp 雪.bin").as_posix()
    blob = b"\0native\xff\r\n"
    with client.open_sftp() as sftp:
        with sftp.open(remote, "wb") as handle:
            handle.write(blob)
        st = sftp.stat(remote)
        assert st.st_size == len(blob)
        with sftp.open(remote, "rb") as handle:
            assert handle.read() == blob
        assert Path(remote).read_bytes() == blob
        sftp.remove(remote)
        assert not Path(remote).exists()


def check_dbx(client, work, protocol):
    def count(value):
        return struct.pack(">I", value)

    def field(value):
        data = value.encode("utf-8")
        if protocol == 2:
            data = base64.b64encode(data)
        return count(len(data)) + data

    js_arg = 'exact "quotes" 雪 & spaces'
    opaque = b"\x00\xff\r\nDBX"
    child = (
        "import json, os, sys; "
        "print(json.dumps([os.getcwd(), sys.argv[1:], os.environ['DBX_E2E'], "
        "sys.stdin.buffer.read().hex()])); sys.stderr.write('child-stderr'); sys.exit(7)"
    )
    argv = ["-c", child, js_arg, ""]
    request = (
        f"DBX{protocol}".encode("ascii") + field(PYTHON) + field(str(work))
        + count(1) + field("DBX_E2E") + field("环境")
        + count(len(argv)) + b"".join(map(field, argv)) + opaque
    )
    status, stdout, stderr = ssh_call(client, subsystem="dropbear-exec-v1", stdin=request)
    assert (status, stderr) == (7, b"child-stderr"), (status, stdout, stderr)
    cwd, args, env, data = json.loads(stdout)
    assert Path(cwd).samefile(work) and args == [js_arg, ""]
    assert (env, data) == ("环境", opaque.hex()), (env, data)


def rpc_batch(exe, flag, version, calls):
    initialize = {
        "protocolVersion": "2024-11-05", "capabilities": {},
        "clientInfo": {"name": "native-e2e", "version": "1"},
    }
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": initialize},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
    ]
    requests += [
        {"jsonrpc": "2.0", "id": i, "method": method, "params": params}
        for i, (method, params) in enumerate(calls, 2)
    ]
    wire = "".join(json.dumps(msg) + "\n" for msg in requests).encode("utf-8")
    run = subprocess.run([exe, flag], input=wire, capture_output=True, timeout=TIMEOUT)
    assert run.returncode == 0 and not run.stderr, (run.returncode, run.stderr)
    replies = [json.loads(line) for line in run.stdout.splitlines()]
    assert [reply["id"] for reply in replies] == list(range(1, len(calls) + 2)), replies
    assert all(reply["jsonrpc"] == "2.0" and "result" in reply for reply in replies), replies
    first, *results = [reply["result"] for reply in replies]
    name = "cua_repl" if flag == "--cua-mcp" else "dropbear-plus"
    assert first["serverInfo"] == {"name": name, "version": version}
    assert first["protocolVersion"] == "2024-11-05" and "tools" in first["capabilities"]
    return results


def tool_call(name, **arguments):
    return "tools/call", {"name": name, "arguments": arguments}


def tool_text(result):
    assert not result.get("isError"), result
    return "\n".join(item["text"] for item in result["content"] if item["type"] == "text")


def check_mcp(exe, version, work):
    (work / "mcp-preload.js").write_text('globalThis.mcpLabel = env.get("DBP_MCP_M5");', encoding="utf-8")
    (work / "mcp-next.js").write_text('globalThis.mcpLabel += "-include";', encoding="utf-8")
    tools, manifest, evaluation, module, failure, exec_res = rpc_batch(exe, "--mcp", version, [
        ("tools/list", {}),
        ("resources/read", {"uri": "dropbear://manifest"}),
        tool_call("dropbear_qjs", expr="6 * 7"),
        tool_call(
            "dropbear_qjs",
            module=True, std=True, cwd=str(work),
            include=["mcp-preload.js", "mcp-next.js"],
            env={"DBP_MCP_M5": "native-mcp"}, memory_limit="64M", stack_size=2097152,
            code=(
                "import {sprintf} from 'qjs:std'; "
                "await new Promise(resolve => setTimeout(resolve, 1)); "
                "print(sprintf('%s:%d:%s', mcpLabel, 6 * 7, typeof os));"
            ),
        ),
        tool_call("dropbear_qjs"),
        tool_call("dropbear_exec", command="echo mcp-exec-ok"),
    ])
    assert {"dropbear_qjs", "dropbear_copyparty", "dropbear_exec", "dropbear_cua"} <= {
        tool["name"] for tool in tools["tools"]
    }
    assert json.loads(manifest["contents"][0]["text"])["storage"] == "in-binary"
    value = json.loads(tool_text(evaluation))
    assert value["exit_code"] == 0 and value["stdout"].strip() == "42" and not value["stderr"]
    value = json.loads(tool_text(module))
    assert value["exit_code"] == 0 and value["stdout"].strip() == "native-mcp-include:42:object"
    assert failure["isError"] is True
    ex_val = json.loads(tool_text(exec_res))
    assert ex_val["exit_code"] == 0 and ex_val["stdout"].strip() == "mcp-exec-ok"


def check_linux_specific(ssh, exe, work, data, username, password, host_key):
    # 1. Real Linux sysinfo / meminfo / diskinfo / toolsinfo
    sys_out = ssh_ok(ssh, command="sysinfo").decode("utf-8")
    assert "Linux " in sys_out and "TotalMemoryMB:" in sys_out and "TotalGB:" in sys_out, sys_out
    tools_out = json.loads(ssh_ok(ssh, command="toolsinfo").decode("utf-8"))
    assert "sh" in tools_out, tools_out

    # 2. Detached bg process surviving command completion
    bg_log = work / "bg_e2e.log"
    bg_res = json.loads(ssh_ok(ssh, command=f"bg --log '{bg_log}' \"echo bg_e2e_marker\"").decode("utf-8"))
    assert bg_res["detached"] is True and bg_res["pid"] > 0, bg_res
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline and not (bg_log.is_file() and "bg_e2e_marker" in bg_log.read_text()):
        time.sleep(0.05)
    assert "bg_e2e_marker" in bg_log.read_text(), "detached bg did not write log"

    # 3. CUA / RDP / screenshot cleanly report Windows-only on Linux
    for cmd in ("cua windows", "rdp status", "screenshot"):
        st, _, err = ssh_call(ssh, command=cmd)
        assert st != 0 and b"Windows" in err, (cmd, st, err)

    # 4. Linux zero-downtime hot-upgrade (Supervisor + SCM_RIGHTS Worker + --hot-status + --hot-reload + --hot-upgrade)
    with socket.socket() as sock:
        sock.bind((LOOPBACK, 0))
        sup_port = sock.getsockname()[1]
    svc_name = f"e2e-sup-{secrets.token_hex(4)}"
    run_dir = work / "sup_run"
    run_dir.mkdir(exist_ok=True)
    sup_env = {**os.environ, "DROPBEAR_PLUS_RUNTIME_DIR": str(run_dir)}
    sup = subprocess.Popen(
        [str(exe), "--supervisor", "--service-name", svc_name, "-b", LOOPBACK, "-p", str(sup_port), "--data-dir", str(data)],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=sup_env,
    )
    try:
        wait_until_listening(sup, sup_port)
        st1 = json.loads(subprocess.check_output(
            [str(exe), "--hot-status", "--service-name", svc_name], env=sup_env, timeout=TIMEOUT
        ))
        assert st1["ok"] is True and st1["platform"] == "linux"
        gen1 = st1["active_worker"]["generation"]
        pid1 = st1["active_worker"]["pid"]

        # Open a live SSH session on generation 1 and keep it open across hot-reload!
        with paramiko.SSHClient() as live_ssh:
            connect(live_ssh, sup_port, username, password, host_key)
            assert ssh_ok(live_ssh, command="echo before-reload").strip() == b"before-reload"

            reloaded = json.loads(subprocess.check_output(
                [str(exe), "--hot-reload", "--service-name", svc_name], env=sup_env, timeout=TIMEOUT
            ))
            assert reloaded["ok"] is True and reloaded["reloaded"] is True
            gen2 = reloaded["active_worker"]["generation"]
            assert gen2 > gen1 and reloaded["active_worker"]["pid"] != pid1

            # Existing session on gen1 STILL works uninterrupted!
            assert ssh_ok(live_ssh, command="echo still-alive-on-gen1").strip() == b"still-alive-on-gen1"

            # New connection routes cleanly to gen2!
            with paramiko.SSHClient() as new_ssh:
                connect(new_ssh, sup_port, username, password, host_key)
                assert ssh_ok(new_ssh, command="echo served-by-gen2").strip() == b"served-by-gen2"

        # Hot-upgrade using a copied binary file
        copy_bin = work / "dropbear-plus-v2"
        shutil.copy2(exe, copy_bin)
        upgraded = json.loads(subprocess.check_output(
            [str(exe), "--hot-upgrade", str(copy_bin), "--no-sync-installed", "--service-name", svc_name],
            env=sup_env, timeout=TIMEOUT,
        ))
        assert upgraded["ok"] is True and upgraded["upgraded"] is True
        assert upgraded["active_worker"]["generation"] > gen2
    finally:
        sup.terminate()
        sup.wait(timeout=TIMEOUT)


def check_cua_mcp(exe, version):
    sdk_code = (
        'const { sky } = await import("@oai/sky"); '
        'const { cua: cuaMod } = await import("@oai/cua"); '
        'cua.setTarget("e2e_user"); const t1 = cua.target(); '
        'sky.set_target(7); const t2 = sky.get_target(); '
        'cua.setTarget(null); const t3 = cua.target(); '
        'const h = await cua.help({ emit: false }); '
        'console.log(JSON.stringify({ '
        '  sameRef: cua === cuaMod, t1, t2, t3, hasRef: h.includes("Quick Reference") '
        '}));'
    )
    tools, turn1, value, sdk_res, reset, ended = rpc_batch(exe, "--cua-mcp", version, [
        ("tools/list", {}),
        tool_call("js", code="let value = 6;"),
        tool_call("js", code='nodeRepl.write("e2e-cua:" + (value * 7));'),
        tool_call("js", code=sdk_code),
        tool_call("js_reset"),
        tool_call("turn_ended"),
    ])
    assert {t["name"] for t in tools["tools"]} == {
        "js", "js_reset", "js_add_node_module_dir", "turn_ended",
    }
    assert tool_text(turn1).strip() in ("", "6", "undefined") and "Quick Reference" not in tool_text(turn1)
    assert "e2e-cua:42" in tool_text(value).splitlines()
    parsed = json.loads(tool_text(sdk_res).strip())
    assert parsed["sameRef"] is True and parsed["hasRef"] is True
    assert parsed["t1"] == {"sessionId": None, "user": "e2e_user"}
    assert parsed["t2"] == {"sessionId": 7, "user": None}
    assert parsed["t3"] == {"sessionId": None, "user": None}
    assert not ended.get("isError")


def check_windows_specific(ssh, exe, version, root):
    probe = json.loads(subprocess.check_output([exe, "--dropbear-plus-probe"], timeout=TIMEOUT))
    assert probe["agent_discovery"]["server_version"] == version
    assert probe["rdp_bootstrap"] is True and isinstance(probe["rdp_autologon_configured"], bool)
    assert "rdp.cmd" in probe["cli_shims"] and "cua.cmd" in probe["cli_shims"]

    vault_dir = root / "rdp_vault_e2e"
    vault_env = {**os.environ, "DROPBEAR_RDP_STATE_DIR": str(vault_dir)}
    secret = "DpapiSecret!" + secrets.token_hex(8)
    saved = subprocess.run(
        [exe, "--rdp", "save-profile", "--user", r"WIN10\e2e_bot", "--size", "1440x900", "--password-stdin"],
        input=(secret + "\n").encode("utf-8"),
        env=vault_env, check=True, capture_output=True, timeout=TIMEOUT,
    )
    saved_json = json.loads(saved.stdout.decode("utf-8"))
    assert saved_json["ok"] is True and saved_json["saved_profile"]["configured"] is True
    blob = (vault_dir / "profile.dpapi").read_bytes()
    assert len(blob) > 64 and secret.encode("utf-8") not in blob
    cleared = json.loads(subprocess.check_output([exe, "--rdp", "clear-profile"], env=vault_env, timeout=TIMEOUT))
    assert cleared["ok"] is True and cleared.get("cleared") is True


def main(artifact):
    with tempfile.TemporaryDirectory(prefix="dropbear-plus-e2e-") as directory:
        root = Path(directory)
        bin_name = "dropbear-plus-windows-x64.exe" if IS_WINDOWS else "dropbear-plus"
        exe = shutil.copyfile(artifact.resolve(strict=True), root / bin_name)
        if not IS_WINDOWS:
            os.chmod(exe, 0o755)
        data, work = root / "data", root / "space 雪"
        work.mkdir()

        manifest = json.loads(subprocess.check_output([exe, "--dropbear-plus-manifest"], timeout=TIMEOUT))
        version = manifest["server_version"]
        assert version.startswith("DropbearPlus-"), version
        assert subprocess.check_output([exe, "--version"], timeout=TIMEOUT).decode().strip() == version

        username = "dbp_e2e_" + secrets.token_hex(6)
        password = secrets.token_urlsafe(18)
        subprocess.run(
            [exe, "--data-dir", data, "--set-account", username, password],
            check=True, capture_output=True, timeout=TIMEOUT,
        )
        assert (data / "account.conf").is_file()
        if not IS_WINDOWS:
            mode = stat.S_IMODE((data / "account.conf").stat().st_mode)
            assert mode == 0o600, f"expected 0600 on account.conf, got {oct(mode)}"

        with socket.socket() as reservation:
            reservation.bind((LOOPBACK, 0))
            port = reservation.getsockname()[1]
        assert port != 22
        print(f"Testing DropbearPlus ({'Windows' if IS_WINDOWS else 'Linux'}) at {LOOPBACK}:{port}", flush=True)

        srv_args = [str(exe), "--data-dir", str(data), "-b", LOOPBACK, "-p", str(port)]
        srv_env = dict(os.environ)
        if IS_WINDOWS:
            srv_args += ["--default-user-session", "match-ssh-user"]
            srv_env["DROPBEAR_PLUS_SHELL"] = "cmd"
            srv_env["DROPBEAR_RDP_STATE_DIR"] = str(root / "rdp_state")
        else:
            srv_env["DROPBEAR_PLUS_SHELL"] = "bash"

        popen_kwargs = dict(cwd=root, stdin=subprocess.DEVNULL, env=srv_env)
        if IS_WINDOWS:
            popen_kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW

        with (root / "server.log").open("w+b") as log:
            server = subprocess.Popen(srv_args, stdout=log, stderr=log, **popen_kwargs)
            try:
                wait_until_listening(server, port, data / "hostkey_ed25519_openssh")
                key = paramiko.Ed25519Key.from_private_key_file(str(data / "hostkey_ed25519_openssh"))
                with paramiko.SSHClient() as rejected:
                    try:
                        connect(rejected, port, username, secrets.token_urlsafe(18), key)
                    except paramiko.AuthenticationException:
                        pass
                    else:
                        raise AssertionError("server accepted an incorrect password")
                with paramiko.SSHClient() as ssh:
                    connect(ssh, port, username, password, key)
                    checks = [
                        ("SSH and MCP remote topic index", lambda: check_remote_index(ssh, exe)),
                        ("SSH2 authentication and probe", lambda: check_ssh(ssh, version, port)),
                        ("qjs CLI, SSH exec and QJS1 runtime contracts", lambda: check_qjs(ssh, work, exe)),
                        ("Leading cd and ordered redirects", lambda: check_cd_redirections(ssh, work)),
                        ("SFTP v3 read/write", lambda: check_sftp(ssh, work)),
                        ("DBX1 subsystem", lambda: check_dbx(ssh, work, 1)),
                        ("DBX2 subsystem", lambda: check_dbx(ssh, work, 2)),
                        ("Native --mcp stdio", lambda: check_mcp(exe, version, work)),
                        ("Native --cua-mcp JS REPL contracts (no GUI)", lambda: check_cua_mcp(exe, version)),
                    ]
                    if IS_WINDOWS:
                        checks.append(("Windows token policy and --system", lambda: check_token_policy(ssh)))
                        checks.append(("Windows RDP/DPAPI sandboxed vault", lambda: check_windows_specific(ssh, exe, version, root)))
                    else:
                        checks.append(("Linux sysinfo, bg detach, Windows-only CUA gate, and SCM_RIGHTS zero-downtime hot-upgrade",
                                       lambda: check_linux_specific(ssh, exe, work, data, username, password, key)))
                    for name, check in checks:
                        print(f"  {name}: ", end="", flush=True)
                        check()
                        print("PASS", flush=True)
            except Exception:
                log.seek(0)
                print("\nServer log:\n" + log.read().decode("utf-8", "replace"), file=sys.stderr)
                raise
            finally:
                if server.poll() is None:
                    server.terminate()
                server.wait(timeout=TIMEOUT)
    print(f"All {len(checks)} native E2E checks passed; temporary server stopped.")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(f"Usage: {sys.argv[0]} PATH_TO_DROPBEAR_PLUS_BINARY")
    main(Path(sys.argv[1]))

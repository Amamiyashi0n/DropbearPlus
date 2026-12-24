use crate::{agent, platform::sysinfo, qjs, win_runas};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};

const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    Newline,
    ContentLength,
}

fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<(String, Framing)>> {
    let mut first_line = String::new();
    loop {
        first_line.clear();
        let n = reader.read_line(&mut first_line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = first_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            let content_len: usize = trimmed["content-length:".len()..]
                .trim()
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length"))?;
            loop {
                let mut hdr = String::new();
                let hn = reader.read_line(&mut hdr)?;
                if hn == 0 {
                    return Ok(None);
                }
                if hdr.trim().is_empty() {
                    break;
                }
            }
            if content_len > 16 * 1024 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "MCP message exceeds 16 MiB",
                ));
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body)?;
            let text = String::from_utf8(body)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"))?;
            return Ok(Some((text, Framing::ContentLength)));
        }
        return Ok(Some((trimmed.to_string(), Framing::Newline)));
    }
}

fn write_message<W: Write>(writer: &mut W, payload: &Value, framing: Framing) -> io::Result<()> {
    let body = payload.to_string();
    match framing {
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
        }
        Framing::Newline => {
            writeln!(writer, "{}", body)?;
        }
    }
    writer.flush()
}

fn ok_rpc(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn err_rpc(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

fn tool_text(text: String, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

fn format_screenshot_mcp_result(
    json_out: String,
    emit_image_block: bool,
    keep_raw_b64_in_text: bool,
) -> Value {
    if !emit_image_block {
        return tool_text(json_out, false);
    }
    let mut meta = match serde_json::from_str::<serde_json::Map<String, Value>>(&json_out) {
        Ok(meta) => meta,
        Err(e) => return tool_text(format!("invalid screenshot metadata: {}", e), true),
    };
    let (Some(b64), Some(mime)) = (
        meta.get("base64").and_then(Value::as_str).map(str::to_owned),
        meta.get("mime_type").and_then(Value::as_str).map(str::to_owned),
    ) else {
        return tool_text("screenshot did not return the requested image".to_string(), true);
    };
    if !keep_raw_b64_in_text {
        for key in ["base64", "base64_png", "base64_jpeg"] {
            meta.remove(key);
        }
    }
    json!({
        "content": [
            { "type": "text", "text": Value::Object(meta).to_string() },
            { "type": "image", "data": b64, "mimeType": mime }
        ],
        "isError": false,
    })
}

fn repl_outcome_to_mcp(outcome: qjs::CuaReplOutcome) -> Value {
    let items: Vec<Value> = outcome
        .content
        .into_iter()
        .map(|blk| match blk {
            qjs::ReplContentBlock::Text(t) => json!({ "type": "text", "text": t }),
            qjs::ReplContentBlock::Image { data_b64, mime_type } => json!({
                "type": "image",
                "data": data_b64,
                "mimeType": mime_type,
            }),
        })
        .collect();
    json!({
        "content": items,
        "isError": false,
    })
}

fn dropbear_cua_tool_schema() -> Value {
    json!({
            "name": "dropbear_cua",
            "description": "[Windows-only] Native Rust cross-session Windows desktop & CDP automation (CUA): sessions, state, apps, windows, focus, maximize, minimize, restore, close, ax, ax-shot, screenshot, move, click, drag, scroll, paste, clipboard, type, key, set-value, select-text, secondary, launch, browsers, tabs, new-tab, turn-ended. Auto-bootstraps via DPAPI RDP profile when zero interactive sessions exist.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["sessions", "state", "apps", "windows", "focus", "maximize", "minimize", "restore", "close", "ax", "ax-shot", "screenshot", "move", "click", "drag", "scroll", "paste", "clipboard", "type", "key", "set-value", "select-text", "secondary", "launch", "browsers", "tabs", "new-tab", "turn-ended"] },
                    "session_id": { "type": "integer" },
                    "user": { "type": "string" },
                    "hwnd": { "type": "integer" },
                    "title": { "type": "string" },
                    "element_index": { "type": "integer" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "from": { "description": "x,y or [x,y]", "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2 }] },
                    "to": { "description": "x,y or [x,y]", "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2 }] },
                    "steps": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"] },
                    "count": { "type": "integer" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "integer" },
                    "pixels": { "type": "integer" },
                    "duration_ms": { "type": "integer" },
                    "screenshot_id": { "type": "string" },
                    "text": { "type": "string" },
                    "value": { "type": "string" },
                    "prefix": { "type": "string" },
                    "suffix": { "type": "string" },
                    "selection_type": { "type": "string", "enum": ["text", "cursor_before", "cursor_after"] },
                    "secondary_action": { "type": "string" },
                    "get": { "type": "boolean" },
                    "keys": { "type": "string" },
                    "app": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "browser": { "type": "string" },
                    "browser_id": { "type": "string" },
                    "url": { "type": "string" },
                    "out": { "type": "string" },
                    "max_width": { "type": "integer" },
                    "format": { "type": "string", "enum": ["png", "jpeg", "text", "md", "html"] },
                    "quality": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "include_overlay": { "type": "boolean" },
                    "base64": { "type": "boolean" }
                },
                "required": ["action"],
                "additionalProperties": false
            }
        })
}

fn dropbear_copyparty_tool_schema() -> Value {
    json!({
        "name": "dropbear_copyparty",
        "description": "[RECOMMENDED FILE TRANSFER] Manage the embedded Rust copyparty HTTP/1.1 + WebDAV + up2k resumable/deduplicated upload + streaming zip/tar + share-link server with built-in copyparty web UI. Actions: start (in-process by default, or detached=true to outlive MCP session), status, stop, scan, list_shares, create_share, delete_share, search, recent_uploads. Prefer copyparty over SCP/SFTP for file transfers, web browsing, resumable uploads, directory zips, and WebDAV mounts; fall back to scp -z / sftp only when no HTTP port is desired.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["start", "status", "stop", "scan", "list_shares", "create_share", "delete_share", "search", "recent_uploads"],
                    "default": "status"
                },
                "bind": { "type": "string", "default": "127.0.0.1", "description": "Listen address for start (default 127.0.0.1; pass 0.0.0.0 for LAN)." },
                "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 3923, "description": "Listen port for start (0 selects an ephemeral port)." },
                "dir": { "type": "string", "description": "Convenience directory mounted at '/' when 'volumes' is omitted." },
                "volumes": { "type": "array", "items": { "type": "string" }, "description": "copyparty -v specs (e.g. ['C:\\\\Share::r,admin:rwmda.'])." },
                "accounts": { "type": "array", "items": { "type": "string" }, "description": "copyparty -a specs (['user:pass'] or ['user:pbkdf2-sha256$...'])." },
                "reuse_dropbear_account": { "type": "boolean", "default": false, "description": "Trust DropbearPlus account.conf as admin user." },
                "dropbear_data_dir": { "type": "string" },
                "data_dir": { "type": "string", "description": "State directory for index.json, shares.json, and salt.txt." },
                "config": { "type": "string", "description": "Path to copyparty-style INI config (-c)." },
                "anon_perms": { "type": "string", "description": "Default anonymous perms when -v omits perms (default: r)." },
                "enable_dav": { "type": "boolean", "default": true },
                "dav_inf": { "type": "boolean", "default": false },
                "enable_zip": { "type": "boolean", "default": true },
                "enable_tarcmp": { "type": "boolean", "default": true },
                "enable_del": { "type": "boolean", "default": true },
                "enable_mv": { "type": "boolean", "default": true },
                "enable_cp": { "type": "boolean", "default": true },
                "enable_index": { "type": "boolean", "default": true },
                "enable_dedup": { "type": "boolean", "default": true },
                "enable_shares": { "type": "boolean", "default": true },
                "shr_prefix": { "type": "string", "default": "/s" },
                "shr_who": { "type": "string", "enum": ["auth", "a", "off"], "default": "auth" },
                "dots": { "type": "boolean", "default": false },
                "name": { "type": "string" },
                "title": { "type": "string" },
                "theme": { "type": "string" },
                "lang": { "type": "string", "enum": ["eng", "chi"], "default": "eng" },
                "localtime": { "type": "boolean", "default": false },
                "txt_max": { "type": "integer", "minimum": 1 },
                "max_upload": { "type": "integer", "minimum": 1 },
                "max_conns": { "type": "integer", "minimum": 1 },
                "quiet": { "type": "boolean", "default": true },
                "detached": { "type": "boolean", "default": false, "description": "If true on start, spawn a detached child process that survives MCP disconnect." },
                "args": { "type": "array", "items": { "type": "string" }, "description": "Optional raw CLI arguments overriding structured start flags." },
                "share_key": { "type": "string", "description": "Share key for create_share (auto-generated if omitted) or delete_share." },
                "paths": { "type": "array", "items": { "type": "string" }, "description": "Virtual paths for create_share (e.g. ['/dir/file.bin'] or ['/dir/'])." },
                "perms": { "type": "string", "default": "rg", "description": "Permission flags for create_share (e.g. 'r', 'rg', 'rw')." },
                "password": { "type": "string", "default": "", "description": "Optional password for create_share." },
                "expires_minutes": { "type": "integer", "minimum": 0, "default": 0, "description": "Share expiry in minutes (0 = never)." },
                "query": { "type": "string", "description": "Search query for action='search' (supports ext:, sz>, sz<)." },
                "filter": { "type": "string", "description": "Substring filter for action='recent_uploads'." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 100 }
            },
            "additionalProperties": false
        }
    })
}

fn call_copyparty_tool(cp: &mut crate::copyparty::ManagedCopyparty, args: &Value) -> Value {
    if !args.is_object() {
        return tool_text("dropbear_copyparty arguments must be an object".to_string(), true);
    }
    let action = args.get("action").and_then(Value::as_str).unwrap_or("status");
    let res = match action {
        "status" => Ok(cp.status_json()),
        "stop" => Ok(cp.stop()),
        "scan" => cp.scan(),
        "list_shares" => cp.list_shares(),
        "create_share" => {
            let key = args.get("share_key").and_then(Value::as_str);
            let paths: Vec<String> = args
                .get("paths")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let perms = args.get("perms").and_then(Value::as_str).unwrap_or("rg");
            let pw = args.get("password").and_then(Value::as_str).unwrap_or("");
            let exp = args.get("expires_minutes").and_then(Value::as_u64).unwrap_or(0);
            cp.create_share(key, &paths, perms, pw, exp)
        }
        "delete_share" => {
            let Some(key) = args.get("share_key").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                return tool_text("missing required 'share_key' for delete_share".to_string(), true);
            };
            cp.delete_share(key.trim())
        }
        "search" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
            cp.search(query, limit)
        }
        "recent_uploads" => {
            let filter = args.get("filter").and_then(Value::as_str).unwrap_or("");
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
            cp.recent_uploads(filter, limit)
        }
        "start" => {
            let detached = args.get("detached").and_then(Value::as_bool).unwrap_or(false);
            let cli_args = match build_copyparty_cli_args(args) {
                Ok(a) => a,
                Err(e) => return tool_text(e, true),
            };
            let cfg = match crate::copyparty::config::parse_args(&cli_args) {
                Ok(c) => c,
                Err(e) => return tool_text(e, true),
            };
            if detached {
                let vol_strs: Vec<String> = cfg
                    .volumes
                    .iter()
                    .map(|v| {
                        let mp = if v.vpath.is_empty() { "/".to_string() } else { format!("/{}/", v.vpath) };
                        format!("{mp} -> {}", v.real_path.display())
                    })
                    .collect();
                cp.start_detached(&cli_args, &cfg.bind_addr, cfg.port, cfg.data_dir, vol_strs)
            } else {
                cp.start_in_process(cfg)
            }
        }
        other => Err(format!("unknown dropbear_copyparty action '{other}'")),
    };
    match res {
        Ok(val) => tool_text(val.to_string(), false),
        Err(e) => tool_text(e, true),
    }
}

fn build_copyparty_cli_args(args: &Value) -> Result<Vec<String>, String> {
    if let Some(raw) = args.get("args") {
        let arr = raw.as_array().ok_or("'args' must be an array of strings")?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let s = item.as_str().ok_or("each item in 'args' must be a string")?;
            out.push(s.to_string());
        }
        return Ok(out);
    }

    let mut out = Vec::new();
    let bind = args.get("bind").and_then(Value::as_str).unwrap_or("127.0.0.1");
    out.push("-i".to_string());
    out.push(bind.to_string());

    let port = args.get("port").and_then(Value::as_u64).unwrap_or(u64::from(crate::copyparty::config::DEFAULT_PORT));
    if port > u64::from(u16::MAX) {
        return Err(format!("invalid port {port}"));
    }
    out.push("-p".to_string());
    out.push(port.to_string());

    if let Some(cfg_path) = args.get("config").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        out.push("-c".to_string());
        out.push(cfg_path.trim().to_string());
    }
    if let Some(accts) = args.get("accounts").and_then(Value::as_array) {
        for a in accts {
            let s = a.as_str().ok_or("each item in 'accounts' must be a string")?;
            out.push("-a".to_string());
            out.push(s.to_string());
        }
    }
    if args.get("reuse_dropbear_account").and_then(Value::as_bool).unwrap_or(false) {
        out.push("--reuse-dropbear-account".to_string());
    }
    for (field, flag) in [
        ("dropbear_data_dir", "--dropbear-data-dir"),
        ("data_dir", "--data-dir"),
        ("anon_perms", "--anon-perms"),
        ("shr_prefix", "--shr"),
        ("shr_who", "--shr-who"),
        ("name", "--name"),
        ("title", "--title"),
        ("theme", "--theme"),
        ("lang", "--lang"),
    ] {
        if let Some(v) = args.get(field).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            out.push(flag.to_string());
            out.push(v.trim().to_string());
        }
    }
    let has_vols = args.get("volumes").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    if has_vols {
        for v in args["volumes"].as_array().unwrap() {
            let s = v.as_str().ok_or("each item in 'volumes' must be a string")?;
            out.push("-v".to_string());
            out.push(s.to_string());
        }
    } else if let Some(dir) = args.get("dir").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        out.push("-v".to_string());
        out.push(dir.trim().to_string());
    }
    for (field, neg_flag) in [
        ("enable_dav", "--no-dav"),
        ("enable_zip", "--no-zip"),
        ("enable_tarcmp", "--no-tarcmp"),
        ("enable_del", "--no-del"),
        ("enable_mv", "--no-mv"),
        ("enable_cp", "--no-cp"),
        ("enable_index", "--no-index"),
        ("enable_dedup", "--no-dedup"),
        ("enable_shares", "--no-shr"),
    ] {
        if args.get(field).and_then(Value::as_bool) == Some(false) {
            out.push(neg_flag.to_string());
        }
    }
    for (field, pos_flag) in [
        ("dav_inf", "--dav-inf"),
        ("dots", "--dots"),
        ("localtime", "--localtime"),
    ] {
        if args.get(field).and_then(Value::as_bool) == Some(true) {
            out.push(pos_flag.to_string());
        }
    }
    if args.get("quiet").and_then(Value::as_bool).unwrap_or(true) {
        out.push("-q".to_string());
    }
    for (field, flag) in [
        ("txt_max", "--txt-max"),
        ("max_upload", "--max-upload"),
        ("max_conns", "--max-conns"),
    ] {
        if let Some(n) = args.get(field).and_then(Value::as_u64) {
            out.push(flag.to_string());
            out.push(n.to_string());
        }
    }
    Ok(out)
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "dropbear_context",
            "description": "Live Windows identity, session, tools, sftp_default_dir, qjs, and wsl_bridge probe JSON.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "dropbear_guide",
            "description": "Compact DropbearPlus execution & discovery guide.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "dropbear_manifest",
            "description": "Embedded Skill & MCP manifest with SHA-256 hashes (in-binary, zero extracted files).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "dropbear_skill",
            "description": "Read a remote reference by topic ID. Use target 'index' to discover topics, tools and hashes. Omit target for the task guide.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "enum": std::iter::once("index").chain(agent::skill_index::TOPICS.iter().map(|t| t.id)).collect::<Vec<_>>(), "default": "dropbear" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_sysinfo",
            "description": "Built-in read-only Windows host queries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "enum": ["sysinfo", "uname", "cpuinfo", "meminfo", "diskinfo", "toolsinfo"], "default": "sysinfo" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_qjs",
            "description": "[TIER 1 — PRIMARY] Embedded QuickJS-NG for streaming file I/O, atomic writes, hashing, TCP/UDP and async fetch, and exact-argv process execution (proc.exec/spawn). Supply code, expr, or file. Supports CommonJS require, ES modules with top-level await, qjs:std/os/bjson, ordered includes, environment overrides, and configurable heap and stack limits. Prefer this tool over dropbear_wsl and dropbear_exec when its APIs fit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "JavaScript source" },
                    "expr": { "type": "string", "description": "Expression whose result is printed in classic mode" },
                    "file": { "type": "string", "description": "Script path, or '-' to read source from stdin. .mjs defaults to module mode." },
                    "cwd": { "type": "string", "description": "Initial working directory" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Script arguments exposed as ARGS" },
                    "stdin": { "type": "string", "description": "Input exposed as STDIN and std.in, or JavaScript source when file is '-'" },
                    "module": { "type": "boolean", "description": "True forces ES module mode. False forces classic mode. Omit to detect .mjs files." },
                    "script": { "type": "boolean", "description": "True forces classic mode, even when module is true." },
                    "std": { "type": "boolean", "description": "Expose std, os, and bjson as globals" },
                    "include": { "type": "array", "items": { "type": "string" }, "description": "Files to run in order before the main source" },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Environment overrides for the runtime and its child processes" },
                    "memory_limit": { "type": ["integer", "string"], "minimum": 0, "description": "QuickJS heap limit in bytes or a K/M/G size string. Defaults to 256 MiB." },
                    "stack_size": { "type": ["integer", "string"], "minimum": 0, "description": "QuickJS stack limit in bytes or a K/M/G size string. Defaults to 2 MiB." }
                },
                "additionalProperties": false
            }
        },
        dropbear_copyparty_tool_schema(),
        {
            "name": "dropbear_wsl",
            "description": "[TIER 2 — SECONDARY] Second-choice Linux/POSIX execution via embedded wsl-bridge (e.g. ['status'], ['bash', '-lc', '...'], ['exec', '--', 'git', 'status']). Use when tasks require full POSIX toolchains (git, cargo/gcc, sshpass, complex POSIX pipelines, or Linux daemons).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "args": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["args"],
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_cua_repl",
            "description": "[Windows-only desktop control] Persistent JavaScript CUA REPL powered by embedded QuickJS-NG + Win32/UIAutomation/CDP. Exposes @oai/sky (global sky), @oai/cua (global cua with cross-WTS setTarget/sessions/ensureSession), and nodeRepl.{env,write,emitImage}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "JavaScript code with top-level await using global sky / cua / nodeRepl" },
                    "session_id": { "type": "integer" },
                    "user": { "type": "string" },
                    "title": { "type": "string", "description": "Optional short step summary" },
                    "timeout_ms": { "type": "integer" },
                    "reset": { "type": "boolean", "default": false }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_rdp",
            "description": "[Windows-only] Headless loopback RDP desktop login & session keepalive (127.0.0.1). Ensures an interactive WTS desktop session exists when no user is logged on, or queries/disconnects the managed loopback session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["ensure", "status", "suppress", "resume", "disconnect", "save-profile", "get-profile", "clear-profile"], "default": "ensure" },
                    "user": { "type": "string" },
                    "password": { "type": "string" },
                    "domain": { "type": "string" },
                    "port": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "once": { "type": "boolean" },
                    "force": { "type": "boolean" },
                    "timeout_ms": { "type": "integer" }
                },
                "additionalProperties": false
            }
        },
        dropbear_cua_tool_schema(),
        {
            "name": "dropbear_session_screenshot",
            "description": "[Windows-only] Capture a PNG or compact Baseline JPEG screenshot of a Windows interactive WTS session (active console/RDP, specific session_id, or user). Supports full virtual desktop, primary monitor, region (x,y,w,h), max_width downscaling, format ('png'|'jpeg'), quality (1-100), include_overlay (for visual CUA inspection), and native MCP image content block return.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "integer" },
                    "user": { "type": "string" },
                    "active": { "type": "boolean", "default": true },
                    "out": { "type": "string" },
                    "primary": { "type": "boolean", "default": false },
                    "region": { "type": "string", "description": "x,y,w,h" },
                    "max_width": { "type": "integer" },
                    "format": { "type": "string", "enum": ["png", "jpeg"], "default": "png" },
                    "quality": { "type": "integer", "minimum": 1, "maximum": 100, "default": 75 },
                    "include_overlay": { "type": "boolean", "default": false },
                    "return_image": { "type": "boolean", "default": false, "description": "Emit a native MCP image content block (defaults format to jpeg and max_width to 1280 when omitted)." },
                    "base64": { "type": "boolean", "default": false },
                    "raw_base64_in_text": { "type": "boolean", "default": false }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_runas_user",
            "description": "Run built-in runas-user (e.g. '--list', '--active whoami', '--admin --in-session <user> <cmd>').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "args": { "type": "string" }
                },
                "required": ["args"],
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_bg_start",
            "description": "Start a detached background process via built-in bg.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "args": { "type": "string" }
                },
                "required": ["args"],
                "additionalProperties": false
            }
        },
        {
            "name": "dropbear_exec",
            "description": "Execute a shell command on the host OS (Windows: cmd.exe/powershell.exe; Linux: bash/sh/zsh). Prefer dropbear_qjs for file I/O, JSON/TOML, HTTP/HTTPS, and exact-argv subprocesses.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string" },
                    "shell": { "type": "string", "enum": ["auto", "cmd", "powershell", "sh", "bash", "zsh"], "default": "auto" }
                },
                "required": ["command"],
                "additionalProperties": false
            }
        }
    ])
}

#[derive(Deserialize)]
#[serde(untagged)]
enum QjsSize {
    Bytes(u64),
    Size(String),
}

impl QjsSize {
    fn into_argument(self) -> String {
        match self {
            Self::Bytes(bytes) => bytes.to_string(),
            Self::Size(size) => size,
        }
    }
}

// An omitted property is optional, but an explicitly supplied value must match its schema.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

fn qjs_env<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HashMap<String, String>, D::Error> {
    HashMap::deserialize(d).map_err(|err| {
        serde::de::Error::custom(format!("env must be an object with string values: {err}"))
    })
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct QjsToolArgs {
    #[serde(deserialize_with = "present")]
    code: Option<String>,
    #[serde(deserialize_with = "present")]
    expr: Option<String>,
    #[serde(deserialize_with = "present")]
    file: Option<String>,
    #[serde(deserialize_with = "present")]
    cwd: Option<String>,
    args: Vec<String>,
    stdin: String,
    #[serde(deserialize_with = "present")]
    module: Option<bool>,
    script: bool,
    std: bool,
    include: Vec<String>,
    #[serde(deserialize_with = "qjs_env")]
    env: HashMap<String, String>,
    #[serde(deserialize_with = "present")]
    memory_limit: Option<QjsSize>,
    #[serde(deserialize_with = "present")]
    stack_size: Option<QjsSize>,
}

fn call_qjs_tool(args: &Value) -> Value {
    if !args.is_object() {
        return tool_text("dropbear_qjs arguments must be an object".to_string(), true);
    }
    let args = match QjsToolArgs::deserialize(args) {
        Ok(args) => args,
        Err(err) => return tool_text(format!("invalid dropbear_qjs arguments: {err}"), true),
    };

    let mut argv = Vec::new();
    if let Some(cwd) = args.cwd.filter(|dir| !dir.trim().is_empty()) {
        argv.extend(["-C".to_string(), cwd]);
    }
    if !args.stdin.is_empty() {
        argv.push("--stdin".to_string());
    }
    if args.script || args.module == Some(false) {
        argv.push("--script".to_string());
    } else if args.module == Some(true) {
        argv.push("--module".to_string());
    }
    if args.std {
        argv.push("--std".to_string());
    }
    for file in args.include {
        argv.extend(["--include".to_string(), file]);
    }
    for (flag, size) in [
        ("--memory-limit", args.memory_limit),
        ("--stack-size", args.stack_size),
    ] {
        if let Some(size) = size {
            argv.extend([flag.to_string(), size.into_argument()]);
        }
    }
    if let Some(expr) = args.expr {
        argv.extend(["-p".to_string(), expr]);
    } else if let Some(code) = args.code {
        argv.extend(["-e".to_string(), code]);
    } else if let Some(file) = args.file {
        argv.extend(["--".to_string(), file]);
    } else {
        return tool_text("provide 'code', 'expr', or 'file'".to_string(), true);
    }
    argv.extend(args.args);

    let parsed = match qjs::parse_qjs_args(&argv) {
        Ok(parsed) => parsed,
        Err(err) => return tool_text(err, true),
    };
    let out = qjs::execute_qjs(&parsed, args.stdin.into_bytes(), &args.env);
    let result = json!({
        "exit_code": out.exit_code,
        "stdout": String::from_utf8_lossy(&out.stdout),
        "stderr": String::from_utf8_lossy(&out.stderr),
    });
    tool_text(result.to_string(), out.exit_code != 0)
}

fn parse_xy_pair(s: &str, field: &str) -> Result<Value, String> {
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        return Err(format!("invalid {} '{}': expected 'x,y' or [x, y]", field, s));
    }
    let x: i64 = parts[0].parse().map_err(|_| format!("invalid {} x '{}'", field, parts[0]))?;
    let y: i64 = parts[1].parse().map_err(|_| format!("invalid {} y '{}'", field, parts[1]))?;
    Ok(json!([x, y]))
}

pub(crate) fn normalize_cua_mcp_args(args: &Value) -> Result<Value, String> {
    let mut out = args.clone();
    let Some(obj) = out.as_object_mut() else {
        return Err("dropbear_cua arguments must be an object".to_string());
    };
    for (snake, camel) in [
        ("session_id", "sessionId"),
        ("max_width", "maxWidth"),
        ("button", "mouseButton"),
        ("count", "clickCount"),
        ("include_overlay", "includeOverlay"),
        ("element_index", "elementIndex"),
        ("screenshot_id", "screenshotId"),
        ("duration_ms", "durationMs"),
        ("selection_type", "selectionType"),
        ("secondary_action", "secondaryAction"),
        ("browser_id", "browserId"),
    ] {
        if !obj.contains_key(camel) {
            if let Some(v) = obj.get(snake).cloned() {
                obj.insert(camel.to_string(), v);
            }
        }
    }
    for coord_key in ["from", "to"] {
        if let Some(s) = obj.get(coord_key).and_then(|v| v.as_str()).map(String::from) {
            let arr = parse_xy_pair(&s, coord_key)?;
            obj.insert(coord_key.to_string(), arr);
        }
    }
    Ok(out)
}

fn call_tool_in(
    repl: &mut qjs::CuaRepl,
    cp: &mut crate::copyparty::ManagedCopyparty,
    name: &str,
    args: &Value,
    ssh_user: &str,
    port: u16,
) -> Value {
    match name {
        "dropbear_context" => {
            let backend = crate::exec::shell_backend();
            tool_text(agent::probe_json(ssh_user, &backend, port), false)
        }
        "dropbear_guide" => {
            let backend = crate::exec::shell_backend();
            tool_text(agent::guide_markdown(ssh_user, &backend, port), false)
        }
        "dropbear_manifest" => tool_text(agent::manifest_json(), false),
        "dropbear_skill" => {
            let target = args.get("target").map_or(Some("dropbear"), Value::as_str);
            match target.and_then(agent::skill_index::read) {
                Some(text) => tool_text(text.to_owned(), false),
                None => tool_text("Unknown topic. Use target 'index'.".into(), true),
            }
        }
        "dropbear_sysinfo" => {
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("sysinfo");
            let out = match q {
                "uname" => sysinfo::uname_output(),
                "cpuinfo" => sysinfo::cpuinfo_output(),
                "meminfo" => sysinfo::meminfo_output(),
                "diskinfo" => {
                    let cwd = env::current_dir().unwrap_or_else(|_| sysinfo::default_root_dir());
                    sysinfo::diskinfo_output(&cwd)
                }
                "toolsinfo" => sysinfo::toolsinfo_json(),
                _ => sysinfo::sysinfo_output(),
            };
            tool_text(out, false)
        }
        "dropbear_exec" => {
            let raw_cmd = match args.get("command").and_then(|v| v.as_str()) {
                Some(s) if !s.trim().is_empty() => s,
                _ => return tool_text("missing required 'command' string".to_string(), true),
            };
            let (lead_cwd, _force_sys, stripped_cmd) = crate::exec::extract_leading_cd_and_system(raw_cmd);
            let base_cwd = args.get("cwd").and_then(Value::as_str).map(crate::exec::normalize_exec_cwd_path);
            let cwd = match (base_cwd, lead_cwd) {
                (Some(base), Some(lead)) => Some(base.join(lead)),
                (base, lead) => base.or(lead),
            };
            let explicit_cwd = match cwd.as_deref().map(crate::exec::resolve_exec_cwd).transpose() {
                Ok(cwd) => cwd,
                Err(e) => return tool_text(e, true),
            };
            let cmd_str = stripped_cmd.as_str();
            let shell = args
                .get("shell")
                .and_then(|v| v.as_str())
                .unwrap_or("auto");
            if shell != "powershell" {
                if let Some(out) = crate::qjs_io::try_execute_qjs_chain_with_cwd_and_hooks(
                    cmd_str.trim(),
                    explicit_cwd.clone(),
                    Vec::new(),
                    &HashMap::new(),
                    None,
                ) {
                    let res = json!({
                        "exit_code": out.exit_code,
                        "stdout": String::from_utf8_lossy(&out.stdout),
                        "stderr": String::from_utf8_lossy(&out.stderr),
                    });
                    return tool_text(res.to_string(), out.exit_code != 0);
                }
            }
            #[cfg(windows)]
            let mut c = if shell == "powershell" {
                let mut p = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
                p.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", cmd_str]);
                p
            } else {
                let mut p = Command::new(r"C:\Windows\System32\cmd.exe");
                use std::os::windows::process::CommandExt;
                p.arg("/d").arg("/c").raw_arg(cmd_str);
                p
            };
            #[cfg(not(windows))]
            let mut c = if shell == "powershell" {
                let mut p = Command::new("pwsh");
                p.args(["-NoProfile", "-Command", cmd_str]);
                p
            } else {
                let chosen = match shell {
                    "auto" | "cmd" | "" => crate::exec::shell_backend(),
                    other => other.to_string(),
                };
                let mut p = Command::new(crate::exec::posix_shell_path(&chosen));
                p.args(["-c", cmd_str]);
                p
            };
            if let Some(ref dir) = explicit_cwd {
                c.current_dir(dir);
            }
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .env("PATH", sysinfo::live_path());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            match c.output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(1);
                    let res = json!({
                        "exit_code": code,
                        "stdout": String::from_utf8_lossy(&out.stdout),
                        "stderr": String::from_utf8_lossy(&out.stderr),
                    });
                    tool_text(res.to_string(), code != 0)
                }
                Err(e) => tool_text(format!("exec failed: {}", e), true),
            }
        }
        "dropbear_qjs" => call_qjs_tool(args),
        "dropbear_copyparty" => call_copyparty_tool(cp, args),
        "dropbear_cua_repl" => {
            let target = match (args.get("session_id"), args.get("user")) {
                (None, None) => None,
                (Some(id), None) => match id.as_u64().and_then(|n| u32::try_from(n).ok()) {
                    Some(sid) => Some((Some(sid), None)),
                    None => return tool_text("invalid session_id".into(), true),
                },
                (None, Some(user)) => match user.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(u) => Some((None, Some(u.to_owned()))),
                    None => return tool_text("invalid user".into(), true),
                },
                _ => return tool_text("choose user or session_id".into(), true),
            };
            let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let reset = args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false);
            if !reset && code.trim().is_empty() {
                return tool_text("missing 'code' (or pass reset: true)".to_string(), true);
            }
            if reset { repl.reset(); }
            if let Some(target) = target {
                if let Err(e) = repl.set_target(target) { return tool_text(e, true); }
            }
            if code.trim().is_empty() { return tool_text("ok".into(), false); }
            run_repl_code(repl, code, args)
        }
        "dropbear_rdp" => match crate::rdp::dispatch_rdp_value(args) {
            Ok(val) => tool_text(val.to_string(), false),
            Err(e) => tool_text(e, true),
        },
        "dropbear_cua" => match normalize_cua_mcp_args(args).and_then(|n| crate::cua::dispatch_cua_value(&n)) {
            Ok(val) => tool_text(val.to_string(), false),
            Err(e) => tool_text(e, true),
        },
                "dropbear_session_screenshot" => {
            let mut tokens: Vec<String> = Vec::new();
            if let Some(sid) = args.get("session_id").and_then(|v| v.as_u64()) {
                tokens.push("--session".to_string());
                tokens.push(sid.to_string());
            } else if let Some(u) = args.get("user").and_then(|v| v.as_str()) {
                if !u.trim().is_empty() {
                    tokens.push("--user".to_string());
                    tokens.push(u.trim().to_string());
                }
            } else if args.get("active").and_then(|v| v.as_bool()).unwrap_or(true) {
                tokens.push("--active".to_string());
            }
            if let Some(out) = args.get("out").and_then(|v| v.as_str()) {
                if !out.trim().is_empty() {
                    tokens.push("--out".to_string());
                    tokens.push(out.trim().to_string());
                }
            }
            if args.get("primary").and_then(|v| v.as_bool()).unwrap_or(false) {
                tokens.push("--primary".to_string());
            }
            if let Some(reg) = args.get("region").and_then(|v| v.as_str()) {
                if !reg.trim().is_empty() {
                    tokens.push("--region".to_string());
                    tokens.push(reg.trim().to_string());
                }
            }
            let return_image = args
                .get("return_image")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let want_b64 = return_image
                || args
                    .get("base64")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            let keep_raw_b64_in_text = args
                .get("raw_base64_in_text")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(mw) = args.get("max_width").and_then(|v| v.as_u64()) {
                tokens.push("--max-width".to_string());
                tokens.push(mw.to_string());
            } else if return_image {
                tokens.push("--max-width".to_string());
                tokens.push("1280".to_string());
            }
            if let Some(fmt) = args.get("format").and_then(|v| v.as_str()) {
                if !fmt.trim().is_empty() {
                    tokens.push("--format".to_string());
                    tokens.push(fmt.trim().to_string());
                }
            } else if return_image {
                tokens.push("--format".to_string());
                tokens.push("jpeg".to_string());
            }
            if let Some(q) = args.get("quality").and_then(|v| v.as_u64()) {
                tokens.push("--quality".to_string());
                tokens.push(q.to_string());
            }
            if args
                .get("include_overlay")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                tokens.push("--include-overlay".to_string());
            }
            if want_b64 {
                tokens.push("--base64".to_string());
            }
            match crate::screenshot::parse_screenshot_tokens(&tokens)
                .and_then(|a| crate::screenshot::execute_screenshot(&a))
            {
                Ok(json_out) => {
                    format_screenshot_mcp_result(json_out, return_image, keep_raw_b64_in_text)
                }
                Err(e) => tool_text(e, true),
            }
        }
        "dropbear_runas_user" => {
            let raw = match args.get("args").and_then(|v| v.as_str()) {
                Some(s) => s.trim(),
                None => return tool_text("missing 'args'".to_string(), true),
            };
            let full = format!("runas-user {}", raw);
            let out = win_runas::run_runas_command(&full);
            let res = json!({
                "exit_code": out.exit_code,
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
            });
            tool_text(res.to_string(), out.exit_code != 0)
        }
        "dropbear_bg_start" => {
            let raw = match args.get("args").and_then(|v| v.as_str()) {
                Some(s) => s.trim(),
                None => return tool_text("missing 'args'".to_string(), true),
            };
            let full = format!("bg {}", raw);
            let out = win_runas::run_bg_command(&full, None);
            let res = json!({
                "exit_code": out.exit_code,
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
            });
            tool_text(res.to_string(), out.exit_code != 0)
        }
        "dropbear_wsl" => {
            let wb = match sysinfo::find_wsl_bridge_exe() {
                Some(p) => p,
                None => return tool_text("wsl-bridge not available on this host".to_string(), true),
            };
            let arr = match args.get("args").and_then(|v| v.as_array()) {
                Some(a) => a,
                None => return tool_text("missing 'args' array".to_string(), true),
            };
            let mut c = Command::new(wb);
            for item in arr {
                if let Some(s) = item.as_str() {
                    c.arg(s);
                }
            }
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            match c.output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(1);
                    let res = json!({
                        "exit_code": code,
                        "stdout": String::from_utf8_lossy(&out.stdout),
                        "stderr": String::from_utf8_lossy(&out.stderr),
                    });
                    tool_text(res.to_string(), code != 0)
                }
                Err(e) => tool_text(format!("wsl-bridge exec failed: {}", e), true),
            }
        }
        _ => tool_text(format!("unknown tool: {}", name), true),
    }
}

fn resource_request(id: Value, method: &str, params: &Value, host: Option<(&str, u16)>) -> Value {
    use agent::skill_index::{index, TOPICS};
    let json_type = "application/json";
    let markdown = "text/markdown";
    match method {
        "resources/list" => {
            let mut list = Vec::new();
            if host.is_some() {
                list.extend([
                    json!({"uri":"dropbear://context","name":"context","description":"Live host OS, identity, capabilities and sessions","mimeType":json_type}),
                    json!({"uri":"dropbear://guide","name":"guide","description":"Host-specific execution guide","mimeType":markdown}),
                    json!({"uri":"dropbear://manifest","name":"manifest","description":"Embedded content hashes and SSH commands","mimeType":json_type}),
                ]);
            }
            list.push(json!({"uri":"dropbear://index","name":"index","description":"Topic IDs, resource URIs, tool names and SHA-256","mimeType":json_type}));
            list.extend(TOPICS.iter().map(|t| json!({
                "uri":t.uri, "name":t.uri.trim_start_matches("dropbear://"),
                "description":t.description, "mimeType":markdown, "size":t.text.len()
            })));
            ok_rpc(id, json!({"resources":list}))
        }
        "resources/templates/list" => ok_rpc(id, json!({"resourceTemplates":[]})),
        _ => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            let (mime, text) = match (uri, host) {
                ("dropbear://context", Some((user, port))) =>
                    (json_type, agent::probe_json(user, &crate::exec::shell_backend(), port)),
                ("dropbear://guide", Some((user, port))) =>
                    (markdown, agent::guide_markdown(user, &crate::exec::shell_backend(), port)),
                ("dropbear://manifest", Some(_)) => (json_type, agent::manifest_json()),
                ("dropbear://index", _) => (json_type, index().to_owned()),
                _ => match TOPICS.iter().find(|t| t.uri == uri) {
                    Some(t) => (markdown, t.text.to_owned()),
                    None => return err_rpc(id, -32602, "Unknown resource. Read dropbear://index"),
                },
            };
            ok_rpc(id, json!({"contents":[{"uri":uri,"mimeType":mime,"text":text}]}))
        }
    }
}

fn handle_request_in(
    repl: &mut qjs::CuaRepl,
    cp: &mut crate::copyparty::ManagedCopyparty,
    req: &Value,
    ssh_user: &str,
    port: u16,
) -> Option<Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned();

    // JSON-RPC notifications have no id
    if id.is_none() {
        return None;
    }
    let id = id.unwrap();
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let resp = match method {
        "initialize" => ok_rpc(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false },
                    "prompts": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "dropbear-plus",
                    "version": agent::SERVER_VERSION
                },
                "instructions": "Read dropbear://index or call dropbear_skill with target 'index', then fetch just the relevant topic. Check dropbear_context for live OS (windows/linux), user identity, and enabled features (note: CUA desktop/RDP/screenshot/WSL tools are Windows-only). Prefer dropbear_copyparty (embedded HTTP/WebDAV/up2k/zip) for file transfers, dropbear_qjs for files and processes, and dropbear_exec for native host shell commands."
            }),
        ),
        "ping" => ok_rpc(id, json!({})),
        "tools/list" => ok_rpc(id, json!({ "tools": tools_schema() })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            ok_rpc(id, call_tool_in(repl, cp, name, &args, ssh_user, port))
        }
        "resources/list" | "resources/read" | "resources/templates/list" =>
            resource_request(id, method, &params, Some((ssh_user, port))),
        "prompts/list" => ok_rpc(
            id,
            json!({
                "prompts": [
                    {
                        "name": "dropbear_onboarding",
                        "description": "Load live DropbearPlus context and compact agent guide."
                    }
                ]
            }),
        ),
        "prompts/get" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name != "dropbear_onboarding" {
                return Some(err_rpc(id, -32602, &format!("unknown prompt: {}", name)));
            }
            let backend = crate::exec::shell_backend();
            let combined = format!(
                "{}\n```json\n{}```",
                agent::guide_markdown(ssh_user, &backend, port),
                agent::probe_json(ssh_user, &backend, port)
            );
            ok_rpc(
                id,
                json!({
                    "description": "DropbearPlus live onboarding context",
                    "messages": [{
                        "role": "user",
                        "content": { "type": "text", "text": combined }
                    }]
                }),
            )
        }
        _ => err_rpc(id, -32601, &format!("method not found: {}", method)),
    };
    Some(resp)
}

pub fn serve_stdio<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    ssh_user: &str,
    port: u16,
) -> io::Result<()> {
    let mut repl = qjs::CuaRepl::default();
    let mut cp = crate::copyparty::ManagedCopyparty::default();
    while let Some((raw, framing)) = read_message(reader)? {
        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                let err = err_rpc(Value::Null, -32700, &format!("parse error: {}", e));
                write_message(writer, &err, framing)?;
                continue;
            }
        };
        if let Some(resp) = handle_request_in(&mut repl, &mut cp, &req, ssh_user, port) {
            write_message(writer, &resp, framing)?;
        }
    }
    Ok(())
}

fn cua_repl_tools_schema() -> Value {
    json!([
        {
            "name": "js",
            "description": "Execute JavaScript in the persistent Windows CUA REPL. Top-level await and bindings persist; built-in @oai/sky (sky), @oai/cua (cua, including setTarget/sessions), and nodeRepl.{env,write,emitImage} are ready without external helpers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "JavaScript code to execute in the persistent REPL (top-level await supported)." },
                    "title": { "type": "string", "description": "Concise human-readable title describing this CUA action." },
                    "timeout_ms": { "type": "integer", "minimum": 1, "description": "JS and event-loop deadline in milliseconds. On timeout the REPL resets. Native calls can delay interruption." }
                },
                "required": ["code"],
                "additionalProperties": true
            }
        },
        {
            "name": "js_reset",
            "description": "Reset persistent JavaScript REPL bindings and session documentation cache without closing running Windows apps or open browser tabs.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": true }
        },
        {
            "name": "js_add_node_module_dir",
            "description": "Register an additional module search directory for the persistent REPL session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "path": { "type": "string" }
                },
                "additionalProperties": true
            }
        },
        {
            "name": "turn_ended",
            "description": "Signal that the current assistant turn has ended and fade out the CUA visual overlay.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hook_event_name": { "type": "string" },
                    "session_id": { "type": "string" },
                    "turn_id": { "type": "string" }
                },
                "additionalProperties": true
            }
        }
    ])
}

pub(crate) fn resolve_cua_target_session_ids(target: (Option<u32>, Option<String>)) -> Option<Vec<u32>> {
    if let Some(sid) = target.0 {
        return Some(vec![sid]);
    }
    let raw_user = target.1?;
    let trimmed = raw_user.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bare = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let sids = crate::win_runas::list_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.username.eq_ignore_ascii_case(bare))
        .map(|s| s.session_id)
        .collect();
    Some(sids)
}

fn run_repl_code(repl: &mut qjs::CuaRepl, code: &str, args: &Value) -> Value {
    let timeout = match args.get("timeout_ms") {
        None => None,
        Some(n) => match n.as_u64().filter(|v| *v > 0) {
            Some(ms) => Some(ms),
            None => return tool_text("timeout_ms must be a positive integer".into(), true),
        },
    };
    match repl.eval(code, timeout) {
        Ok(outcome) => repl_outcome_to_mcp(outcome),
        Err(e) => tool_text(e, true),
    }
}

fn call_cua_repl_tool(repl: &mut qjs::CuaRepl, name: &str, args: &Value) -> Value {
    match name {
        "js" => {
            let Some(code) = args.get("code").and_then(|v| v.as_str()) else {
                return tool_text("missing required 'code' string".to_string(), true);
            };
            run_repl_code(repl, code, args)
        }
        "js_reset" | "reset" => {
            repl.reset();
            tool_text("REPL state reset (running apps and browser tabs left intact).".to_string(), false)
        }
        "js_add_node_module_dir" => {
            let dir = args.get("dir").or_else(|| args.get("path")).and_then(|v| v.as_str()).unwrap_or("");
            if let Err(e) = repl.add_dir(dir) { return tool_text(e, true); }
            tool_text("ok".to_string(), false)
        }
        "turn_ended" => {
            let session = args["session_id"].as_str().unwrap_or_default();
            let turn = args["turn_id"].as_str().unwrap_or_default();
            if !repl.first_end(session, turn) { return tool_text("ok".into(), false); }
            match resolve_cua_target_session_ids(repl.target()) {
                Some(sids) => {
                    for sid in sids {
                        #[cfg(windows)]
                        crate::cua_overlay::client::notify_stop(sid);
                        crate::rdp::notify_cua_activity(sid, false);
                        #[cfg(not(windows))]
                        let _ = sid;
                    }
                }
                None => {
                    crate::cua_overlay::notify_all_sessions_stop();
                    crate::rdp::notify_all_sessions_idle();
                }
            }
            tool_text("ok".to_string(), false)
        }
        _ => tool_text(format!("unknown cua_repl tool: {}", name), true),
    }
}

fn handle_cua_repl_request(repl: &mut qjs::CuaRepl, req: &Value) -> Option<Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned()?;
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let resp = match method {
        "initialize" => ok_rpc(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false }, "resources": { "subscribe": false, "listChanged": false } },
                "serverInfo": { "name": "cua_repl", "version": agent::SERVER_VERSION },
                "instructions": "Read dropbear://skill/cua for desktop guidance or dropbear://index for topics. Persistent Windows CUA REPL (`sky`, `cua`, `nodeRepl`). Use `js` with top-level await, `js_reset` to clear JS bindings, and `turn_ended` on completion."
            }),
        ),
        "ping" => ok_rpc(id, json!({})),
        "resources/list" | "resources/read" | "resources/templates/list" =>
            resource_request(id, method, &params, None),
        "tools/list" => ok_rpc(id, json!({ "tools": cua_repl_tools_schema() })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            ok_rpc(id, call_cua_repl_tool(repl, name, &args))
        }
        _ => err_rpc(id, -32601, &format!("method not found: {}", method)),
    };
    Some(resp)
}

pub fn serve_cua_stdio<R: BufRead, W: Write>(reader: &mut R, writer: &mut W, args: &[String]) -> io::Result<()> {
    let mut repl = qjs::CuaRepl::default();
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_owned());
    match args {
        [] => {}
        [flag, id] if flag == "--session" => {
            let sid = id.parse::<u32>().map_err(|_| invalid("invalid session ID"))?;
            repl.set_target((Some(sid), None)).map_err(|e| invalid(&e))?;
        }
        [flag, user] if flag == "--user" && !user.trim().is_empty() => {
            repl.set_target((None, Some(user.trim().to_owned()))).map_err(|e| invalid(&e))?;
        }
        _ => return Err(invalid("expected --user NAME or --session ID")),
    }
    while let Some((raw, framing)) = read_message(reader)? {
        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                let err = err_rpc(Value::Null, -32700, &format!("parse error: {}", e));
                write_message(writer, &err, framing)?;
                continue;
            }
        };
        if let Some(resp) = handle_cua_repl_request(&mut repl, &req) {
            write_message(writer, &resp, framing)?;
        }
    }
    Ok(())
}

pub fn run_mcp_cli() -> i32 {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = io::stdout();
    match serve_stdio(&mut reader, &mut writer, "local", 22) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("dropbear-plus mcp error: {}", e);
            1
        }
    }
}

pub fn run_cua_mcp_cli(extra_args: &[String]) -> i32 {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = io::stdout();
    match serve_cua_stdio(&mut reader, &mut writer, extra_args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("cua_repl mcp error: {}", e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_mcp_initialize_tools_resources_qjs() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"dropbear_qjs\",\"arguments\":{\"expr\":\"21*2\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"resources/read\",\"params\":{\"uri\":\"dropbear://skill\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"prompts/get\",\"params\":{\"name\":\"dropbear_onboarding\"}}\n"
        );
        let mut reader = Cursor::new(input.as_bytes());
        let mut out = Vec::new();
        serve_stdio(&mut reader, &mut out, "tester", 22222).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "dropbear-plus");
        assert!(lines[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("dropbear_qjs"));
        let tools = lines[1]["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 9);
        let embedded: Value = serde_json::from_str(agent::EMBEDDED_MCP_JSON).unwrap();
        let embedded_names: Vec<&str> = embedded["tools"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let schema_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(schema_names, embedded_names, "agent-mcp.json tools must match mcp.rs tools_schema()");
        assert!(schema_names.contains(&"dropbear_rdp"));
        let repl_tool = tools.iter().find(|t| t["name"] == "dropbear_cua_repl").unwrap();
        assert_eq!(repl_tool["inputSchema"]["properties"]["session_id"]["type"], "integer");
        assert_eq!(repl_tool["inputSchema"]["properties"]["user"]["type"], "string");
        let norm = normalize_cua_mcp_args(&json!({
            "action": "drag",
            "session_id": 2,
            "max_width": 960,
            "button": "right",
            "count": 2,
            "include_overlay": true,
            "element_index": 7,
            "screenshot_id": "s1",
            "duration_ms": 150,
            "selection_type": "cursor_before",
            "secondary_action": "Expand",
            "browser_id": "chrome-1",
            "from": "120, 240",
            "to": "-10,80"
        })).unwrap();
        assert_eq!(norm["sessionId"], 2);
        assert_eq!(norm["maxWidth"], 960);
        assert_eq!(norm["mouseButton"], "right");
        assert_eq!(norm["clickCount"], 2);
        assert_eq!(norm["includeOverlay"], true);
        assert_eq!(norm["elementIndex"], 7);
        assert_eq!(norm["screenshotId"], "s1");
        assert_eq!(norm["durationMs"], 150);
        assert_eq!(norm["selectionType"], "cursor_before");
        assert_eq!(norm["secondaryAction"], "Expand");
        assert_eq!(norm["browserId"], "chrome-1");
        assert_eq!(norm["from"], json!([120, 240]));
        assert_eq!(norm["to"], json!([-10, 80]));
        let tpl_resp = handle_request_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), &json!({"jsonrpc":"2.0","id":99,"method":"resources/templates/list"}), "tester", 22222).unwrap();
        assert_eq!(tpl_resp["result"]["resourceTemplates"], json!([]));
        assert_eq!(resolve_cua_target_session_ids((Some(7), None)), Some(vec![7]));
        assert_eq!(resolve_cua_target_session_ids((None, Some("WIN10\\__no_such_user__".to_string()))), Some(Vec::<u32>::new()));
        assert_eq!(resolve_cua_target_session_ids((None, None)), None);
        let qjs_idx = tools.iter().position(|t| t["name"] == "dropbear_qjs").unwrap();
        let exec_idx = tools.iter().position(|t| t["name"] == "dropbear_exec").unwrap();
        assert!(qjs_idx < exec_idx, "dropbear_qjs should be listed before dropbear_exec");
        let schema = &tools[qjs_idx]["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        let properties = &schema["properties"];
        for (key, kind) in [("module", "boolean"), ("script", "boolean"), ("std", "boolean"),
                            ("include", "array"), ("env", "object")] {
            assert_eq!(properties[key]["type"], kind, "{key}");
        }
        assert_eq!(properties["env"]["additionalProperties"]["type"], "string");
        for key in ["memory_limit", "stack_size"] {
            assert_eq!(properties[key]["type"], json!(["integer", "string"]), "{key}");
        }
        let qjs_txt = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
        let qjs_val: Value = serde_json::from_str(qjs_txt).unwrap();
        assert_eq!(qjs_val["exit_code"], 0);
        assert_eq!(qjs_val["stdout"].as_str().unwrap().trim(), "42");
        assert!(lines[3]["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("# DropbearPlus"));
        assert!(lines[4]["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("# DropbearPlus"));

        #[cfg(not(windows))]
        {
            let exec_res = call_tool_in(
                &mut qjs::CuaRepl::default(),
                &mut crate::copyparty::ManagedCopyparty::default(),
                "dropbear_exec",
                &json!({ "command": "printf '%s' linux-mcp-exec-ok" }),
                "tester",
                22222,
            );
            assert_eq!(exec_res["isError"], false, "{exec_res}");
            let body: Value = serde_json::from_str(exec_res["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body["exit_code"], 0);
            assert_eq!(body["stdout"], "linux-mcp-exec-ok");
        }
    }

    #[test]
    fn test_mcp_qjs_module_options_and_env_validation() {
        let result = call_tool_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), "dropbear_qjs", &json!({
            "code": "import {sprintf} from 'qjs:std'; await new Promise(r => setTimeout(r, 1)); print(sprintf('%s:%s', env.get('DBW_MCP_M5'), typeof bjson));",
            "module": true,
            "std": true,
            "env": {"DBW_MCP_M5": "from-mcp"},
            "memory_limit": "64M",
            "stack_size": 2097152,
        }), "tester", 22222);
        assert_eq!(result["isError"], false, "{result}");
        let output: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(output, json!({"stdout": "from-mcp:object\n", "stderr": "", "exit_code": 0}));

        let classic = call_tool_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), "dropbear_qjs", &json!({
            "expr": "this === globalThis",
            "module": true,
            "script": true,
        }), "tester", 22222);
        assert_eq!(classic["isError"], false, "{classic}");
        let output: Value = serde_json::from_str(classic["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(output["stdout"].as_str().unwrap().trim(), "true");

        for env in [json!({"DBW_MCP_M5": 42}), json!([])] {
            let result = call_tool_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), "dropbear_qjs", &json!({"expr": "42", "env": env}), "tester", 22222);
            assert_eq!(result["isError"], true, "{result}");
            assert!(result["content"][0]["text"].as_str().unwrap().contains("env"));
        }

        let invalid = call_tool_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), "dropbear_qjs", &json!({"expr": "42", "memory_limit": "2T"}), "tester", 22222);
        assert_eq!(invalid["isError"], true, "{invalid}");
    }

    #[test]
    fn test_cua_mcp_server_js_reset_turn_ended_and_image_blocks() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"js_reset\",\"arguments\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":31,\"method\":\"tools/call\",\"params\":{\"name\":\"js_add_node_module_dir\",\"arguments\":{\"dir\":\"C:\\\\mods\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"js\",\"arguments\":{\"title\":\"Emit text and PNG\",\"code\":\"let saved = 99; nodeRepl.write('step=' + saved); await nodeRepl.emitImage(new Uint8Array([0x89,0x50,0x4E,0x47,0x0D,0x0A,0x1A,0x0A]));\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"js\",\"arguments\":{\"code\":\"saved + 1\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"turn_ended\",\"arguments\":{\"hook_event_name\":\"Stop\",\"session_id\":\"suite\",\"turn_id\":\"t1\"}}}\n"
        );
        let mut reader = Cursor::new(input.as_bytes());
        let mut out = Vec::new();
        serve_cua_stdio(&mut reader, &mut out, &[]).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 7);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "cua_repl");
        let tool_names: Vec<&str> = lines[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(tool_names, vec!["js", "js_reset", "js_add_node_module_dir", "turn_ended"]);
        assert_eq!(lines[3]["result"]["content"][0]["text"], "ok");

        let content4 = lines[4]["result"]["content"].as_array().unwrap();
        assert!(content4.iter().any(|c| c["type"] == "text" && c["text"].as_str().unwrap().contains("step=99")));
        assert!(content4.iter().any(|c| c["type"] == "image" && c["mimeType"] == "image/png"));
        assert_eq!(lines[5]["result"]["content"][0]["text"], "100");
        assert_eq!(lines[6]["result"]["content"][0]["text"], "ok");
    }

    #[test]
    fn test_session_screenshot_native_image_block_strips_text_bloat() {
        let sample = json!({
            "ok": true,
            "session_id": 2,
            "format": "jpeg",
            "mime_type": "image/jpeg",
            "width": 1280,
            "height": 720,
            "bytes": 18420,
            "base64": "/9j/4AAQSkZJRg==",
            "base64_jpeg": "/9j/4AAQSkZJRg=="
        })
        .to_string();
        let res = format_screenshot_mcp_result(sample, true, false);
        assert_eq!(res["isError"], false);
        let content = res["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        let meta: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert!(meta.get("base64").is_none());
        assert!(meta.get("base64_jpeg").is_none());
        assert_eq!(meta["bytes"], 18420);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/jpeg");
        assert_eq!(content[1]["data"], "/9j/4AAQSkZJRg==");
    }

    #[test]
    fn test_mcp_copyparty_lifecycle_and_http() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        fn call_cp(cp: &mut crate::copyparty::ManagedCopyparty, args: Value) -> (bool, Value) {
            let mut repl = qjs::CuaRepl::default();
            let res = call_tool_in(&mut repl, cp, "dropbear_copyparty", &args, "tester", 22222);
            let is_err = res["isError"].as_bool().unwrap_or(true);
            let txt = res["content"][0]["text"].as_str().unwrap_or("");
            let parsed = serde_json::from_str::<Value>(txt).unwrap_or_else(|_| Value::String(txt.to_string()));
            (is_err, parsed)
        }

        fn http_raw(port: u16, req: &str) -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            s.write_all(req.as_bytes()).unwrap();
            s.flush().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let hdr_end = loop {
                let n = s.read(&mut tmp).unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let hdr = String::from_utf8_lossy(&buf[..hdr_end]).to_ascii_lowercase();
            let cl = hdr.lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            while buf.len() < hdr_end + cl {
                let n = s.read(&mut tmp).unwrap();
                if n == 0 { break; }
                buf.extend_from_slice(&tmp[..n]);
            }
            String::from_utf8_lossy(&buf).into_owned()
        }

        let dir = std::env::temp_dir().join(format!("dbw-mcp-cp-{:016x}", rand::random::<u64>()));
        let vol_dir = dir.join("files");
        let state_dir = dir.join("state");
        std::fs::create_dir_all(&vol_dir).unwrap();
        std::fs::write(vol_dir.join("seed.txt"), b"from-seed").unwrap();

        let mut cp = crate::copyparty::ManagedCopyparty::default();

        let (err, st0) = call_cp(&mut cp, json!({ "action": "status" }));
        assert!(!err && st0["running"] == false);

        let (err, started) = call_cp(&mut cp, json!({
            "action": "start",
            "bind": "127.0.0.1",
            "port": 0,
            "volumes": [format!("{}:/:r,ops:rwmda.", vol_dir.display())],
            "accounts": ["ops:pw123"],
            "data_dir": state_dir.to_string_lossy(),
        }));
        assert!(!err, "{started}");
        assert_eq!(started["running"], true);
        assert_eq!(started["mode"], "in-process");
        let port = started["port"].as_u64().unwrap() as u16;
        assert!(port > 0);

        // Starting twice must error cleanly.
        let (err, _) = call_cp(&mut cp, json!({ "action": "start", "port": 0 }));
        assert!(err);

        // Real HTTP upload + MCP scan / search / recent_uploads
        let ls = http_raw(port, "GET /?ls HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert!(ls.contains("seed.txt"), "{ls}");

        let auth = "Basic b3BzOnB3MTIz"; // ops:pw123
        let put = http_raw(port, &format!("PUT /mcp_put.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth}\r\nContent-Length: 7\r\nConnection: close\r\n\r\nvia-mcp"));
        assert!(put.starts_with("HTTP/1.1 201"), "{put}");

        let (err, scanned) = call_cp(&mut cp, json!({ "action": "scan" }));
        assert!(!err && scanned["volumes"][0]["indexed"].as_u64().unwrap() >= 2, "{scanned}");

        let (err, searched) = call_cp(&mut cp, json!({ "action": "search", "query": "mcp_put" }));
        assert!(!err && searched["hits"].as_array().unwrap().len() == 1, "{searched}");

        let (err, recent) = call_cp(&mut cp, json!({ "action": "recent_uploads", "filter": "mcp_put" }));
        assert!(!err && recent["uploads"].as_array().unwrap().len() == 1, "{recent}");

        // Share create / list / verify over HTTP / delete
        let (err, created) = call_cp(&mut cp, json!({
            "action": "create_share",
            "share_key": "mcpshr",
            "paths": ["/mcp_put.txt"],
            "perms": "rg",
            "password": "key42",
            "expires_minutes": 30
        }));
        assert!(!err, "{created}");
        assert_eq!(created["key"], "mcpshr");
        assert_eq!(created["has_password"], true);

        let (err, listed) = call_cp(&mut cp, json!({ "action": "list_shares" }));
        assert!(!err && listed["shares"].as_array().unwrap().len() == 1, "{listed}");

        let locked = http_raw(port, "GET /s/mcpshr/mcp_put.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert!(locked.starts_with("HTTP/1.1 401"), "{locked}");
        let unlocked = http_raw(port, "GET /s/mcpshr/mcp_put.txt?pw=key42 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert!(unlocked.starts_with("HTTP/1.1 200") && unlocked.ends_with("via-mcp"), "{unlocked}");

        let (err, _) = call_cp(&mut cp, json!({ "action": "delete_share" }));
        assert!(err);
        let (err, del_ok) = call_cp(&mut cp, json!({ "action": "delete_share", "share_key": "mcpshr" }));
        assert!(!err && del_ok["deleted"] == "mcpshr", "{del_ok}");

        let (err, stopped) = call_cp(&mut cp, json!({ "action": "stop" }));
        assert!(!err && stopped["running"] == false && stopped["stopped_in_process"] == true);

        let (err, st1) = call_cp(&mut cp, json!({ "action": "status" }));
        assert!(!err && st1["running"] == false);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn indexed_topics_match_both_servers_and_tool_reads() {
        let descriptor: Value = serde_json::from_str(agent::EMBEDDED_MCP_JSON).unwrap();
        let index = agent::skill_index::index();
        let digest = |s: &str| hex::encode(Sha256::digest(s.as_bytes()));
        assert_eq!(agent::manifest_value()["index_sha256"], digest(index));
        let catalog: Value = serde_json::from_str(index).unwrap();
        assert_eq!(catalog["cua_repl"]["tools"], descriptor["cua_repl_tools"]);
        let topics = catalog["topics"].as_array().unwrap();
        for tool in descriptor["tools"].as_array().unwrap() {
            assert!(topics.iter().any(|t| t["tools"].as_array().unwrap().contains(tool)), "{tool}");
        }
        let mut repl = qjs::CuaRepl::default();
        let mut cp = crate::copyparty::ManagedCopyparty::default();
        for (key, host) in [("resources", Some(("test", 22))), ("cua_repl_resources", None)] {
            let list = resource_request(json!(1), "resources/list", &Value::Null, host);
            let uris: Vec<_> = list["result"]["resources"].as_array().unwrap()
                .iter().map(|r| &r["uri"]).collect();
            assert_eq!(json!(uris), descriptor[key]);
            for topic in topics {
                let response = resource_request(json!(2), "resources/read", topic, host);
                let text = response["result"]["contents"][0]["text"].as_str().unwrap();
                assert_eq!(topic["bytes"], text.len());
                assert_eq!(topic["sha256"], digest(text));
                let result = call_tool_in(&mut repl, &mut cp, "dropbear_skill", &json!({"target":topic["id"]}), "test", 22);
                assert_eq!(result["content"][0]["text"], text);
            }
        }
    }

    #[test]
    fn reject_invalid_topics_and_live_context_on_cua_endpoint() {
        for target in [json!("../host"), json!(42), Value::Null] {
            let response = call_tool_in(&mut qjs::CuaRepl::default(), &mut crate::copyparty::ManagedCopyparty::default(), "dropbear_skill",
                &json!({"target":target}), "test", 22);
            assert_eq!(response["isError"], true);
        }
        for uri in ["dropbear://context", "dropbear://skill/../host"] {
            let response = resource_request(json!(1), "resources/read", &json!({"uri":uri}), None);
            assert_eq!(response["error"]["code"], -32602);
        }
    }
}

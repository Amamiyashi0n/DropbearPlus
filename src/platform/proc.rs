//! Cross-platform process execution, user/session switching (`runas-user`),
//! detached background spawning (`bg`), and exact-argv native process runner.

use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct RunasOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: u32,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub session_id: u32,
    pub domain: String,
    pub username: String,
    pub state: &'static str,
}

#[derive(Debug, Default)]
pub(super) struct RunasArgs {
    pub list_only: bool,
    pub admin: bool,
    pub in_session: bool,
    pub detach: bool,
    pub log_path: Option<String>,
    pub active: bool,
    pub session_id: Option<u32>,
    pub password: Option<String>,
    pub user: Option<String>,
    pub command: String,
}

pub fn usage_text() -> &'static str {
    if cfg!(windows) {
        "Usage:\n\
  runas-user --list                                                      List logged-on Windows user sessions (JSON)\n\
  runas-user [--admin] [--in-session] [--detach] [--log <f>] <user> <c>  Run silently as logged-on user\n\
  runas-user [--admin] [--in-session] [--detach] [--log <f>] --active <c> Run silently as active logged-on user\n\
  runas-user [--admin] [--detach] [--log <f>] --session <id> <c>         Run silently inside specific WTS session ID\n\
  runas-user [--admin] [--detach] [--log <f>] -p <pwd> <user> <c>        Force-logon local user/Administrator\n\
  bg [--log <f>] [--active|--user <u|id>|--admin|--in-session] <cmd...>  Launch detached silent background process\n"
    } else {
        "Usage:\n\
  runas-user --list                                               List active Linux login sessions (JSON)\n\
  runas-user [--admin] [--detach] [--log <f>] <user> <cmd...>     Run command as target Linux user\n\
  runas-user [--admin] [--detach] [--log <f>] --active <cmd...>   Run command as active logged-on user\n\
  runas-user [--admin] [--detach] [--log <f>] --session <id> <c>  Run command as user owning session ID\n\
  bg [--log <f>] [--user <u|id>|--admin] <cmd...>                 Launch detached background process (setsid)\n"
    }
}

fn split_first_token(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let mut chars = s.char_indices().peekable();
    let mut tok = String::new();
    let mut in_quote: Option<char> = None;
    let mut end_idx = s.len();
    while let Some((idx, c)) = chars.next() {
        if let Some(q) = in_quote {
            if c == q {
                in_quote = None;
            } else if c == '\\' && q == '"' {
                if let Some((_, nc)) = chars.peek().copied() {
                    if nc == '"' || nc == '\\' {
                        tok.push(nc);
                        chars.next();
                    } else {
                        tok.push(c);
                    }
                } else {
                    tok.push(c);
                }
            } else {
                tok.push(c);
            }
        } else {
            match c {
                '"' | '\'' => in_quote = Some(c),
                ' ' | '\t' | '\r' | '\n' => {
                    end_idx = idx;
                    break;
                }
                _ => tok.push(c),
            }
        }
    }
    let rest = s[end_idx..].trim_start();
    Some((tok, rest))
}

pub(super) fn parse_runas_command(line: &str) -> Result<RunasArgs, String> {
    let mut rest = line.trim();
    if let Some((head, tail)) = split_first_token(rest) {
        if head.eq_ignore_ascii_case("runas-user") {
            rest = tail;
        }
    }
    let mut out = RunasArgs::default();
    while let Some((tok, next)) = split_first_token(rest) {
        match tok.as_str() {
            "-h" | "--help" => return Err(usage_text().to_string()),
            "--list" => {
                out.list_only = true;
                return Ok(out);
            }
            "--admin" | "--elevated" => {
                out.admin = true;
                rest = next;
            }
            "--in-session" => {
                out.in_session = true;
                rest = next;
            }
            "--detach" => {
                out.detach = true;
                rest = next;
            }
            "--active" => {
                out.active = true;
                rest = next;
                break;
            }
            "--log" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "runas-user: missing value for --log".to_string())?;
                out.log_path = Some(val);
                rest = n2;
            }
            "--session" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "runas-user: missing value for --session".to_string())?;
                let id: u32 = val
                    .parse()
                    .map_err(|_| format!("runas-user: invalid session id '{}'", val))?;
                out.session_id = Some(id);
                out.in_session = true;
                rest = n2;
                break;
            }
            "-p" | "--password" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "runas-user: missing value for -p/--password".to_string())?;
                out.password = Some(val);
                rest = n2;
            }
            _ if tok.starts_with('-') => {
                return Err(format!(
                    "runas-user: unknown option '{}'\n{}",
                    tok,
                    usage_text()
                ));
            }
            _ => {
                out.user = Some(tok);
                rest = next;
                break;
            }
        }
    }
    if out.list_only {
        return Ok(out);
    }
    out.command = rest.trim().to_string();
    if out.command.is_empty() {
        return Err(format!("runas-user: missing command\n{}", usage_text()));
    }
    if !out.active && out.session_id.is_none() && out.user.is_none() {
        if out.admin && cfg!(not(windows)) {
            out.user = Some("root".to_string());
        } else {
            return Err(format!(
                "runas-user: missing target user or --active/--session\n{}",
                usage_text()
            ));
        }
    }
    Ok(out)
}

pub(super) fn parse_bg_command(line: &str) -> Result<RunasArgs, String> {
    let mut rest = line.trim();
    if let Some((head, tail)) = split_first_token(rest) {
        if head.eq_ignore_ascii_case("bg") {
            rest = tail;
        }
    }
    let mut out = RunasArgs {
        detach: true,
        ..Default::default()
    };
    while let Some((tok, next)) = split_first_token(rest) {
        match tok.as_str() {
            "-h" | "--help" => return Err(usage_text().to_string()),
            "--log" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "bg: missing value for --log".to_string())?;
                out.log_path = Some(val);
                rest = n2;
            }
            "--active" => {
                out.active = true;
                rest = next;
            }
            "--admin" | "--elevated" => {
                out.admin = true;
                rest = next;
            }
            "--in-session" => {
                out.in_session = true;
                rest = next;
            }
            "--user" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "bg: missing value for --user".to_string())?;
                if let Ok(id) = val.parse::<u32>() {
                    out.session_id = Some(id);
                } else {
                    out.user = Some(val);
                }
                rest = n2;
            }
            "--session" => {
                let (val, n2) = split_first_token(next)
                    .ok_or_else(|| "bg: missing value for --session".to_string())?;
                let id: u32 = val
                    .parse()
                    .map_err(|_| format!("bg: invalid session id '{}'", val))?;
                out.session_id = Some(id);
                rest = n2;
            }
            "--" => {
                rest = next;
                break;
            }
            _ => {
                break;
            }
        }
    }
    out.command = rest.trim().to_string();
    if out.command.is_empty() {
        return Err(format!("bg: missing command\n{}", usage_text()));
    }
    Ok(out)
}

pub fn run_runas_command(line: &str) -> RunasOutput {
    run_runas_command_in(line, None)
}

pub fn run_runas_command_in(line: &str, cwd: Option<&Path>) -> RunasOutput {
    let args = match parse_runas_command(line) {
        Ok(a) => a,
        Err(msg) => {
            return RunasOutput {
                stdout: Vec::new(),
                stderr: format!("{}\n", msg).into_bytes(),
                exit_code: 2,
            };
        }
    };
    if args.list_only {
        return match list_sessions() {
            Ok(list) => {
                let arr: Vec<Value> = list
                    .into_iter()
                    .map(|s| {
                        json!({
                            "session_id": s.session_id,
                            "domain": s.domain,
                            "username": s.username,
                            "state": s.state,
                        })
                    })
                    .collect();
                RunasOutput {
                    stdout: format!("{}\n", Value::Array(arr)).into_bytes(),
                    stderr: Vec::new(),
                    exit_code: 0,
                }
            }
            Err(e) => RunasOutput {
                stdout: Vec::new(),
                stderr: format!("runas-user: {}\n", e).into_bytes(),
                exit_code: 1,
            },
        };
    }
    execute_with_args(&args, cwd)
}

pub fn run_bg_command(line: &str, cwd: Option<&Path>) -> RunasOutput {
    let args = match parse_bg_command(line) {
        Ok(a) => a,
        Err(msg) => {
            return RunasOutput {
                stdout: Vec::new(),
                stderr: format!("{}\n", msg).into_bytes(),
                exit_code: 2,
            };
        }
    };
    execute_with_args(&args, cwd)
}

#[cfg(windows)]
pub fn run_desktop_launch_quiet(cli_args: &[String]) -> i32 {
    run_desktop_launch_inner(cli_args, false)
}

pub fn run_desktop_launch(cli_args: &[String]) -> i32 {
    run_desktop_launch_inner(cli_args, true)
}

fn run_desktop_launch_inner(cli_args: &[String], emit_json: bool) -> i32 {
    let mut session_id: Option<u32> = None;
    let mut expect_user: Option<String> = None;
    let mut i = 0;
    while i < cli_args.len() {
        match cli_args[i].as_str() {
            "--session" => {
                i += 1;
                if i >= cli_args.len() {
                    eprintln!("--desktop-launch: missing value for --session");
                    return 2;
                }
                match cli_args[i].parse::<u32>() {
                    Ok(id) => session_id = Some(id),
                    Err(_) => {
                        eprintln!("--desktop-launch: invalid session id '{}'", cli_args[i]);
                        return 2;
                    }
                }
            }
            "--expect-user" => {
                i += 1;
                if i >= cli_args.len() {
                    eprintln!("--desktop-launch: missing value for --expect-user");
                    return 2;
                }
                expect_user = Some(cli_args[i].clone());
            }
            "--" => {
                i += 1;
                break;
            }
            other if other.starts_with("--") => {
                eprintln!("--desktop-launch: unknown option '{}'", other);
                return 2;
            }
            _ => break,
        }
        i += 1;
    }
    if i >= cli_args.len() {
        eprintln!(
            "Usage: --desktop-launch [--session <id>] [--expect-user <user>] <program> [args...]"
        );
        return 2;
    }
    let program = &cli_args[i];
    let prog_args = &cli_args[i + 1..];

    #[cfg(windows)]
    {
        match super::windows::proc::desktop_launch_win(
            session_id,
            expect_user.as_deref(),
            program,
            prog_args,
        ) {
            Ok((pid, sid, user)) => {
                if !emit_json {
                    return 0;
                }
                println!(
                    "{}",
                    json!({
                        "launched": true,
                        "pid": pid,
                        "session_id": sid,
                        "user": user,
                        "program": program,
                    })
                );
                0
            }
            Err(e) => {
                eprintln!("--desktop-launch: {}", e);
                1
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (session_id, expect_user, program, prog_args, emit_json);
        eprintln!("--desktop-launch is currently only supported on Windows");
        1
    }
}

#[cfg(windows)]
pub use super::windows::proc::{list_sessions, run_native_proc};
#[cfg(windows)]
use super::windows::proc::{execute_with_args, extract_os_cmdline_tail};

#[cfg(not(windows))]
pub use super::linux::proc::{list_sessions, run_native_proc};
#[cfg(not(windows))]
use super::linux::proc::{execute_with_args, extract_os_cmdline_tail};

#[cfg(any(test, windows))]
pub(super) fn build_runas_cmdline(command: &str) -> String {
    let trimmed = command.trim();
    if crate::qjs_io::command_contains_qjs(trimmed) {
        if let Ok(exe) = std::env::current_exe() {
            // Avoid Windows CreateProcessW 32,767-char command-line limit when script > 16KB
            if trimmed.len() > 16_000 {
                let dir = crate::ssh::sftp::default_transfer_dir();
                let _ = std::fs::create_dir_all(&dir);
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let tmp = dir.join(format!(
                    "db-qjs-runas-{}-{}.cmd.txt",
                    std::process::id(),
                    ts
                ));
                if std::fs::write(&tmp, trimmed.as_bytes()).is_ok() {
                    return format!("\"{}\" --qjs-exec-file \"{}\"", exe.display(), tmp.display());
                }
            }
            let b64 = crate::qjs::b64_encode(trimmed.as_bytes());
            return format!("\"{}\" --qjs-exec-b64 {}", exe.display(), b64);
        }
    }
    format!(r#"C:\Windows\System32\cmd.exe /d /c {}"#, command)
}

fn quote_arg_portable(s: &str) -> String {
    if !s.is_empty() && !s.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return s.to_string();
    }
    let mut out = String::from("\"");
    let mut bs = 0usize;
    for c in s.chars() {
        if c == '\\' {
            bs += 1;
        } else if c == '"' {
            for _ in 0..(bs * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            bs = 0;
        } else {
            for _ in 0..bs {
                out.push('\\');
            }
            bs = 0;
            out.push(c);
        }
    }
    for _ in 0..(bs * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub fn run_runas_cli_entry(cli_args: &[String], skip: usize) -> i32 {
    use std::io::Write;
    let tail = extract_os_cmdline_tail(skip)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            cli_args
                .iter()
                .map(|a| quote_arg_portable(a))
                .collect::<Vec<_>>()
                .join(" ")
        });
    let full = if tail.is_empty() {
        "runas-user".to_string()
    } else {
        format!("runas-user {}", tail)
    };
    let out = run_runas_command(&full);
    let _ = std::io::stdout().write_all(&out.stdout);
    let _ = std::io::stderr().write_all(&out.stderr);
    out.exit_code as i32
}

pub fn run_bg_cli_entry(cli_args: &[String], skip: usize) -> i32 {
    use std::io::Write;
    let tail = extract_os_cmdline_tail(skip)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            cli_args
                .iter()
                .map(|a| quote_arg_portable(a))
                .collect::<Vec<_>>()
                .join(" ")
        });
    let full = if tail.is_empty() {
        "bg".to_string()
    } else {
        format!("bg {}", tail)
    };
    let out = run_bg_command(&full, None);
    let _ = std::io::stdout().write_all(&out.stdout);
    let _ = std::io::stderr().write_all(&out.stderr);
    out.exit_code as i32
}

pub fn resolve_policy_session_id(policy: &str, ssh_user: &str) -> Result<Option<u32>, String> {
    if policy.eq_ignore_ascii_case("system") {
        return Ok(None);
    }
    let sessions = list_sessions()?;
    let matching_user = |want: &str| {
        sessions.iter().find(|s| {
            s.username.eq_ignore_ascii_case(want)
                || format!("{}\\{}", s.domain, s.username).eq_ignore_ascii_case(want)
        })
    };
    let active = || sessions.iter().find(|s| s.state == "Active");
    let session = if policy.eq_ignore_ascii_case("match-ssh-user") {
        matching_user(ssh_user)
    } else if policy.eq_ignore_ascii_case("auto") {
        matching_user(ssh_user).or_else(active)
    } else if policy.eq_ignore_ascii_case("active") {
        active()
    } else {
        matching_user(policy)
    };
    session
        .map(|s| Some(s.session_id))
        .ok_or_else(|| {
            format!(
                "no logged-on session for token policy '{}'; use --system to select the service token",
                policy
            )
        })
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct NativeProcSpec {
    pub file: String,
    pub args: Vec<String>,
    #[cfg(windows)]
    pub raw_tail: Option<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub env: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub env_unset: std::collections::HashSet<String>,
    pub stdin_bytes: Vec<u8>,
    pub user: Option<String>,
    pub session: Option<u32>,
    pub active: bool,
    pub elevated: bool,
    pub in_session: bool,
    pub bg: bool,
    pub timeout_ms: Option<u64>,
    pub stdout_path: Option<std::path::PathBuf>,
    pub stderr_path: Option<std::path::PathBuf>,
}

pub(super) fn proc_search_path(spec: &NativeProcSpec) -> Option<&str> {
    spec.env
        .iter()
        .find(|(k, _)| crate::qjs::env_key_eq(k, if cfg!(windows) { "Path" } else { "PATH" }))
        .map(|(_, value)| value.as_str())
        .or_else(|| {
            spec.env_unset
                .iter()
                .any(|k| crate::qjs::env_key_eq(k, if cfg!(windows) { "Path" } else { "PATH" }))
                .then_some("")
        })
}

pub(super) fn resolve_executable_for_proc(
    file: &str,
    eff_cwd: &std::path::Path,
    path: Option<&str>,
) -> String {
    let trimmed = file;
    let p = std::path::Path::new(trimmed);
    if p.is_absolute() || trimmed.contains('\\') || trimmed.contains('/') {
        let full = if p.is_absolute() {
            p.to_path_buf()
        } else {
            eff_cwd.join(p)
        };
        if full.is_file() {
            return full.to_string_lossy().into_owned();
        }
        #[cfg(windows)]
        {
            if full.extension().is_none() {
                let with_exe = full.with_extension("exe");
                if with_exe.is_file() {
                    return with_exe.to_string_lossy().into_owned();
                }
            }
        }
        return full.to_string_lossy().into_owned();
    }

    let live_path;
    let path_str = match path {
        Some(p) => p,
        None => {
            live_path = crate::platform::sysinfo::live_path();
            &live_path
        }
    };
    #[cfg(windows)]
    let sep = ';';
    #[cfg(not(windows))]
    let sep = ':';

    #[cfg(windows)]
    let exts: &[&str] = if trimmed.contains('.') {
        &[""]
    } else {
        &[".exe", ".com", ""]
    };
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in std::iter::once(eff_cwd.to_string_lossy().into_owned())
        .chain(path_str.split(sep).map(|s| s.trim().to_string()))
    {
        if dir.is_empty() {
            continue;
        }
        for ext in exts {
            let cand = std::path::Path::new(&dir).join(format!("{}{}", trimmed, ext));
            if cand.is_file() {
                return cand.to_string_lossy().into_owned();
            }
        }
    }
    trimmed.to_string()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcRequest {
    file: String,
    args: Vec<String>,
    cwd: Option<String>,
    env: std::collections::HashMap<String, String>,
    stdin_b64: String,
    user: Option<String>,
    session: Option<u32>,
    active: bool,
    elevated: bool,
    in_session: bool,
    bg: bool,
    timeout_ms: Option<u64>,
    stdout_path: Option<String>,
    stderr_path: Option<String>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct NativeProcOutput {
    pub pid: u32,
    pub detached: bool,
    pub timed_out: bool,
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(crate) fn run_native_proc_json(
    req_json: &str,
    default_cwd: &Path,
    changes: &crate::qjs::ProcEnvironment,
) -> Result<String, String> {
    let req: ProcRequest =
        serde_json::from_str(req_json).map_err(|e| format!("proc: invalid options: {}", e))?;
    if req.file.is_empty() || req.file.contains('\0') || req.args.iter().any(|a| a.contains('\0')) {
        return Err("proc: file must be non-empty and argv cannot contain NUL".to_string());
    }
    if req
        .env
        .iter()
        .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
    {
        return Err("proc: invalid environment entry".to_string());
    }
    let cwd = match req.cwd {
        Some(cwd) if cwd.is_empty() || cwd.contains('\0') => {
            return Err("proc: invalid cwd".to_string())
        }
        Some(cwd) => default_cwd.join(cwd),
        None => default_cwd.to_path_buf(),
    };
    let output_path = |name, raw: Option<String>| -> Result<_, String> {
        raw.map(|path| {
            if path.is_empty() || path.contains('\0') {
                Err(format!("proc: invalid {}", name))
            } else {
                Ok(cwd.join(path))
            }
        })
        .transpose()
    };
    if req.bg && (!req.stdin_b64.is_empty() || req.timeout_ms.is_some()) {
        return Err(
            "proc: stdin and timeoutMs require a synchronous process (bg: false)".to_string(),
        );
    }
    let stdout_path = output_path("stdoutPath", req.stdout_path)?;
    let stderr_path = output_path("stderrPath", req.stderr_path)?;
    let mut env = changes.set.clone();
    let mut env_unset = changes.unset.clone();
    for (k, v) in req.env {
        env.retain(|key, _| !crate::qjs::env_key_eq(key, &k));
        env_unset.retain(|key| !crate::qjs::env_key_eq(key, &k));
        env.insert(k, v);
    }
    let spec = NativeProcSpec {
        file: req.file,
        args: req.args,
        cwd: Some(cwd),
        env,
        env_unset,
        stdin_bytes: crate::qjs::b64_decode(&req.stdin_b64)?,
        user: req.user,
        session: req.session,
        active: req.active,
        elevated: req.elevated,
        in_session: req.in_session,
        bg: req.bg,
        timeout_ms: req.timeout_ms,
        stdout_path,
        stderr_path,
        ..Default::default()
    };
    let out = run_native_proc(&spec)?;
    Ok(json!({
        "ok": out.exit_code == 0,
        "detached": out.detached,
        "pid": out.pid,
        "exit_code": out.exit_code,
        "timedOut": out.timed_out,
        "stdout": String::from_utf8_lossy(&out.stdout),
        "stderr": String::from_utf8_lossy(&out.stderr),
        "stdoutB64": crate::qjs::b64_encode(&out.stdout),
        "stderrB64": crate::qjs::b64_encode(&out.stderr),
    })
    .to_string())
}

pub(super) fn write_proc_output(
    spec: &NativeProcSpec,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<(), String> {
    fn write(path: &Path, key: &str, data: &[u8]) -> Result<(), String> {
        std::fs::write(path, data)
            .map_err(|e| format!("proc: cannot write {} '{}': {}", key, path.display(), e))
    }
    match (&spec.stdout_path, &spec.stderr_path) {
        (Some(a), Some(b)) if a == b => {
            write(a, "stdoutPath/stderrPath", &[stdout, stderr].concat())
        }
        (a, b) => {
            if let Some(path) = a {
                write(path, "stdoutPath", stdout)?;
            }
            if let Some(path) = b {
                write(path, "stderrPath", stderr)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_runas_command() {
        let a = parse_runas_command("runas-user --list").unwrap();
        assert!(a.list_only);

        let b = parse_runas_command("runas-user --admin --active whoami /groups").unwrap();
        assert!(b.admin && b.active && b.command == "whoami /groups");

        let c = parse_runas_command("runas-user --session 2 echo hi").unwrap();
        assert_eq!(c.session_id, Some(2));
        assert!(c.in_session);
        assert_eq!(c.command, "echo hi");
    }

    #[test]
    fn test_build_runas_cmdline_qjs_bypasses_cmd() {
        let q = build_runas_cmdline(r#"qjs -e 'print("hi")'"#);
        assert!(!q.to_ascii_lowercase().contains("cmd.exe"), "got: {}", q);
        assert!(q.contains("--qjs-exec-b64 "), "got: {}", q);

        let q2 = build_runas_cmdline(r#"cd C:\Temp && QJS.EXE -p "2+2" > out.txt"#);
        assert!(!q2.to_ascii_lowercase().contains("cmd.exe"), "got: {}", q2);
        assert!(q2.contains("--qjs-exec-b64 "), "got: {}", q2);

        let normal = build_runas_cmdline("whoami");
        assert!(normal.contains("cmd.exe /d /c whoami"));
    }

    #[cfg(unix)]
    #[test]
    fn test_linux_sessions_and_bg_detach() {
        let sessions = list_sessions().unwrap();
        assert!(!sessions.is_empty());

        let log = std::env::temp_dir().join(format!(
            "dropbear-plus-bg-test-{}.log",
            rand::random::<u64>()
        ));
        let cmd = format!("bg --log \"{}\" echo bg_linux_ok", log.display());
        let out = run_bg_command(&cmd, None);
        assert_eq!(out.exit_code, 0, "stderr={}", String::from_utf8_lossy(&out.stderr));
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["detached"], true);
        assert!(parsed["pid"].as_u64().unwrap_or(0) > 0);
        for _ in 0..40 {
            if std::fs::read_to_string(&log)
                .map(|s| s.contains("bg_linux_ok"))
                .unwrap_or(false)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .contains("bg_linux_ok")
        );
        let _ = std::fs::remove_file(&log);
    }
}

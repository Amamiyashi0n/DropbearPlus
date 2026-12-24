//! Linux / POSIX process orchestration: session listing, detached `bg` (setsid),
//! `runas-user` (direct uid/gid switch as root or non-interactive sudo), and native proc exec.

use crate::platform::proc::{
    proc_search_path, resolve_executable_for_proc, write_proc_output, NativeProcOutput,
    NativeProcSpec, RunasArgs, RunasOutput, SessionInfo,
};
use serde_json::json;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
struct PasswdEntry {
    name: String,
    uid: u32,
    gid: u32,
    home: String,
    shell: String,
}

fn lookup_passwd_user(query: &str) -> Option<PasswdEntry> {
    let text = fs::read_to_string("/etc/passwd").ok()?;
    let numeric_uid = query.parse::<u32>().ok();
    for line in text.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() < 7 {
            continue;
        }
        let name = cols[0];
        let Ok(uid) = cols[2].parse::<u32>() else {
            continue;
        };
        let Ok(gid) = cols[3].parse::<u32>() else {
            continue;
        };
        if name == query || numeric_uid == Some(uid) {
            return Some(PasswdEntry {
                name: name.to_string(),
                uid,
                gid,
                home: cols[5].to_string(),
                shell: cols[6].to_string(),
            });
        }
    }
    None
}

pub fn list_sessions() -> Result<Vec<SessionInfo>, String> {
    let mut sessions = Vec::new();

    // 1. Prefer systemd-logind (`loginctl list-sessions --no-legend --no-pager`) when present.
    if let Ok(out) = Command::new("loginctl")
        .args(["list-sessions", "--no-legend", "--no-pager"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for (idx, line) in stdout.lines().enumerate() {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() < 3 {
                    continue;
                }
                let sid = cols[0]
                    .trim_start_matches(|c: char| !c.is_ascii_digit())
                    .parse::<u32>()
                    .unwrap_or((idx + 1) as u32);
                let user = cols[2].to_string();
                let seat = cols.get(3).copied().unwrap_or("linux").to_string();
                sessions.push(SessionInfo {
                    session_id: sid,
                    domain: seat,
                    username: user,
                    state: "Active",
                });
            }
        }
    }

    // 2. Fallback: `who` for TTY/PTS sessions if loginctl returned nothing.
    if sessions.is_empty() {
        if let Ok(out) = Command::new("who")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                for (idx, line) in stdout.lines().enumerate() {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    if cols.len() >= 2 {
                        sessions.push(SessionInfo {
                            session_id: (idx + 1) as u32,
                            domain: cols[1].to_string(),
                            username: cols[0].to_string(),
                            state: "Active",
                        });
                    }
                }
            }
        }
    }

    // 3. Always expose at least the current process's POSIX user session.
    if sessions.is_empty() {
        let sec = crate::platform::sysinfo::runtime_security();
        sessions.push(SessionInfo {
            session_id: sec.session_id,
            domain: "linux".to_string(),
            username: sec.host_user,
            state: "Active",
        });
    }

    Ok(sessions)
}

fn resolve_target_user(args: &RunasArgs) -> Result<Option<PasswdEntry>, String> {
    let want_name = if let Some(ref u) = args.user {
        Some(u.clone())
    } else if let Some(sid) = args.session_id {
        let sessions = list_sessions()?;
        let found = sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .ok_or_else(|| format!("session {} not found", sid))?;
        Some(found.username)
    } else if args.active {
        let sessions = list_sessions()?;
        let found = sessions
            .into_iter()
            .find(|s| s.state == "Active")
            .or_else(|| list_sessions().ok().and_then(|v| v.into_iter().next()))
            .ok_or_else(|| "no active Linux session found".to_string())?;
        Some(found.username)
    } else if args.admin {
        Some("root".to_string())
    } else {
        None
    };

    match want_name {
        None => Ok(None),
        Some(name) => {
            let entry = lookup_passwd_user(&name)
                .ok_or_else(|| format!("Linux user '{}' not found in /etc/passwd", name))?;
            Ok(Some(entry))
        }
    }
}

fn default_posix_shell() -> &'static str {
    if Path::new("/bin/bash").is_file() {
        "/bin/bash"
    } else {
        "/bin/sh"
    }
}

fn apply_user_switch(cmd: &mut Command, target: &PasswdEntry) -> Result<bool, String> {
    let cur_uid = unsafe { libc::geteuid() };
    if cur_uid == target.uid {
        return Ok(false);
    }
    if cur_uid != 0 {
        return Err(format!(
            "switching to user '{}' (uid={}) requires root privileges (current uid={})",
            target.name, target.uid, cur_uid
        ));
    }
    let cname = CString::new(target.name.as_str())
        .map_err(|_| format!("invalid username '{}'", target.name))?;
    let gid = target.gid as libc::gid_t;
    cmd.uid(target.uid).gid(target.gid);
    cmd.env("USER", &target.name)
        .env("LOGNAME", &target.name)
        .env("HOME", &target.home);
    if !target.shell.is_empty() {
        cmd.env("SHELL", &target.shell);
    }
    unsafe {
        cmd.pre_exec(move || {
            let _ = libc::initgroups(cname.as_ptr(), gid);
            Ok(())
        });
    }
    Ok(true)
}

fn open_log_file(path: &str, cwd: &Path) -> Result<(PathBuf, fs::File), String> {
    let p = {
        let raw = Path::new(path);
        if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            cwd.join(raw)
        }
    };
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .map_err(|e| format!("cannot open log file '{}': {}", p.display(), e))?;
    Ok((p, file))
}

pub(in crate::platform) fn execute_with_args(args: &RunasArgs, cwd: Option<&Path>) -> RunasOutput {
    let target = match resolve_target_user(args) {
        Ok(t) => t,
        Err(e) => {
            return RunasOutput {
                stdout: Vec::new(),
                stderr: format!("runas-user: {}\n", e).into_bytes(),
                exit_code: 1,
            };
        }
    };

    let eff_cwd = cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"));

    let cur_uid = unsafe { libc::geteuid() };
    let need_sudo = target
        .as_ref()
        .is_some_and(|t| t.uid != cur_uid && cur_uid != 0);

    let mut cmd = if need_sudo {
        let t = target.as_ref().unwrap();
        let mut c = Command::new("sudo");
        c.args(["-n", "-u", &t.name, "--", default_posix_shell(), "-c", &args.command]);
        c
    } else {
        let mut c = Command::new(default_posix_shell());
        c.args(["-c", &args.command]);
        if let Some(ref t) = target {
            if let Err(e) = apply_user_switch(&mut c, t) {
                return RunasOutput {
                    stdout: Vec::new(),
                    stderr: format!("runas-user: {}\n", e).into_bytes(),
                    exit_code: 1,
                };
            }
        }
        c
    };

    cmd.current_dir(&eff_cwd)
        .env("PATH", crate::platform::sysinfo::live_path());

    if args.detach {
        cmd.stdin(Stdio::null());
        let log_written = if let Some(ref lp) = args.log_path {
            match open_log_file(lp, &eff_cwd) {
                Ok((resolved, f)) => match f.try_clone() {
                    Ok(f2) => {
                        cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2));
                        Some(resolved.to_string_lossy().into_owned())
                    }
                    Err(e) => {
                        return RunasOutput {
                            stdout: Vec::new(),
                            stderr: format!("bg: clone log fd failed: {}\n", e).into_bytes(),
                            exit_code: 1,
                        };
                    }
                },
                Err(e) => {
                    return RunasOutput {
                        stdout: Vec::new(),
                        stderr: format!("bg: {}\n", e).into_bytes(),
                        exit_code: 1,
                    };
                }
            }
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
            None
        };

        // Detach child into a new session so it survives SSH disconnect / SIGHUP.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                std::thread::spawn(move || {
                    let mut child = child;
                    let _ = child.wait();
                });
                let payload = json!({
                    "detached": true,
                    "pid": pid,
                    "user": target.map(|t| t.name).unwrap_or_else(|| crate::platform::sysinfo::runtime_security().host_user),
                    "log": log_written,
                });
                RunasOutput {
                    stdout: format!("{}\n", payload).into_bytes(),
                    stderr: Vec::new(),
                    exit_code: 0,
                }
            }
            Err(e) => RunasOutput {
                stdout: Vec::new(),
                stderr: format!("bg: failed to spawn detached process: {}\n", e).into_bytes(),
                exit_code: 1,
            },
        }
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match cmd.output() {
            Ok(out) => {
                if let Some(ref lp) = args.log_path {
                    if let Ok((_, mut f)) = open_log_file(lp, &eff_cwd) {
                        let _ = f.write_all(&out.stdout);
                        let _ = f.write_all(&out.stderr);
                    }
                }
                RunasOutput {
                    stdout: out.stdout,
                    stderr: out.stderr,
                    exit_code: out.status.code().unwrap_or(1) as u32,
                }
            }
            Err(e) => RunasOutput {
                stdout: Vec::new(),
                stderr: format!("runas-user: spawn failed: {}\n", e).into_bytes(),
                exit_code: 1,
            },
        }
    }
}

pub(in crate::platform) fn extract_os_cmdline_tail(_skip_tokens: usize) -> Option<String> {
    None
}

pub fn run_native_proc(spec: &NativeProcSpec) -> Result<NativeProcOutput, String> {
    let target_user = if let Some(ref u) = spec.user {
        let entry = lookup_passwd_user(u)
            .ok_or_else(|| format!("proc: Linux user '{}' not found", u))?;
        Some(entry)
    } else if let Some(sid) = spec.session {
        let sessions = list_sessions()?;
        let found = sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .ok_or_else(|| format!("proc: session {} not found", sid))?;
        lookup_passwd_user(&found.username)
    } else if spec.active {
        let sessions = list_sessions()?;
        sessions
            .into_iter()
            .next()
            .and_then(|s| lookup_passwd_user(&s.username))
    } else {
        None
    };

    let cwd = spec
        .cwd
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let exe = resolve_executable_for_proc(&spec.file, &cwd, proc_search_path(spec));
    let mut cmd = Command::new(&exe);
    cmd.args(&spec.args).current_dir(&cwd);
    for k in &spec.env_unset {
        cmd.env_remove(k);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    if let Some(ref t) = target_user {
        apply_user_switch(&mut cmd, t)?;
    }

    if spec.bg {
        cmd.stdin(Stdio::null());
        if let Some(ref sp) = spec.stdout_path {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(sp)
                .map_err(|e| format!("proc: cannot open stdoutPath '{}': {}", sp.display(), e))?;
            cmd.stdout(Stdio::from(f));
        } else {
            cmd.stdout(Stdio::null());
        }
        if let Some(ref ep) = spec.stderr_path {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(ep)
                .map_err(|e| format!("proc: cannot open stderrPath '{}': {}", ep.display(), e))?;
            cmd.stderr(Stdio::from(f));
        } else if let Some(ref sp) = spec.stdout_path {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(sp)
                .map_err(|e| format!("proc: cannot open stdoutPath '{}': {}", sp.display(), e))?;
            cmd.stderr(Stdio::from(f));
        } else {
            cmd.stderr(Stdio::null());
        }
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("proc: failed to spawn '{}': {}", exe, e))?;
        let pid = child.id();
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
        return Ok(NativeProcOutput {
            pid,
            detached: true,
            ..Default::default()
        });
    }

    cmd.stdin(if spec.stdin_bytes.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("proc: failed to spawn '{}': {}", exe, e))?;
    let pid = child.id();
    if !spec.stdin_bytes.is_empty() {
        if let Some(mut sin) = child.stdin.take() {
            let payload = spec.stdin_bytes.clone();
            std::thread::spawn(move || {
                let _ = sin.write_all(&payload);
            });
        }
    }
    let mut out_pipe = child.stdout.take().expect("piped stdout");
    let mut err_pipe = child.stderr.take().expect("piped stderr");
    let t_out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        out_pipe.read_to_end(&mut bytes).map(|_| bytes)
    });
    let t_err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        err_pipe.read_to_end(&mut bytes).map(|_| bytes)
    });

    let mut timed_out = false;
    let status = if let Some(ms) = spec.timeout_ms {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        break child.wait().map_err(|e| e.to_string())?;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("proc: wait failed: {}", e)),
            }
        }
    } else {
        child
            .wait()
            .map_err(|e| format!("proc: wait failed: {}", e))?
    };

    let stdout = t_out
        .join()
        .expect("stdout reader")
        .map_err(|e| format!("proc: read stdout: {}", e))?;
    let stderr = t_err
        .join()
        .expect("stderr reader")
        .map_err(|e| format!("proc: read stderr: {}", e))?;
    write_proc_output(spec, &stdout, &stderr)?;
    let exit_code = if timed_out {
        124
    } else {
        status.code().unwrap_or(1)
    };
    Ok(NativeProcOutput {
        pid,
        detached: false,
        timed_out,
        exit_code,
        stdout,
        stderr,
    })
}

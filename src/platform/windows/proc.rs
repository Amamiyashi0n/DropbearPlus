//! Windows WTS session token switching, LogonUserW, CREATE_BREAKAWAY_FROM_JOB, and desktop launch.

use crate::platform::proc::{
    build_runas_cmdline, proc_search_path, resolve_executable_for_proc, write_proc_output,
    NativeProcOutput, NativeProcSpec, RunasArgs, RunasOutput, SessionInfo,
};
use serde_json::{json, Value};
use std::path::Path;

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

#[cfg(windows)]
unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    use std::os::windows::ffi::OsStringExt;
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    std::ffi::OsString::from_wide(slice)
        .to_string_lossy()
        .into_owned()
}

#[cfg(windows)]
#[allow(non_upper_case_globals)]
fn wts_state_name(state: i32) -> &'static str {
    use windows_sys::Win32::System::RemoteDesktop::*;
    match state {
        WTSActive => "Active",
        WTSConnected => "Connected",
        WTSConnectQuery => "ConnectQuery",
        WTSShadow => "Shadow",
        WTSDisconnected => "Disconnected",
        WTSIdle => "Idle",
        WTSListen => "Listen",
        WTSReset => "Reset",
        WTSDown => "Down",
        WTSInit => "Init",
        _ => "Unknown",
    }
}

#[cfg(windows)]
pub fn list_sessions() -> Result<Vec<SessionInfo>, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSDomainName, WTSEnumerateSessionsW, WTSFreeMemory, WTSQuerySessionInformationW,
        WTSUserName, WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW,
    };
    unsafe {
        let mut sessions_ptr: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count: u32 = 0;
        if WTSEnumerateSessionsW(
            WTS_CURRENT_SERVER_HANDLE,
            0,
            1,
            &mut sessions_ptr,
            &mut count,
        ) == 0
        {
            return Err(format!("WTSEnumerateSessionsW failed: error {}", GetLastError()));
        }
        let mut out = Vec::new();
        let slice = std::slice::from_raw_parts(sessions_ptr, count as usize);
        for s in slice {
            if s.SessionId == 0 {
                continue;
            }
            let mut user_ptr: *mut u16 = std::ptr::null_mut();
            let mut user_bytes: u32 = 0;
            if WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                s.SessionId,
                WTSUserName,
                &mut user_ptr,
                &mut user_bytes,
            ) == 0
            {
                continue;
            }
            let username = wide_ptr_to_string(user_ptr);
            if !user_ptr.is_null() {
                WTSFreeMemory(user_ptr as *mut _);
            }
            if username.is_empty() {
                continue;
            }
            let mut dom_ptr: *mut u16 = std::ptr::null_mut();
            let mut dom_bytes: u32 = 0;
            let domain = if WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                s.SessionId,
                WTSDomainName,
                &mut dom_ptr,
                &mut dom_bytes,
            ) != 0
                && !dom_ptr.is_null()
            {
                let d = wide_ptr_to_string(dom_ptr);
                WTSFreeMemory(dom_ptr as *mut _);
                d
            } else {
                String::new()
            };
            out.push(SessionInfo {
                session_id: s.SessionId,
                domain,
                username,
                state: wts_state_name(s.State),
            });
        }
        WTSFreeMemory(sessions_ptr as *mut _);
        Ok(out)
    }
}

#[cfg(windows)]
fn resolve_target_token(args: &RunasArgs) -> Result<Option<windows_sys::Win32::Foundation::HANDLE>, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, GetTokenInformation, LogonUserW, SecurityImpersonation, TokenLinkedToken,
        TokenPrimary, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, TOKEN_ALL_ACCESS,
        TOKEN_LINKED_TOKEN,
    };
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };

    let needs_token = args.active || args.session_id.is_some() || args.user.is_some();
    if !needs_token {
        return Ok(None);
    }

    unsafe {
        let raw_token: HANDLE = if let Some(ref pwd) = args.password {
            let user_str = args
                .user
                .as_deref()
                .ok_or_else(|| "missing username for -p/--password".to_string())?;
            let (dom, usr) = match user_str.split_once('\\') {
                Some((d, u)) => (d, u),
                None => (".", user_str),
            };
            let usr_w = to_wide(usr);
            let dom_w = to_wide(dom);
            let pwd_w = to_wide(pwd);
            let mut tok: HANDLE = std::ptr::null_mut();
            if LogonUserW(
                usr_w.as_ptr(),
                dom_w.as_ptr(),
                pwd_w.as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut tok,
            ) == 0
            {
                return Err(format!("LogonUserW failed for '{}': error {}", user_str, GetLastError()));
            }
            tok
        } else {
            let sessions = list_sessions()?;
            let target_sid = if let Some(sid) = args.session_id {
                if sid == 0 {
                    return Err("Session 0 is not a valid interactive user session".to_string());
                }
                sid
            } else if args.active {
                let console = WTSGetActiveConsoleSessionId();
                if console != 0xFFFF_FFFF && sessions.iter().any(|s| s.session_id == console) {
                    console
                } else {
                    sessions
                        .iter()
                        .find(|s| s.state == "Active")
                        .or_else(|| sessions.first())
                        .map(|s| s.session_id)
                        .ok_or_else(|| "no logged-on Windows user session found".to_string())?
                }
            } else {
                let want = args.user.as_deref().unwrap_or("");
                sessions
                    .iter()
                    .find(|s| {
                        s.username.eq_ignore_ascii_case(want)
                            || format!("{}\\{}", s.domain, s.username).eq_ignore_ascii_case(want)
                    })
                    .map(|s| s.session_id)
                    .ok_or_else(|| format!("no logged-on session found for user '{}'", want))?
            };

            let mut tok: HANDLE = std::ptr::null_mut();
            if WTSQueryUserToken(target_sid, &mut tok) == 0 {
                return Err(format!(
                    "WTSQueryUserToken(session={}) failed: error {} (requires LocalSystem/SeTcbPrivilege)",
                    target_sid,
                    GetLastError()
                ));
            }
            tok
        };

        // Optionally fetch elevated linked token if --admin
        let chosen = if args.admin {
            let mut linked = TOKEN_LINKED_TOKEN {
                LinkedToken: std::ptr::null_mut(),
            };
            let mut ret_len: u32 = 0;
            if GetTokenInformation(
                raw_token,
                TokenLinkedToken,
                &mut linked as *mut _ as *mut _,
                std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32,
                &mut ret_len,
            ) != 0
                && !linked.LinkedToken.is_null()
            {
                CloseHandle(raw_token);
                linked.LinkedToken
            } else {
                raw_token
            }
        } else {
            raw_token
        };

        let mut primary: HANDLE = std::ptr::null_mut();
        if DuplicateTokenEx(
            chosen,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        ) == 0
        {
            let err = GetLastError();
            CloseHandle(chosen);
            return Err(format!("DuplicateTokenEx failed: error {}", err));
        }
        CloseHandle(chosen);
        Ok(Some(primary))
    }
}

#[cfg(windows)]
fn prepare_token_session(token: windows_sys::Win32::Foundation::HANDLE, in_session: bool) -> Result<(), String> {
    use windows_sys::Win32::Security::{GetTokenInformation, SetTokenInformation, TokenSessionId};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut current_sid: u32 = 0;
    let mut target_sid: u32 = 0;
    let mut len = 0;
    let size = std::mem::size_of::<u32>() as u32;
    unsafe {
        if ProcessIdToSessionId(std::process::id(), &mut current_sid) == 0
            || GetTokenInformation(token, TokenSessionId, (&mut target_sid as *mut u32).cast(), size, &mut len) == 0
        {
            return Err(format!("cannot determine process/token session: {}", std::io::Error::last_os_error()));
        }
        if current_sid != target_sid {
            // Keep target_sid intact when executing inside the interactive desktop session;
            // anonymous kernel pipe handles (bInheritHandles = 1) cross WTS sessions natively.
            if in_session {
                return Ok(());
            }
            if SetTokenInformation(token, TokenSessionId, (&current_sid as *const u32).cast(), size) == 0 {
                return Err(format!("cannot bind user token to exec session: {}", std::io::Error::last_os_error()));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn quote_cmd_arg(s: &str) -> String {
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

#[cfg(windows)]
pub(in crate::platform) fn execute_with_args(args: &RunasArgs, cwd: Option<&Path>) -> RunasOutput {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetHandleInformation, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CreateProcessW, GetExitCodeProcess, WaitForSingleObject,
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
        CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
        STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let token_opt = match resolve_target_token(args) {
        Ok(t) => t,
        Err(e) => {
            return RunasOutput {
                stdout: Vec::new(),
                stderr: format!("runas: {}\n", e).into_bytes(),
                exit_code: 1,
            };
        }
    };

    if let Some(tok) = token_opt {
        if !args.in_session {
            if let Err(e) = prepare_token_session(tok, false) {
                unsafe { CloseHandle(tok); }
                return RunasOutput { stdout: Vec::new(), stderr: format!("runas: {}\n", e).into_bytes(), exit_code: 1 };
            }
        }
    }
    use std::os::windows::ffi::OsStrExt;
    let cwd_w = cwd.map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>());
    let cwd_ptr = cwd_w.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
    let cmdline = build_runas_cmdline(&args.command);
    let mut cmd_w = to_wide(&cmdline);

    unsafe {
        let mut env_block: *mut core::ffi::c_void = std::ptr::null_mut();
        let base_env = if let Some(tok) = token_opt {
            if CreateEnvironmentBlock(&mut env_block, tok, 0) == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(tok);
                return RunasOutput { stdout: Vec::new(), stderr: format!("runas: could not load target user environment: {}\n", err).into_bytes(), exit_code: 1 };
            }
            let entries = parse_env_block_wide(env_block);
            DestroyEnvironmentBlock(env_block);
            entries
        } else {
            std::env::vars().collect()
        };
        let mut unicode_env = build_merged_unicode_env_block(base_env, &Default::default(), &Default::default());

        let mut sa_inherit = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };

        let nul_w = to_wide("NUL");
        let nul_in = CreateFileW(
            nul_w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &mut sa_inherit,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );

        let mut out_rd: HANDLE = std::ptr::null_mut();
        let mut out_wr: HANDLE = std::ptr::null_mut();
        let mut err_rd: HANDLE = std::ptr::null_mut();
        let mut err_wr: HANDLE = std::ptr::null_mut();
        let mut log_handle: HANDLE = INVALID_HANDLE_VALUE;

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.wShowWindow = 0; // SW_HIDE
        si.hStdInput = nul_in;

        let mut desktop_w = if args.in_session {
            to_wide(r"winsta0\default")
        } else {
            Vec::new()
        };
        if !desktop_w.is_empty() {
            si.lpDesktop = desktop_w.as_mut_ptr();
        }

        if args.detach {
            let log_target = args.log_path.as_deref().unwrap_or("NUL");
            let log_w = match (cwd, args.log_path.as_deref()) {
                (Some(cwd), Some(log)) if !log.eq_ignore_ascii_case("NUL") => {
                    cwd.join(log).as_os_str().encode_wide().chain(Some(0)).collect()
                }
                _ => to_wide(log_target),
            };
            log_handle = CreateFileW(
                log_w.as_ptr(),
                FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &mut sa_inherit,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if log_handle == INVALID_HANDLE_VALUE {
                let err = GetLastError();
                if nul_in != INVALID_HANDLE_VALUE {
                    CloseHandle(nul_in);
                }
                if let Some(tok) = token_opt {
                    CloseHandle(tok);
                }
                return RunasOutput {
                    stdout: Vec::new(),
                    stderr: format!("bg: failed to open log '{}': error {}\n", log_target, err)
                        .into_bytes(),
                    exit_code: 1,
                };
            }
            si.hStdOutput = log_handle;
            si.hStdError = log_handle;
        } else {
            if CreatePipe(&mut out_rd, &mut out_wr, &mut sa_inherit, 0) == 0
                || CreatePipe(&mut err_rd, &mut err_wr, &mut sa_inherit, 0) == 0
            {
                let err = GetLastError();
                if !out_rd.is_null() { CloseHandle(out_rd); }
                if !out_wr.is_null() { CloseHandle(out_wr); }
                if !err_rd.is_null() { CloseHandle(err_rd); }
                if !err_wr.is_null() { CloseHandle(err_wr); }
                if nul_in != INVALID_HANDLE_VALUE { CloseHandle(nul_in); }
                if let Some(tok) = token_opt { CloseHandle(tok); }
                return RunasOutput {
                    stdout: Vec::new(),
                    stderr: format!("runas-user: CreatePipe failed: error {}\n", err).into_bytes(),
                    exit_code: 1,
                };
            }
            SetHandleInformation(out_rd, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(err_rd, HANDLE_FLAG_INHERIT, 0);
            si.hStdOutput = out_wr;
            si.hStdError = err_wr;
        }

        let mut flags: u32 = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
        if args.detach {
            flags |= CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB;
        }

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut spawn = |fl: u32, pi_out: &mut PROCESS_INFORMATION| -> i32 {
            if let Some(tok) = token_opt {
                CreateProcessAsUserW(
                    tok,
                    std::ptr::null(),
                    cmd_w.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    fl,
                    unicode_env.as_mut_ptr().cast(),
                    cwd_ptr,
                    &si,
                    pi_out,
                )
            } else {
                CreateProcessW(
                    std::ptr::null(),
                    cmd_w.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    fl,
                    unicode_env.as_mut_ptr().cast(),
                    cwd_ptr,
                    &si,
                    pi_out,
                )
            }
        };

        let mut ok = spawn(flags, &mut pi);
        if ok == 0 && (flags & CREATE_BREAKAWAY_FROM_JOB) != 0 {
            // Fallback if current job disallows breakaway
            ok = spawn(flags & !CREATE_BREAKAWAY_FROM_JOB, &mut pi);
        }

        let spawn_error = (ok == 0).then(|| std::io::Error::last_os_error());
        if nul_in != INVALID_HANDLE_VALUE { CloseHandle(nul_in); }
        if log_handle != INVALID_HANDLE_VALUE { CloseHandle(log_handle); }
        if !out_wr.is_null() { CloseHandle(out_wr); }
        if !err_wr.is_null() { CloseHandle(err_wr); }
        if let Some(tok) = token_opt { CloseHandle(tok); }

        if let Some(err) = spawn_error {
            if !out_rd.is_null() { CloseHandle(out_rd); }
            if !err_rd.is_null() { CloseHandle(err_rd); }
            return RunasOutput {
                stdout: Vec::new(),
                stderr: format!("runas: CreateProcess failed: error {}\n", err).into_bytes(),
                exit_code: 1,
            };
        }

        if args.detach {
            let pid = pi.dwProcessId;
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            let mut obj = json!({
                "detached": true,
                "pid": pid,
            });
            if let Some(ref lp) = args.log_path {
                if let Some(m) = obj.as_object_mut() {
                    m.insert("log".to_string(), Value::String(lp.clone()));
                }
            }
            return RunasOutput {
                stdout: format!("{}\n", obj).into_bytes(),
                stderr: Vec::new(),
                exit_code: 0,
            };
        }

        let read_all = |h: HANDLE| -> Vec<u8> {
            let mut data = Vec::new();
            let mut buf = [0u8; 16384];
            let mut got: u32 = 0;
            while ReadFile(
                h,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut got,
                std::ptr::null_mut(),
            ) != 0
                && got > 0
            {
                data.extend_from_slice(&buf[..got as usize]);
            }
            CloseHandle(h);
            data
        };

        let out_raw = out_rd as usize;
        let err_raw = err_rd as usize;
        let t_out = std::thread::spawn(move || read_all(out_raw as HANDLE));
        let t_err = std::thread::spawn(move || read_all(err_raw as HANDLE));

        WaitForSingleObject(pi.hProcess, INFINITE);
        let mut exit_code: u32 = 1;
        GetExitCodeProcess(pi.hProcess, &mut exit_code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);

        let stdout = t_out.join().unwrap_or_default();
        let stderr = t_err.join().unwrap_or_default();
        RunasOutput {
            stdout,
            stderr,
            exit_code,
        }
    }
}

#[cfg(windows)]
pub(in crate::platform) fn desktop_launch_win(
    explicit_sid: Option<u32>,
    expect_user: Option<&str>,
    program: &str,
    prog_args: &[String],
) -> Result<(u32, u32, String), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ALL_ACCESS,
    };
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
        PROCESS_INFORMATION, STARTUPINFOW,
    };

    let sessions = list_sessions()?;
    let target_sid = match explicit_sid {
        Some(0) => return Err("Session 0 is rejected for --desktop-launch".to_string()),
        Some(sid) => sid,
        None => {
            if let Some(exp) = expect_user {
                let matches_exp = |d: &str, u: &str| {
                    u.eq_ignore_ascii_case(exp) || format!("{}\\{}", d, u).eq_ignore_ascii_case(exp)
                };
                sessions
                    .iter()
                    .find(|s| matches_exp(&s.domain, &s.username) && s.state == "Active")
                    .or_else(|| sessions.iter().find(|s| matches_exp(&s.domain, &s.username)))
                    .map(|s| s.session_id)
                    .ok_or_else(|| format!("no logged-on session found for expected user '{}'", exp))?
            } else {
                let c = unsafe { WTSGetActiveConsoleSessionId() };
                if c != 0 && c != 0xFFFF_FFFF && sessions.iter().any(|s| s.session_id == c && s.state == "Active") {
                    c
                } else {
                    sessions
                        .iter()
                        .find(|s| s.state == "Active")
                        .or_else(|| if c != 0 && c != 0xFFFF_FFFF { sessions.iter().find(|s| s.session_id == c) } else { None })
                        .or_else(|| sessions.first())
                        .map(|s| s.session_id)
                        .ok_or_else(|| "no active desktop session available".to_string())?
                }
            }
        }
    };

    let sinfo = sessions
        .iter()
        .find(|s| s.session_id == target_sid)
        .ok_or_else(|| format!("session {} has no logged-on user", target_sid))?;

    if let Some(exp) = expect_user {
        let full = format!("{}\\{}", sinfo.domain, sinfo.username);
        if !sinfo.username.eq_ignore_ascii_case(exp) && !full.eq_ignore_ascii_case(exp) {
            return Err(format!(
                "session {} belongs to '{}', not expected user '{}'",
                target_sid, full, exp
            ));
        }
    }

    let mut cmdline = quote_cmd_arg(program);
    for a in prog_args {
        cmdline.push(' ');
        cmdline.push_str(&quote_cmd_arg(a));
    }
    let mut cmd_w = to_wide(&cmdline);
    let mut desktop_w = to_wide(r"winsta0\default");

    unsafe {
        let mut raw_tok: HANDLE = std::ptr::null_mut();
        if WTSQueryUserToken(target_sid, &mut raw_tok) == 0 {
            return Err(format!(
                "WTSQueryUserToken({}) failed: error {}",
                target_sid,
                GetLastError()
            ));
        }
        let mut primary: HANDLE = std::ptr::null_mut();
        if DuplicateTokenEx(
            raw_tok,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        ) == 0
        {
            let err = GetLastError();
            CloseHandle(raw_tok);
            return Err(format!("DuplicateTokenEx failed: error {}", err));
        }
        CloseHandle(raw_tok);

        let mut env_block: *mut core::ffi::c_void = std::ptr::null_mut();
        let _ = CreateEnvironmentBlock(&mut env_block, primary, 0);

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop_w.as_mut_ptr();

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut flags = CREATE_NEW_PROCESS_GROUP;
        if !env_block.is_null() {
            flags |= CREATE_UNICODE_ENVIRONMENT;
        }
        let ok = CreateProcessAsUserW(
            primary,
            std::ptr::null(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            env_block,
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if !env_block.is_null() {
            DestroyEnvironmentBlock(env_block);
        }
        CloseHandle(primary);

        if ok == 0 {
            return Err(format!(
                "CreateProcessAsUserW failed: error {}",
                GetLastError()
            ));
        }
        let pid = pi.dwProcessId;
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        let owner = if sinfo.domain.is_empty() {
            sinfo.username.clone()
        } else {
            format!("{}\\{}", sinfo.domain, sinfo.username)
        };
        Ok((pid, target_sid, owner))
    }
}



#[cfg(windows)]
pub(in crate::platform) fn extract_os_cmdline_tail(skip_tokens: usize) -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCommandLineW() -> *const u16;
    }
    let raw = unsafe { wide_ptr_to_string(GetCommandLineW()) };
    let mut rest = raw.trim_start();
    for _ in 0..skip_tokens {
        if rest.is_empty() {
            return Some(String::new());
        }
        let mut i = 0usize;
        let mut in_quotes = false;
        while i < rest.len() {
            let ch = rest[i..].chars().next().unwrap();
            if ch == '"' {
                in_quotes = !in_quotes;
                i += ch.len_utf8();
            } else if !in_quotes && matches!(ch, ' ' | '\t') {
                break;
            } else {
                i += ch.len_utf8();
            }
        }
        rest = rest[i..].trim_start();
    }
    Some(rest.to_string())
}


#[cfg(windows)]
unsafe fn parse_env_block_wide(ptr: *const core::ffi::c_void) -> Vec<(String, String)> {
    use std::os::windows::ffi::OsStringExt;
    if ptr.is_null() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let mut p = ptr as *const u16;
    while *p != 0 {
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        let s = std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len))
            .to_string_lossy()
            .into_owned();
        if let Some(eq) = s.get(1..).and_then(|sub| sub.find('=').map(|idx| idx + 1)) {
            entries.push((s[..eq].to_string(), s[eq + 1..].to_string()));
        }
        p = p.add(len + 1);
    }
    entries
}

#[cfg(windows)]
fn build_merged_unicode_env_block(
    base_entries: Vec<(String, String)>,
    extra: &std::collections::HashMap<String, String>,
    unset: &std::collections::HashSet<String>,
) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut merged: Vec<(String, String)> = base_entries;
    let live_p = crate::platform::sysinfo::live_path();
    let upsert = |list: &mut Vec<(String, String)>, key: &str, val: String| {
        if let Some(existing) = list.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            existing.1 = val;
        } else {
            list.push((key.to_string(), val));
        }
    };
    if !live_p.is_empty() {
        if let Some((_, cur_p)) = merged.iter().find(|(k, _)| k.eq_ignore_ascii_case("Path")) {
            let mut combined = cur_p.clone();
            for seg in live_p.split(';') {
                let s = seg.trim();
                if !s.is_empty() && !combined.split(';').any(|x| x.trim().eq_ignore_ascii_case(s)) {
                    if !combined.ends_with(';') && !combined.is_empty() {
                        combined.push(';');
                    }
                    combined.push_str(s);
                }
            }
            upsert(&mut merged, "Path", combined);
        } else {
            upsert(&mut merged, "Path", live_p);
        }
    }
    merged.retain(|(k, _)| !unset.iter().any(|key| key.eq_ignore_ascii_case(k)));
    for (k, v) in extra {
        upsert(&mut merged, k, v.clone());
    }
    merged.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let mut wide: Vec<u16> = Vec::new();
    for (k, v) in merged {
        let entry = format!("{}={}", k, v);
        wide.extend(std::ffi::OsStr::new(&entry).encode_wide());
        wide.push(0);
    }
    wide.push(0);
    wide
}

#[cfg(windows)]
pub fn run_native_proc(spec: &NativeProcSpec) -> Result<NativeProcOutput, String> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetHandleInformation, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT,
        ERROR_BROKEN_PIPE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CreateProcessW, GetExitCodeProcess, TerminateProcess,
        WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
        CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
        STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let cwd = spec
        .cwd
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(r"C:\")));
    let exe_resolved = resolve_executable_for_proc(&spec.file, &cwd, proc_search_path(spec));
    let mut cmdline = quote_cmd_arg(&exe_resolved);
    for a in &spec.args {
        cmdline.push(' ');
        cmdline.push_str(&quote_cmd_arg(a));
    }
    if let Some(raw) = &spec.raw_tail {
        cmdline.push(' ');
        cmdline.push_str(raw);
    }
    let mut cmd_w = to_wide(&cmdline);
    let cwd_w = to_wide(&cwd.to_string_lossy());

    let runas_args = RunasArgs {
        admin: spec.elevated,
        in_session: spec.in_session,
        detach: spec.bg,
        active: spec.active,
        session_id: spec.session,
        user: spec.user.clone(),
        ..Default::default()
    };
    let token_opt = resolve_target_token(&runas_args)?;
    if let Some(tok) = token_opt {
        if let Err(e) = prepare_token_session(tok, spec.in_session) {
            unsafe { CloseHandle(tok); }
            return Err(e);
        }
    }

    unsafe {
        let base_env_entries: Vec<(String, String)> = if let Some(tok) = token_opt {
            let mut raw_blk: *mut core::ffi::c_void = std::ptr::null_mut();
            if CreateEnvironmentBlock(&mut raw_blk, tok, 0) == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(tok);
                return Err(format!("proc: could not load target user environment: {}", err));
            }
            let entries = parse_env_block_wide(raw_blk);
            DestroyEnvironmentBlock(raw_blk);
            entries
        } else {
            std::env::vars().collect()
        };
        let mut unicode_env = build_merged_unicode_env_block(base_env_entries, &spec.env, &spec.env_unset);

        let mut sa_inherit = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };

        let nul_w = to_wide("NUL");
        let mut in_rd: HANDLE = INVALID_HANDLE_VALUE;
        let mut in_wr: HANDLE = std::ptr::null_mut();
        if spec.bg || spec.stdin_bytes.is_empty() {
            in_rd = CreateFileW(
                nul_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &mut sa_inherit,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
        } else {
            if CreatePipe(&mut in_rd, &mut in_wr, &mut sa_inherit, 0) == 0 {
                if let Some(tok) = token_opt {
                    CloseHandle(tok);
                }
                return Err(format!("proc: CreatePipe(stdin) failed: error {}", GetLastError()));
            }
            SetHandleInformation(in_wr, HANDLE_FLAG_INHERIT, 0);
        }

        if in_rd == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            if let Some(tok) = token_opt { CloseHandle(tok); }
            return Err(format!("proc: cannot open NUL for stdin: {}", err));
        }
        let mut out_rd: HANDLE = std::ptr::null_mut();
        let mut out_wr: HANDLE = std::ptr::null_mut();
        let mut err_rd: HANDLE = std::ptr::null_mut();
        let mut err_wr: HANDLE = std::ptr::null_mut();
        let mut bg_out_h: HANDLE = INVALID_HANDLE_VALUE;
        let mut bg_err_h: HANDLE = INVALID_HANDLE_VALUE;

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.wShowWindow = 0;
        si.hStdInput = in_rd;

        let mut desktop_w = if spec.in_session {
            to_wide(r"winsta0\default")
        } else {
            Vec::new()
        };
        if !desktop_w.is_empty() {
            si.lpDesktop = desktop_w.as_mut_ptr();
        }

        let open_append = |target: &str, option: &str, sa: &mut SECURITY_ATTRIBUTES| -> Result<HANDLE, String> {
            let tw = to_wide(target);
            let h = CreateFileW(
                tw.as_ptr(),
                FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                sa,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if h == INVALID_HANDLE_VALUE {
                Err(format!("proc: cannot open {} '{}': error {}", option, target, GetLastError()))
            } else {
                Ok(h)
            }
        };

        if spec.bg {
            let out_target = spec
                .stdout_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "NUL".to_string());
            bg_out_h = match open_append(&out_target, "stdoutPath", &mut sa_inherit) {
                Ok(h) => h,
                Err(e) => {
                    if in_rd != INVALID_HANDLE_VALUE && !in_rd.is_null() { CloseHandle(in_rd); }
                    if let Some(tok) = token_opt { CloseHandle(tok); }
                    return Err(e);
                }
            };
            if let Some(ref ep) = spec.stderr_path {
                let err_str = ep.to_string_lossy().into_owned();
                if err_str.eq_ignore_ascii_case(&out_target) {
                    si.hStdOutput = bg_out_h;
                    si.hStdError = bg_out_h;
                } else {
                    bg_err_h = match open_append(&err_str, "stderrPath", &mut sa_inherit) {
                        Ok(h) => h,
                        Err(e) => {
                            CloseHandle(bg_out_h);
                            if in_rd != INVALID_HANDLE_VALUE && !in_rd.is_null() { CloseHandle(in_rd); }
                            if let Some(tok) = token_opt { CloseHandle(tok); }
                            return Err(e);
                        }
                    };
                    si.hStdOutput = bg_out_h;
                    si.hStdError = bg_err_h;
                }
            } else {
                si.hStdOutput = bg_out_h;
                si.hStdError = bg_out_h;
            }
        } else {
            if CreatePipe(&mut out_rd, &mut out_wr, &mut sa_inherit, 0) == 0
                || CreatePipe(&mut err_rd, &mut err_wr, &mut sa_inherit, 0) == 0
            {
                let err = GetLastError();
                if !out_rd.is_null() { CloseHandle(out_rd); }
                if !out_wr.is_null() { CloseHandle(out_wr); }
                if !err_rd.is_null() { CloseHandle(err_rd); }
                if !err_wr.is_null() { CloseHandle(err_wr); }
                if in_rd != INVALID_HANDLE_VALUE && !in_rd.is_null() { CloseHandle(in_rd); }
                if !in_wr.is_null() { CloseHandle(in_wr); }
                if let Some(tok) = token_opt { CloseHandle(tok); }
                return Err(format!("proc: CreatePipe failed: error {}", err));
            }
            SetHandleInformation(out_rd, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(err_rd, HANDLE_FLAG_INHERIT, 0);
            si.hStdOutput = out_wr;
            si.hStdError = err_wr;
        }

        let mut flags: u32 = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
        if spec.bg {
            flags |= CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB;
        }

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let env_ptr = unicode_env.as_mut_ptr() as *mut core::ffi::c_void;
        let mut spawn_once = |fl: u32, pi_out: &mut PROCESS_INFORMATION| -> i32 {
            if let Some(tok) = token_opt {
                CreateProcessAsUserW(
                    tok,
                    std::ptr::null(),
                    cmd_w.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    fl,
                    env_ptr,
                    cwd_w.as_ptr(),
                    &si,
                    pi_out,
                )
            } else {
                CreateProcessW(
                    std::ptr::null(),
                    cmd_w.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    fl,
                    env_ptr,
                    cwd_w.as_ptr(),
                    &si,
                    pi_out,
                )
            }
        };

        let mut ok = spawn_once(flags, &mut pi);
        if ok == 0 && (flags & CREATE_BREAKAWAY_FROM_JOB) != 0 {
            ok = spawn_once(flags & !CREATE_BREAKAWAY_FROM_JOB, &mut pi);
        }

        let spawn_error = (ok == 0).then(|| std::io::Error::last_os_error());
        if in_rd != INVALID_HANDLE_VALUE && !in_rd.is_null() { CloseHandle(in_rd); }
        if bg_out_h != INVALID_HANDLE_VALUE { CloseHandle(bg_out_h); }
        if bg_err_h != INVALID_HANDLE_VALUE { CloseHandle(bg_err_h); }
        if !out_wr.is_null() { CloseHandle(out_wr); }
        if !err_wr.is_null() { CloseHandle(err_wr); }
        if let Some(tok) = token_opt { CloseHandle(tok); }

        if let Some(err) = spawn_error {
            if !in_wr.is_null() { CloseHandle(in_wr); }
            if !out_rd.is_null() { CloseHandle(out_rd); }
            if !err_rd.is_null() { CloseHandle(err_rd); }
            return Err(format!("proc: CreateProcess failed for '{}': error {}", exe_resolved, err));
        }

        let pid = pi.dwProcessId;
        if spec.bg {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            return Ok(NativeProcOutput { pid, detached: true, ..Default::default() });
        }

        if !in_wr.is_null() {
            let in_raw = in_wr as usize;
            let payload = spec.stdin_bytes.clone();
            std::thread::spawn(move || {
                let h = in_raw as HANDLE;
                let mut offset = 0usize;
                while offset < payload.len() {
                    let mut written: u32 = 0;
                    let chunk = &payload[offset..];
                    let to_write = chunk.len().min(65536) as u32;
                    if WriteFile(h, chunk.as_ptr(), to_write, &mut written, std::ptr::null_mut()) == 0
                        || written == 0
                    {
                        break;
                    }
                    offset += written as usize;
                }
                CloseHandle(h);
            });
        }

        let read_all = |h: HANDLE| -> Result<Vec<u8>, String> {
            use std::io::Read;
            use std::os::windows::io::FromRawHandle;
            let mut file = std::fs::File::from_raw_handle(h);
            let mut bytes = Vec::new();
            match file.read_to_end(&mut bytes) {
                Ok(_) => Ok(bytes),
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(bytes),
                Err(e) => Err(e.to_string()),
            }
        };

        let out_raw = out_rd as usize;
        let err_raw = err_rd as usize;
        let t_out = std::thread::spawn(move || read_all(out_raw as HANDLE));
        let t_err = std::thread::spawn(move || read_all(err_raw as HANDLE));

        let wait_ms = spec.timeout_ms.map(|m| m.min(u32::MAX as u64 - 1) as u32).unwrap_or(INFINITE);
        let waited = WaitForSingleObject(pi.hProcess, wait_ms);
        let timed_out = waited == WAIT_TIMEOUT;
        let exit_status = (|| {
            if timed_out {
                if TerminateProcess(pi.hProcess, 124) == 0
                    && WaitForSingleObject(pi.hProcess, 0) != WAIT_OBJECT_0
                {
                    return Err(format!("proc: cannot terminate timed-out process: {}", std::io::Error::last_os_error()));
                }
                if WaitForSingleObject(pi.hProcess, INFINITE) != WAIT_OBJECT_0 {
                    return Err(format!("proc: wait after termination: {}", std::io::Error::last_os_error()));
                }
            } else if waited != WAIT_OBJECT_0 {
                return Err(format!("proc: wait failed: {}", std::io::Error::last_os_error()));
            }
            let mut code = 0;
            if GetExitCodeProcess(pi.hProcess, &mut code) == 0 {
                return Err(format!("proc: cannot read exit code: {}", std::io::Error::last_os_error()));
            }
            Ok(code)
        })();
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);

        let exit_code = exit_status?;
        let stdout = t_out.join().expect("stdout reader").map_err(|e| format!("proc: read stdout: {}", e))?;
        let stderr = t_err.join().expect("stderr reader").map_err(|e| format!("proc: read stderr: {}", e))?;
        write_proc_output(spec, &stdout, &stderr)?;
        let exit_code = if timed_out { 124 } else { exit_code as i32 };
        Ok(NativeProcOutput { pid, detached: false, timed_out, exit_code, stdout, stderr })
    }
}


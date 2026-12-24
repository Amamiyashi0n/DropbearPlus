//! Windows SCM service lifecycle, hot-upgrade, startup diagnostics, and migration.

pub mod hot_upgrade;
#[cfg(any(windows, test))]
pub(crate) mod install_cleanup;
#[cfg(any(windows, test))]
pub(crate) mod reinstall;
#[cfg(windows)]
pub mod startup;
#[cfg(windows)]
mod ssh_migration;

#[cfg(windows)]
pub use ssh_migration::check_port22;

#[cfg(windows)]
mod scm {
    use super::{install_cleanup, reinstall, ssh_migration, startup};
    use crate::account::{self, AccountStore};
    use crate::service::{
        build_service_binary_path, build_uninstall_cmd, classify_create_error,
        classify_delete_poll_error, classify_delete_poll_open, default_install_dir,
        ensure_cli_shims_in_dir, installed_filename, migrate_data_files_strict,
        paths_equivalent, prompt_text_for_state, publish_executable, purge_known_data_files,
        read_yes_confirmation, refresh_installed_cli, rollback_files,
        sanitize_all_codex_configs_on_host, sibling_stage_path, CLI_SHIM_CMDS, CLI_SHIM_EXES,
        DEFAULT_SERVICE_NAME, INSTALLED_MARKER_FILE, InstallOptions, KNOWN_DATA_FILES,
        ScmPollOutcome, ServiceInstallState, UNINSTALL_SCRIPT_FILE,
    };
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RegistrationState {
        Intact,
        DeletePending,
        Deleted,
        ReplacedByOther,
    }
    use tokio::sync::oneshot;
    use windows_sys::Win32::Foundation::{
        CloseHandle, FreeLibrary, GetLastError, LocalFree, BOOL, ERROR_ACCESS_DENIED,
        ERROR_INVALID_PARAMETER, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
        ERROR_SERVICE_EXISTS, ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, HANDLE,
        INVALID_HANDLE_VALUE, NO_ERROR, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        AllocateAndInitializeSid, CheckTokenMembership, FreeSid, SetFileSecurityW,
        DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_NT_AUTHORITY,
    };
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
        OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatus,
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        StartServiceW, QUERY_SERVICE_CONFIGW, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
        SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
        SERVICE_AUTO_START, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
        SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL, SERVICE_QUERY_CONFIG, SERVICE_RUNNING,
        SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED,
        SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB,
        CREATE_NO_WINDOW, INFINITE,
    };

    const SECURITY_BUILTIN_DOMAIN_RID: u32 = 32;
    const DOMAIN_ALIAS_RID_ADMINS: u32 = 544;
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SW_SHOWNORMAL: i32 = 1;
    const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: *mut core::ffi::c_void,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: *mut core::ffi::c_void,
        lp_id_list: *mut core::ffi::c_void,
        lp_class: *const u16,
        hkey_class: *mut core::ffi::c_void,
        dw_hot_key: u32,
        h_icon_or_monitor: *mut core::ffi::c_void,
        h_process: HANDLE,
    }

    struct ServiceConfig {
        service_name: String,
        bind_addr: String,
        port: u16,
        data_dir: Option<PathBuf>,
    }

    static ELEVATED_CONSOLE_FINISHED: OnceLock<()> = OnceLock::new();

    pub(super) fn elevated_console_finished() -> bool {
        ELEVATED_CONSOLE_FINISHED.get().is_some()
    }

    static SVC_CFG: OnceLock<ServiceConfig> = OnceLock::new();
    static STATUS_HANDLE: Mutex<isize> = Mutex::new(0);
    static SHUTDOWN_TX: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

    pub(super) fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn is_interactive_console() -> bool {
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut mode: u32 = 0;
            GetConsoleMode(h, &mut mode) != 0
        }
    }

    pub fn is_current_process_admin() -> bool {
        unsafe {
            let authority = SECURITY_NT_AUTHORITY;
            let mut admin_sid: PSID = std::ptr::null_mut();
            if AllocateAndInitializeSid(
                &authority,
                2,
                SECURITY_BUILTIN_DOMAIN_RID,
                DOMAIN_ALIAS_RID_ADMINS,
                0,
                0,
                0,
                0,
                0,
                0,
                &mut admin_sid,
            ) == 0
            {
                return false;
            }
            let mut is_member: BOOL = 0;
            let ok = CheckTokenMembership(std::ptr::null_mut(), admin_sid, &mut is_member);
            FreeSid(admin_sid);
            ok != 0 && is_member != 0
        }
    }

    /// Apply the supplied DACL to installed state.
    fn apply_sddl_dacl(path: &Path, sddl: &str) -> Result<(), String> {
        let sddl_w = to_wide(sddl);
        let path_w = to_wide(&path.to_string_lossy());
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(format!(
                    "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: error {}",
                    GetLastError()
                ));
            }
            let ok = SetFileSecurityW(path_w.as_ptr(), DACL_SECURITY_INFORMATION, sd);
            let err = GetLastError();
            LocalFree(sd);
            if ok == 0 {
                return Err(format!(
                    "SetFileSecurityW('{}') failed: error {}",
                    path.display(),
                    err
                ));
            }
        }
        Ok(())
    }

    fn secure_installed_data_dir(dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("failed to create {}: {}", dir.display(), e))?;
        apply_sddl_dacl(dir, "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
    }

    fn secure_installed_data_file(file: &Path) -> Result<(), String> {
        if !file.is_file() {
            return Ok(());
        }
        apply_sddl_dacl(file, "D:P(A;;FA;;;SY)(A;;FA;;;BA)")
    }

    fn quote_win_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for c in arg.chars() {
            if c == '\\' {
                backslashes += 1;
            } else if c == '"' {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            } else {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }

    /// Dynamically invoke `shell32.dll!ShellExecuteExW("runas")` so DropbearPlus gains
    /// zero static DLL dependency on `shell32.dll` (safe on minimal WinPE / Server Core).
    fn request_uac_elevation(relaunch_args: &[String]) -> Result<(), String> {
        type ShellExecuteExFn = unsafe extern "system" fn(*mut ShellExecuteInfoW) -> BOOL;
        let exe = std::env::current_exe()
            .map_err(|e| format!("failed to resolve current_exe: {}", e))?;
        let params: String = relaunch_args
            .iter()
            .map(|a| quote_win_arg(a))
            .collect::<Vec<_>>()
            .join(" ");

        let dll_w = to_wide("shell32.dll");
        let verb_w = to_wide("runas");
        let file_w = to_wide(&exe.to_string_lossy());
        let params_w = to_wide(&params);

        unsafe {
            let hmod = LoadLibraryW(dll_w.as_ptr());
            if hmod.is_null() {
                return Err(
                    "Administrator privileges are required (run in an elevated console)".to_string(),
                );
            }
            let proc = GetProcAddress(hmod, b"ShellExecuteExW\0".as_ptr());
            let Some(proc_ptr) = proc else {
                FreeLibrary(hmod);
                return Err(
                    "Administrator privileges are required (ShellExecuteExW unavailable)"
                        .to_string(),
                );
            };
            let shell_exec: ShellExecuteExFn = std::mem::transmute(proc_ptr);
            let mut sei: ShellExecuteInfoW = std::mem::zeroed();
            sei.cb_size = std::mem::size_of::<ShellExecuteInfoW>() as u32;
            sei.f_mask = SEE_MASK_NOCLOSEPROCESS;
            sei.lp_verb = verb_w.as_ptr();
            sei.lp_file = file_w.as_ptr();
            sei.lp_parameters = params_w.as_ptr();
            sei.n_show = SW_SHOWNORMAL;

            let ok = shell_exec(&mut sei);
            if ok == 0 {
                let err = GetLastError();
                FreeLibrary(hmod);
                return Err(format!(
                    "Administrator request failed or was cancelled: Windows error {}",
                    err
                ));
            }
            let mut exit_code: u32 = 1;
            if !sei.h_process.is_null() {
                let _ = WaitForSingleObject(sei.h_process, INFINITE);
                let _ = GetExitCodeProcess(sei.h_process, &mut exit_code);
                CloseHandle(sei.h_process);
            }
            FreeLibrary(hmod);
            if exit_code == 0 {
                Ok(())
            } else {
                Err(format!(
                    "Elevated installer exited with code {}",
                    exit_code
                ))
            }
        }
    }

    pub(super) fn query_service_command(svc: SC_HANDLE) -> Option<String> {
        unsafe {
            let mut needed: u32 = 0;
            let _ = QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let cfg_ptr = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
            if QueryServiceConfigW(svc, cfg_ptr, needed, &mut needed) == 0 {
                return None;
            }
            let bin_ptr = (*cfg_ptr).lpBinaryPathName;
            if bin_ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *bin_ptr.add(len) != 0 {
                len += 1;
            }
            let raw = String::from_utf16_lossy(std::slice::from_raw_parts(bin_ptr, len));
            Some(raw)
        }
    }

    pub(super) fn service_exe(raw: &str) -> Option<PathBuf> {
        let trimmed = raw.trim();
        let exe = if let Some(after_q) = trimmed.strip_prefix('"') {
            after_q.split('"').next()?
        } else {
            trimmed.split_whitespace().next()?
        };
        (!exe.is_empty()).then(|| PathBuf::from(exe))
    }

    pub fn inspect_existing_service_state(service_name: &str) -> ServiceInstallState {
        let Ok(cur_exe) = std::env::current_exe() else {
            return ServiceInstallState::NotInstalled;
        };
        let exe_name = cur_exe
            .file_name()
            .and_then(|n| n.to_str())
            .map(installed_filename)
            .unwrap_or("dropbear-plus-windows-x64.exe");
        let install_dir = default_install_dir();
        let installed_exe = install_dir.join(exe_name);
        let marker_ok = install_dir.join(INSTALLED_MARKER_FILE).is_file();

        let name_w = to_wide(service_name);
        let svc_exe = unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
            if scm.is_null() {
                return ServiceInstallState::NotInstalled;
            }
            let svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_QUERY_CONFIG);
            CloseServiceHandle(scm);
            if svc.is_null() {
                return ServiceInstallState::NotInstalled;
            }
            let p = query_service_command(svc).as_deref().and_then(service_exe);
            CloseServiceHandle(svc);
            p
        };

        let Some(svc_exe) = svc_exe else {
            return ServiceInstallState::ReplacingOther;
        };

        let current_match = paths_equivalent(&svc_exe, &cur_exe);
        let installed_match = paths_equivalent(&svc_exe, &installed_exe);
        let valid_install = installed_match && marker_ok;

        if current_match && valid_install && paths_equivalent(&cur_exe, &installed_exe) {
            ServiceInstallState::ManagedCurrent
        } else if current_match {
            ServiceInstallState::MigratingCurrent
        } else if valid_install {
            ServiceInstallState::ReinstallingManaged
        } else {
            ServiceInstallState::ReplacingOther
        }
    }

    pub(super) fn stop_service_for_replacement(svc: SC_HANDLE, service_name: &str) -> Result<(), String> {
        unsafe {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            if QueryServiceStatus(svc, &mut st) == 0 {
                return Err(format!(
                    "Could not query status of service '{}': error {}",
                    service_name,
                    GetLastError()
                ));
            }
            if st.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            if std::env::var("SSH_CONNECTION")
                .map(|v| !v.is_empty())
                .unwrap_or(false)
            {
                return Err(
                    "Run the replacement from a local Windows console; stopping the SSH service would end this command."
                        .to_string(),
                );
            }
            if st.dwCurrentState != SERVICE_STOP_PENDING
                && ControlService(svc, SERVICE_CONTROL_STOP, &mut st) == 0
                && GetLastError() != ERROR_SERVICE_NOT_ACTIVE
            {
                return Err(format!(
                    "Could not stop the existing {} service: error {}",
                    service_name,
                    GetLastError()
                ));
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                if QueryServiceStatus(svc, &mut st) == 0 {
                    return Err(format!(
                        "Could not query status while stopping '{}': error {}",
                        service_name,
                        GetLastError()
                    ));
                }
                if st.dwCurrentState == SERVICE_STOPPED {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(format!(
                "The existing {} service did not stop within 30 seconds.",
                service_name
            ))
        }
    }

    pub fn ensure_uninstall_script_if_installed(service_name: &str) {
        let Ok(cur_exe) = std::env::current_exe() else {
            return;
        };
        let Some(dir) = cur_exe.parent() else {
            return;
        };
        if !dir.join(INSTALLED_MARKER_FILE).is_file() {
            return;
        }
        let script_path = dir.join(UNINSTALL_SCRIPT_FILE);
        if !script_path.is_file() {
            if let Some(fname) = cur_exe.file_name().and_then(|n| n.to_str()) {
                let _ = fs::write(&script_path, build_uninstall_cmd(fname, service_name));
            }
        }
    }

    fn remove_installed_file(path: &Path, restart_required: &mut bool) -> Result<(), String> {
        if !path.exists() {
            return Ok(());
        }
        if path.is_dir() {
            return Err(format!("expected file, found directory: {}", path.display()));
        }
        if fs::remove_file(path).is_ok() {
            return Ok(());
        }
        let w = to_wide(&path.to_string_lossy());
        if unsafe { MoveFileExW(w.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) } != 0 {
            *restart_required = true;
            return Ok(());
        }
        Err(format!(
            "failed to remove or schedule removal of {}: error {}",
            path.display(),
            unsafe { GetLastError() }
        ))
    }

    fn clean_portable_data(source_exe: &Path, portable_data: &Path, installed_data: &Path) {
        if paths_equivalent(portable_data, installed_data) {
            return;
        }
        let Some(src_parent) = source_exe.parent() else {
            return;
        };
        let expected_portable = src_parent.join("dropbear-plus-data");
        if !paths_equivalent(portable_data, &expected_portable) {
            return;
        }
        for name in KNOWN_DATA_FILES {
            let p = portable_data.join(name);
            if p.is_file() {
                if let Err(e) = fs::remove_file(&p) {
                    eprintln!("Installed, but could not remove portable {}: {}", p.display(), e);
                    return;
                }
            }
        }
        if portable_data.is_dir() && fs::remove_dir(portable_data).is_err() {
            eprintln!(
                "Installed; portable data directory is not empty: {}",
                portable_data.display()
            );
        }
    }

    /// Spawn the newly installed EXE with `--cleanup-portable <pid> <source_exe> <portable_data>`
    /// so it waits for this portable process to exit and deletes the portable EXE & known data files.
    fn launch_portable_cleanup(
        installed_exe: &Path,
        source_exe: &Path,
        portable_data: &Path,
    ) -> bool {
        let Some(work_dir) = installed_exe.parent() else {
            return false;
        };
        let pid_str = std::process::id().to_string();
        let mut cmd = std::process::Command::new(installed_exe);
        cmd.arg("--cleanup-portable")
            .arg(&pid_str)
            .arg(source_exe)
            .arg(portable_data)
            .current_dir(work_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);

        match cmd.spawn() {
            Ok(_) => {
                println!(
                    "Portable cleanup will finish after this process exits: {}",
                    source_exe.display()
                );
                true
            }
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                let mut fallback = std::process::Command::new(installed_exe);
                fallback
                    .arg("--cleanup-portable")
                    .arg(&pid_str)
                    .arg(source_exe)
                    .arg(portable_data)
                    .current_dir(work_dir)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW);
                if fallback.spawn().is_ok() {
                    println!(
                        "Portable cleanup will finish after this process exits: {}",
                        source_exe.display()
                    );
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        }
    }

    pub fn run_cleanup_portable(args: &[String]) -> i32 {
        if args.len() != 3 {
            return 1;
        }
        let Ok(parent_pid) = args[0].parse::<u32>() else {
            return 1;
        };
        if parent_pid == 0 {
            return 1;
        }
        let source_exe = PathBuf::from(&args[1]);
        let requested_data = PathBuf::from(&args[2]);

        let Ok(current) = std::env::current_exe() else {
            return 1;
        };
        let install_dir = default_install_dir();
        let Some(cur_name) = current.file_name().and_then(|n| n.to_str()) else {
            return 1;
        };
        let installed_exe = install_dir.join(cur_name);
        if !paths_equivalent(&current, &installed_exe) {
            return 1;
        }
        if !install_dir.join(INSTALLED_MARKER_FILE).is_file() {
            return 1;
        }
        if paths_equivalent(&source_exe, &current) {
            return 1;
        }
        let Some(src_name) = source_exe.file_name().and_then(|n| n.to_str()) else {
            return 1;
        };
        if !installed_filename(src_name).eq_ignore_ascii_case(cur_name) {
            return 1;
        }
        let Some(src_dir) = source_exe.parent() else {
            return 1;
        };
        let expected_data = src_dir.join("dropbear-plus-data");
        let Some(installed_data) = account::installed_data_path() else {
            return 1;
        };
        if !paths_equivalent(&expected_data, &requested_data)
            || paths_equivalent(&requested_data, &installed_data)
        {
            return 1;
        }

        unsafe {
            let parent = OpenProcess(SYNCHRONIZE_ACCESS, 0, parent_pid);
            if !parent.is_null() {
                let waited = WaitForSingleObject(parent, 60_000);
                CloseHandle(parent);
                if waited != WAIT_OBJECT_0 {
                    return 1;
                }
            } else if GetLastError() != ERROR_INVALID_PARAMETER {
                return 1;
            }
        }

        clean_portable_data(&source_exe, &requested_data, &installed_data);
        for _ in 0..40 {
            if !source_exe.exists() || fs::remove_file(&source_exe).is_ok() {
                let _ = fs::remove_dir(src_dir);
                return 0;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        1
    }

    fn log_service_event(data_dir: Option<&Path>, msg: &str) {
        let dir = data_dir
            .map(|p| p.to_path_buf())
            .or_else(account::installed_data_path)
            .unwrap_or_else(std::env::temp_dir);
        let _ = fs::create_dir_all(&dir);
        let log_path = dir.join("service.log");
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(f, "{}", msg);
        }
    }

    fn set_status(state: u32, exit_code: u32, wait_hint: u32) {
        let h = *STATUS_HANDLE.lock().unwrap() as SERVICE_STATUS_HANDLE;
        if h.is_null() {
            return;
        }
        let controls = if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        };
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls,
            dwWin32ExitCode: exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint,
        };
        unsafe {
            SetServiceStatus(h, &status);
        }
    }

    unsafe extern "system" fn ctrl_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut core::ffi::c_void,
        _context: *mut core::ffi::c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                set_status(SERVICE_STOP_PENDING, NO_ERROR, 5000);
                if let Some(tx) = SHUTDOWN_TX.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                NO_ERROR
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR,
            _ => NO_ERROR,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let cfg = match SVC_CFG.get() {
            Some(c) => c,
            None => return,
        };
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let _ = std::env::set_current_dir(dir);
            }
        }
        let name_w = to_wide(&cfg.service_name);
        let h = RegisterServiceCtrlHandlerExW(
            name_w.as_ptr(),
            Some(ctrl_handler),
            std::ptr::null_mut(),
        );
        if h.is_null() {
            return;
        }
        *STATUS_HANDLE.lock().unwrap() = h as isize;
        set_status(SERVICE_START_PENDING, NO_ERROR, 30000);
        log_service_event(cfg.data_dir.as_deref(), &format!(
            "[startup] {} PID {} loading account for {}:{}", crate::agent::SERVER_VERSION,
            std::process::id(), cfg.bind_addr, cfg.port));

        let (tx, rx) = oneshot::channel::<()>();
        *SHUTDOWN_TX.lock().unwrap() = Some(tx);

        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                log_service_event(
                    cfg.data_dir.as_deref(),
                    &format!("service runtime build failed: {}", e),
                );
                set_status(SERVICE_STOPPED, 1, 0);
                return;
            }
        };

        let accounts = match AccountStore::new(cfg.data_dir.clone()) {
            Ok(a) => a,
            Err(e) => {
                log_service_event(
                    cfg.data_dir.as_deref(),
                    &format!("service AccountStore init failed: {}", e),
                );
                set_status(SERVICE_STOPPED, 1, 0);
                return;
            }
        };
        if let Err(e) = accounts.load_account() {
            log_service_event(
                Some(&accounts.data_dir),
                &format!(
                    "service requires an existing account.conf ({}); run interactive setup or --set-account first",
                    e
                ),
            );
            set_status(SERVICE_STOPPED, 1, 0);
            return;
        }

        log_service_event(Some(&accounts.data_dir), "[startup] Preparing host key, listener and worker");
        let res = rt.block_on(crate::hot_upgrade::run_service_supervisor(
            &cfg.service_name,
            &cfg.bind_addr,
            cfg.port,
            accounts,
            |worker| {
                log_service_event(cfg.data_dir.as_deref(), &format!(
                    "[ready] {}:{} supervisor PID {} worker PID {worker}",
                    cfg.bind_addr, cfg.port, std::process::id()));
                set_status(SERVICE_RUNNING, NO_ERROR, 0);
            },
            async {
                let _ = rx.await;
            },
        ));
        if let Err(ref e) = res {
            log_service_event(
                cfg.data_dir.as_deref(),
                &format!("service exited with error: {}", e),
            );
        }
        let exit_code = if res.is_ok() { NO_ERROR } else { 1 };
        set_status(SERVICE_STOPPED, exit_code, 0);
    }

    pub fn run_service(
        service_name: &str,
        bind_addr: &str,
        port: u16,
        data_dir: Option<PathBuf>,
    ) -> Result<(), String> {
        let _ = SVC_CFG.set(ServiceConfig {
            service_name: service_name.to_string(),
            bind_addr: bind_addr.to_string(),
            port,
            data_dir,
        });
        let mut name_w = to_wide(service_name);
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name_w.as_mut_ptr(),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: std::ptr::null_mut(),
                lpServiceProc: None,
            },
        ];
        unsafe {
            if StartServiceCtrlDispatcherW(table.as_ptr()) == 0 {
                return Err(format!(
                    "StartServiceCtrlDispatcherW failed: error {}",
                    GetLastError()
                ));
            }
        }
        Ok(())
    }

    pub(super) struct ServiceHandle(pub(super) SC_HANDLE);

    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            unsafe { CloseServiceHandle(self.0); }
        }
    }

    fn create_managed_service_waiting(
        scm: SC_HANDLE,
        name: &[u16],
        command: &[u16],
        timeout: Duration,
    ) -> Result<ServiceHandle, (u32, String)> {
        let disp = to_wide(SERVICE_DISPLAY_NAME);
        let deadline = Instant::now() + timeout;
        loop {
            unsafe {
                let svc = CreateServiceW(
                    scm, name.as_ptr(), disp.as_ptr(), SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
                    command.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null(),
                    std::ptr::null(), std::ptr::null(),
                );
                if !svc.is_null() {
                    return Ok(ServiceHandle(svc));
                }
                let err = GetLastError();
                match classify_create_error(err) {
                    Ok(ScmPollOutcome::Retry) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    Ok(ScmPollOutcome::Retry) => {
                        return Err((
                            err,
                            "Service still marked for deletion. Close Services and retry.".into(),
                        ));
                    }
                    Ok(ScmPollOutcome::Conflict) => {
                        return Err((
                            err,
                            "Another service acquired the service name during reinstall".into(),
                        ));
                    }
                    Ok(ScmPollOutcome::Done) | Err(_) => {
                        return Err((err, format!("CreateServiceW failed: error {err}")));
                    }
                }
            }
        }
    }

    // DeleteService only marks the registration. SCM releases the name
    // asynchronously after the last handle closes, and OpenServiceW may still
    // open that marked-for-delete registration during the grace window.
    fn delete_registration(
        scm: SC_HANDLE,
        name: &[u16],
        svc: ServiceHandle,
        expected_command: &str,
    ) -> Result<(), (u32, String)> {
        unsafe {
            let ok = DeleteService(svc.0);
            let del_err = if ok == 0 { GetLastError() } else { NO_ERROR };
            if ok == 0 && del_err != ERROR_SERVICE_MARKED_FOR_DELETE {
                return Err((del_err, format!("DeleteService failed: error {del_err}")));
            }
            drop(svc);
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let pending = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_CONFIG);
                let outcome = if pending.is_null() {
                    let err = GetLastError();
                    classify_delete_poll_error(err)
                        .map_err(|e| (e, format!("Could not check service deletion: error {e}")))?
                } else {
                    let observed = query_service_command(pending);
                    CloseServiceHandle(pending);
                    classify_delete_poll_open(observed.as_deref(), expected_command)
                };
                match outcome {
                    ScmPollOutcome::Done => return Ok(()),
                    ScmPollOutcome::Conflict => {
                        return Err((
                            ERROR_SERVICE_EXISTS,
                            "Another service acquired the service name during reinstall".into(),
                        ));
                    }
                    ScmPollOutcome::Retry => {
                        if Instant::now() >= deadline {
                            return Err((
                                ERROR_SERVICE_MARKED_FOR_DELETE,
                                "Service still marked for deletion. Close Services and retry."
                                    .into(),
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(150));
                    }
                }
            }
        }
    }

    pub(super) fn start_registered(svc: SC_HANDLE) -> Result<(), String> {
        unsafe {
            if StartServiceW(svc, 0, std::ptr::null()) == 0 {
                let err = GetLastError();
                if err != ERROR_SERVICE_ALREADY_RUNNING {
                    return Err(format!("StartServiceW failed: error {err}"));
                }
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let mut status: SERVICE_STATUS = std::mem::zeroed();
                if QueryServiceStatus(svc, &mut status) == 0 {
                    return Err(format!("QueryServiceStatus failed: error {}", GetLastError()));
                }
                match status.dwCurrentState {
                    SERVICE_RUNNING => return Ok(()),
                    SERVICE_START_PENDING if Instant::now() < deadline =>
                        std::thread::sleep(Duration::from_millis(150)),
                    state => return Err(format!("Service did not start (state {state}, error {})", status.dwWin32ExitCode)),
                }
            }
        }
    }

    pub fn install_service(
        opts: &InstallOptions,
        source_data_dir: &Path,
        already_confirmed: bool,
    ) -> Result<(), String> {
        if !is_current_process_admin() {
            if opts.elevated_relaunch {
                return Err(
                    "Administrator rights are required to install the automatic Windows service."
                        .to_string(),
                );
            }
            let mut relaunch = vec!["--install-autostart-elevated".to_string()];
            if opts.service_name != DEFAULT_SERVICE_NAME {
                relaunch.push("--service-name".to_string());
                relaunch.push(opts.service_name.clone());
            }
            if opts.port != 22 {
                relaunch.push("--port".to_string());
                relaunch.push(opts.port.to_string());
            }
            if opts.bind_addr != "0.0.0.0" && !opts.bind_addr.is_empty() {
                relaunch.push("--bind".to_string());
                relaunch.push(opts.bind_addr.clone());
            }
            if let Some(ref d) = opts.data_dir {
                relaunch.push("--data-dir".to_string());
                relaunch.push(d.to_string_lossy().into_owned());
            }
            if startup::active() {
                relaunch.push("--startup-console".into());
                startup::note("Requesting administrator privileges. Continue in the elevated console...");
            }
            let result = request_uac_elevation(&relaunch);
            if startup::active() && result.is_ok() {
                let _ = ELEVATED_CONSOLE_FINISHED.set(());
            }
            return result;
        }

        let state = inspect_existing_service_state(&opts.service_name);
        if !already_confirmed
            && is_interactive_console()
            && matches!(
                state,
                ServiceInstallState::ReinstallingManaged | ServiceInstallState::ReplacingOther
            )
        {
            let prompt = prompt_text_for_state(state, &opts.service_name);
            if !read_yes_confirmation(&prompt)? {
                return Err("Installation cancelled by user.".to_string());
            }
        }

        let current_exe = std::env::current_exe()
            .map_err(|e| format!("failed to resolve current_exe: {}", e))?;
        let exe_name = current_exe
            .file_name()
            .and_then(|n| n.to_str())
            .map(installed_filename)
            .unwrap_or("dropbear-plus-windows-x64.exe")
            .to_string();

        let install_dir = default_install_dir();
        let installed_exe = install_dir.join(&exe_name);
        let target_data_dir = opts
            .data_dir
            .clone()
            .or_else(account::installed_data_path)
            .unwrap_or_else(|| source_data_dir.to_path_buf());

        startup::note(format_args!("Service state: {state:?}. Install path: {}", installed_exe.display()));
        startup::note(format_args!("Service data: {}. Service log: {}", target_data_dir.display(), target_data_dir.join("service.log").display()));
        startup::note(format_args!("Checking listener on {}:{}...", opts.bind_addr, opts.port));
        let migration = ssh_migration::prepare(opts)?;
        let reinstall = state == ServiceInstallState::ReinstallingManaged;
        if reinstall && !install_cleanup::managed(&install_dir).map_err(|e| e.to_string())? {
            return Err("Missing managed installation marker".into());
        }
        startup::note("Preparing SSH account, host key and directory permissions...");
        secure_installed_data_dir(&target_data_dir)?;
        let mut identity = reinstall::Replacement::for_install(
            state, opts, source_data_dir, &target_data_dir,
        )?;
        let stale_identity = state == ServiceInstallState::NotInstalled && identity.is_some();
        if identity.is_some()
            && matches!(
                state,
                ServiceInstallState::NotInstalled
                    | ServiceInstallState::ReplacingOther
                    | ServiceInstallState::MigratingCurrent
            )
        {
            startup::note("Found SSH data from a previous installation. Replacing with the validated portable account and keys with rollback protection.");
        }
        if reinstall && identity.is_none() {
            // An explicit --data-dir is the chosen service store, never a
            // directory to erase or a reason to fall back to ProgramData.
            if opts.data_dir.is_none() {
                return Err("Use a portable copy with a separate SSH account to reinstall.".into());
            }
            let store = AccountStore::new(Some(target_data_dir.clone()))?;
            store.load_account()?;
            store.load_or_create_hostkey()?;
        }
        let created_data_files = if identity.is_none() {
            migrate_data_files_strict(source_data_dir, &target_data_dir)?
        } else {
            Vec::new()
        };

        let name_w = to_wide(&opts.service_name);
        let disp_w = to_wide(SERVICE_DISPLAY_NAME);
        let backup_exe = install_dir.join(format!("{}.install-backup-{}", exe_name, std::process::id()));
        let mut backed_up_exe = false;
        let mut copied_exe = false;
        let marker_path = install_dir.join(INSTALLED_MARKER_FILE);
        let had_marker = marker_path.is_file();

        let mut previous = None;
        let mut reg_state = RegistrationState::Intact;
        let mut was_running = false;
        startup::note("Opening Windows Service Control Manager...");
        let scm_result: Result<(), String> = (|| unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS);
            if scm.is_null() {
                return Err(format!(
                    "OpenSCManagerW failed: error {} (run as Administrator)",
                    GetLastError()
                ));
            }

            let manager = ServiceHandle(scm);
            let handle = OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS);
            let mut existing = if handle.is_null() {
                let err = GetLastError();
                if err != ERROR_SERVICE_DOES_NOT_EXIST || reinstall {
                    return Err(format!("Could not open {}: error {err}", opts.service_name));
                }
                None
            } else {
                let service = ServiceHandle(handle);
                if stale_identity {
                    return Err("A service registration appeared during installation. SSH data was not replaced. Retry installation.".into());
                }
                if reinstall {
                    let command = query_service_command(handle).ok_or("Cannot read installed service command")?;
                    if !service_exe(&command).is_some_and(|path| paths_equivalent(&path, &installed_exe)) {
                        return Err("Service path changed during reinstall".into());
                    }
                    let mut status: SERVICE_STATUS = std::mem::zeroed();
                    if QueryServiceStatus(handle, &mut status) == 0 {
                        return Err("Cannot read installed service status".into());
                    }
                    was_running = status.dwCurrentState == SERVICE_RUNNING;
                    previous = Some(command);
                }
                startup::note(format_args!("Stopping previous service {}...", opts.service_name));
                stop_service_for_replacement(handle, &opts.service_name)?;
                Some(service)
            };

            if let Some(tx) = identity.as_mut() {
                tx.apply().map_err(|e| format!("Could not install new SSH identity: {e}"))?;
            }
            for name in ["account.conf", "hostkey_ed25519_openssh", "authorized_keys"] {
                secure_installed_data_file(&target_data_dir.join(name))?;
            }
            fs::create_dir_all(&install_dir).map_err(|e| format!("Create install directory: {e}"))?;

            startup::note("Installing the executable and uninstall script...");
            let prepare_files = (|| -> io::Result<()> {
                if !paths_equivalent(&current_exe, &installed_exe) {
                    let stage = sibling_stage_path(&installed_exe);
                    let result = (|| {
                        fs::copy(&current_exe, &stage)?;
                        match fs::rename(&installed_exe, &backup_exe) {
                            Ok(()) => backed_up_exe = true,
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => return Err(e),
                        }
                        fs::rename(&stage, &installed_exe)?;
                        copied_exe = true;
                        Ok(())
                    })();
                    if result.is_err() {
                        let _ = fs::remove_file(&stage);
                    }
                    result?;
                }

                // The marker is also the worker's proof that this is a managed install.
                if !had_marker {
                    fs::write(&marker_path, b"installed\n")?;
                }
                fs::write(
                    install_dir.join(UNINSTALL_SCRIPT_FILE),
                    build_uninstall_cmd(&exe_name, &opts.service_name),
                )
            })();
            prepare_files.map_err(|e| format!("Prepare {}: {e}", install_dir.display()))?;
            if reinstall {
                let old_svc = existing.take().ok_or("Missing old service")?;
                let ok = DeleteService(old_svc.0);
                let del_err = if ok == 0 { GetLastError() } else { NO_ERROR };
                if ok == 0 && del_err != ERROR_SERVICE_MARKED_FOR_DELETE {
                    return Err(format!("DeleteService failed: error {del_err}"));
                }
                reg_state = RegistrationState::DeletePending;
                drop(old_svc);
            }
            let command_str = build_service_binary_path(&installed_exe, opts);
            let command = to_wide(&command_str);
            startup::note(format_args!("Registering automatic service {}...", opts.service_name));
            let new_registration = existing.is_none();
            let svc = if let Some(service) = existing {
                if ChangeServiceConfigW(
                    service.0, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
                    command.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null(),
                    std::ptr::null(), std::ptr::null(), disp_w.as_ptr(),
                ) == 0 {
                    return Err(format!("ChangeServiceConfigW failed: error {}", GetLastError()));
                }
                service
            } else {
                match create_managed_service_waiting(
                    manager.0,
                    &name_w,
                    &command,
                    Duration::from_secs(15),
                ) {
                    Ok(service) => {
                        if reinstall {
                            reg_state = RegistrationState::Deleted;
                        }
                        service
                    }
                    Err((err, msg)) => {
                        if reinstall && err == ERROR_SERVICE_EXISTS {
                            reg_state = RegistrationState::ReplacedByOther;
                        }
                        return Err(msg);
                    }
                }
            };
            startup::note("Starting service. Waiting for TCP bind and SSH worker...");
            let log_offset = fs::metadata(target_data_dir.join("service.log")).map_or(0, |m| m.len());
            let started = match &migration {
                Some(plan) => plan.start(manager.0, svc.0, &opts.service_name),
                None => start_registered(svc.0),
            };
            if startup::active() {
                startup::show_service_log(&target_data_dir, log_offset);
            }
            if let Err(e) = started {
                startup::note(format_args!("Service startup failed: {e}. Rolling back..."));
                if new_registration {
                    if let Err(stop_err) = stop_service_for_replacement(svc.0, &opts.service_name) {
                        if reinstall {
                            reg_state = RegistrationState::ReplacedByOther;
                        }
                        return Err(format!("{e}. Cleanup stop failed: {stop_err}"));
                    }
                    match delete_registration(manager.0, &name_w, svc, &command_str) {
                        Ok(()) => {
                            if reinstall {
                                reg_state = RegistrationState::Deleted;
                            }
                        }
                        Err((err, msg)) => {
                            if reinstall {
                                reg_state = if err == ERROR_SERVICE_EXISTS {
                                    RegistrationState::ReplacedByOther
                                } else {
                                    RegistrationState::DeletePending
                                };
                            }
                            return Err(format!("{e}. Cleanup failed: {msg}"));
                        }
                    }
                }
                return Err(e);
            }
            Ok(())
        })();

        if let Err(e) = scm_result {
            if copied_exe {
                fs::remove_file(&installed_exe)
                    .map_err(|err| format!("{e}. Failed to remove replacement executable: {err}"))?;
            }
            if backed_up_exe {
                fs::rename(&backup_exe, &installed_exe)
                    .map_err(|err| format!("{e}. Failed to restore {}: {err}", backup_exe.display()))?;
            }
            if !had_marker {
                let _ = fs::remove_file(&marker_path);
            }
            rollback_files(&created_data_files);
            if let Some(tx) = identity.as_mut() {
                tx.rollback().map_err(|err| format!("{e}. SSH rollback failed: {err}"))?;
            }
            if let Some(old) = previous {
                let restore = (|| unsafe {
                    let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS);
                    if scm.is_null() {
                        return Err(format!("OpenSCManagerW failed: {}", GetLastError()));
                    }
                    let manager = ServiceHandle(scm);
                    let old_svc = match reg_state {
                        RegistrationState::Intact => {
                            let handle = OpenServiceW(manager.0, name_w.as_ptr(), SERVICE_ALL_ACCESS);
                            if handle.is_null() {
                                let err = GetLastError();
                                if err == ERROR_SERVICE_DOES_NOT_EXIST {
                                    create_managed_service_waiting(
                                        manager.0,
                                        &name_w,
                                        &to_wide(&old),
                                        Duration::from_secs(15),
                                    )
                                    .map_err(|(_, msg)| msg)?
                                } else {
                                    return Err(format!("OpenServiceW failed: {err}"));
                                }
                            } else {
                                ServiceHandle(handle)
                            }
                        }
                        RegistrationState::Deleted => create_managed_service_waiting(
                            manager.0,
                            &name_w,
                            &to_wide(&old),
                            Duration::from_secs(15),
                        )
                        .map_err(|(_, msg)| msg)?,
                        RegistrationState::DeletePending => {
                            let pending = OpenServiceW(manager.0, name_w.as_ptr(), SERVICE_QUERY_CONFIG);
                            if pending.is_null() {
                                let err = GetLastError();
                                match classify_delete_poll_error(err) {
                                    Ok(ScmPollOutcome::Done | ScmPollOutcome::Retry) => {
                                        create_managed_service_waiting(
                                            manager.0,
                                            &name_w,
                                            &to_wide(&old),
                                            Duration::from_secs(5),
                                        )
                                        .map_err(|(_, msg)| msg)?
                                    }
                                    Ok(ScmPollOutcome::Conflict) | Err(_) => {
                                        return Err(format!("OpenServiceW failed: {err}"));
                                    }
                                }
                            } else {
                                let observed = query_service_command(pending);
                                CloseServiceHandle(pending);
                                return match classify_delete_poll_open(observed.as_deref(), &old) {
                                    ScmPollOutcome::Conflict => {
                                        Err("Another service holds the service name; left untouched.".into())
                                    }
                                    ScmPollOutcome::Retry | ScmPollOutcome::Done => Err(
                                        "Previous service is still marked for deletion; close Services and retry."
                                            .into(),
                                    ),
                                };
                            }
                        }
                        RegistrationState::ReplacedByOther => {
                            return Err("Existing replacement service was left untouched.".into());
                        }
                    };
                    if was_running {
                        start_registered(old_svc.0)?;
                    }
                    Ok(())
                })();
                if let Err(err) = restore {
                    return Err(format!("{e}. Previous service recovery failed: {err}"));
                }
            }
            return Err(e);
        }

        if let Some(tx) = identity {
            tx.commit().map_err(|e| format!("Service started but SSH backup cleanup failed: {e}"))?;
        }
        if backed_up_exe {
            let _ = fs::remove_file(&backup_exe);
        }

        startup::note("Service is running. Refreshing CLI, embedded CUA and MCP configuration...");
        let cleanup = refresh_installed_cli(&installed_exe)
            .map_err(|e| format!("Service installed, but CLI refresh or cleanup failed: {e}"))?;
        println!("Embedded CUA MCP: {}", install_dir.join("cua-mcp.exe").display());
        println!("Install cleanup: {}", serde_json::json!(cleanup));
        let configs = sanitize_all_codex_configs_on_host();
        if configs.iter().any(|entry| entry.get("error").is_some()) {
            return Err(format!("Service installed, but Codex config cleanup failed: {}", serde_json::Value::Array(configs)));
        }

        println!("Installed executable: {}", installed_exe.display());
        println!("Service data dir    : {}", target_data_dir.display());
        println!(
            "Uninstall script    : {}",
            install_dir.join(UNINSTALL_SCRIPT_FILE).display()
        );

        // 6. Clean up the portable copy after the installer exits
        if !paths_equivalent(&current_exe, &installed_exe) {
            if !launch_portable_cleanup(&installed_exe, &current_exe, source_data_dir) {
                clean_portable_data(&current_exe, source_data_dir, &target_data_dir);
                let src_w = to_wide(&current_exe.to_string_lossy());
                if unsafe {
                    MoveFileExW(src_w.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT)
                } != 0
                {
                    println!(
                        "Portable EXE scheduled for removal at next restart: {}",
                        current_exe.display()
                    );
                } else {
                    eprintln!("Installed, but the portable EXE must be removed manually.");
                }
            }
        }

        Ok(())
    }

    pub fn uninstall_service(
        service_name: &str,
        purge_data: bool,
        explicit_data_dir: Option<&Path>,
    ) -> Result<(), String> {
        if std::env::var("SSH_CONNECTION")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
        {
            return Err(
                "Run uninstall from a local Windows console; stopping SSH would end this command."
                    .to_string(),
            );
        }
        if !is_current_process_admin() {
            let mut relaunch = vec!["--uninstall".to_string()];
            if service_name != DEFAULT_SERVICE_NAME {
                relaunch.push("--service-name".to_string());
                relaunch.push(service_name.to_string());
            }
            if purge_data {
                relaunch.push("--purge-data".to_string());
            }
            if let Some(d) = explicit_data_dir {
                relaunch.push("--data-dir".to_string());
                relaunch.push(d.to_string_lossy().into_owned());
            }
            return request_uac_elevation(&relaunch);
        }

        let name_w = to_wide(service_name);
        unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS);
            if scm.is_null() {
                return Err(format!(
                    "OpenSCManagerW failed: error {} (run as Administrator)",
                    GetLastError()
                ));
            }
            let svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS);
            if !svc.is_null() {
                if let Err(e) = stop_service_for_replacement(svc, service_name) {
                    CloseServiceHandle(svc);
                    CloseServiceHandle(scm);
                    return Err(e);
                }
                let ok = DeleteService(svc);
                let err = GetLastError();
                CloseServiceHandle(svc);
                CloseServiceHandle(scm);
                if ok == 0 && err != ERROR_SERVICE_MARKED_FOR_DELETE {
                    return Err(format!("DeleteService failed: error {}", err));
                }
            } else {
                let err = GetLastError();
                CloseServiceHandle(scm);
                if err != ERROR_SERVICE_DOES_NOT_EXIST {
                    return Err(format!(
                        "OpenServiceW('{}') failed: error {}",
                        service_name, err
                    ));
                }
            }
        }

        let target_data_dir = explicit_data_dir
            .map(|p| p.to_path_buf())
            .or_else(account::installed_data_path);
        let mut purge_failed = false;
        if purge_data {
            if let Some(ref dir) = target_data_dir {
                if let Err(e) = purge_known_data_files(dir) {
                    eprintln!(
                        "Installed data could not be fully deleted ({}); continuing program removal.",
                        e
                    );
                    purge_failed = true;
                }
            }
        }

        let install_dir = default_install_dir();
        let mut restart_required = false;
        for name in [
            UNINSTALL_SCRIPT_FILE,
            "wsl-bridge.exe",
            "dropbear-plus-windows-x64.exe",
            "dropbear-plus-windows-x86.exe",
                "dropbear-win-x64.exe",
                "dropbear-win-x86.exe",
                "dropbear-win.installed",
            INSTALLED_MARKER_FILE,
        ].into_iter().chain(CLI_SHIM_EXES.iter().copied()).chain(CLI_SHIM_CMDS.iter().map(|(name, _)| *name)) {
            let p = install_dir.join(name);
            let _ = remove_installed_file(&p, &mut restart_required);
        }
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(dir) = cur_exe.parent() {
                if paths_equivalent(dir, &install_dir) {
                    let _ = remove_installed_file(&cur_exe, &mut restart_required);
                }
            }
        }
        if install_dir.is_dir() && fs::remove_dir(&install_dir).is_err() {
            let dir_w = to_wide(&install_dir.to_string_lossy());
            if unsafe {
                MoveFileExW(dir_w.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT)
            } != 0
            {
                restart_required = true;
            }
        }

        let data_desc = target_data_dir
            .as_ref()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        println!(
            "{} uninstalled. Data {}: {}",
            service_name,
            if purge_data {
                if purge_failed {
                    "partly removed"
                } else {
                    "removed"
                }
            } else {
                "preserved"
            },
            data_desc
        );
        if restart_required {
            println!("Restart Windows to finish removing in-use files.");
        }

        if purge_failed {
            Err("Installed data could not be fully removed".to_string())
        } else {
            Ok(())
        }
    }
}

#[cfg(windows)]
pub use scm::{
    ensure_uninstall_script_if_installed, inspect_existing_service_state, install_service,
    is_current_process_admin, is_interactive_console, run_cleanup_portable, run_service,
    uninstall_service,
};

//! Local installer handover from an independently registered OpenSSH server.
use super::install_cleanup;
use super::scm::{
    query_service_command, service_exe, start_registered, stop_service_for_replacement, to_wide,
    ServiceHandle,
};
use super::startup;
use crate::hot_upgrade;
use crate::service::port22::{self, Plan};
use crate::service::{default_install_dir, paths_equivalent, InstallOptions};
use std::net::IpAddr;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_CHANGE_CONFIG,
    SERVICE_DISABLED, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_STATUS_PROCESS, SERVICE_WIN32_OWN_PROCESS,
};

fn pid(svc: SC_HANDLE) -> Result<Option<u32>, String> {
    let mut info: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0;
    unsafe {
        if QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            (&mut info as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of_val(&info) as u32,
            &mut needed,
        ) == 0
        {
            return Err(format!(
                "Cannot verify listener service: {}",
                GetLastError()
            ));
        }
    }
    Ok((info.dwCurrentState == SERVICE_RUNNING
        && info.dwServiceType == SERVICE_WIN32_OWN_PROCESS
        && info.dwProcessId != 0)
        .then_some(info.dwProcessId))
}

fn open(scm: SC_HANDLE, name: &str, access: u32) -> Option<ServiceHandle> {
    let h = unsafe { OpenServiceW(scm, to_wide(name).as_ptr(), access) };
    (!h.is_null()).then(|| ServiceHandle(h))
}

fn verified_sshd(svc: SC_HANDLE) -> Option<u32> {
    let command = query_service_command(svc)?;
    let path = service_exe(&command)?;
    if !path.file_name()?.to_str()?.eq_ignore_ascii_case("sshd.exe") {
        return None;
    }
    pid(svc).ok().flatten()
}

fn inspect(bind: IpAddr, name: &str) -> Result<Plan, String> {
    let owners = port22::owners(bind)?;
    if owners.is_empty() {
        return Ok(Plan::Free);
    }
    let raw = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if raw.is_null() {
        return Err("Could not inspect Windows services".into());
    }
    let manager = ServiceHandle(raw);
    let access = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS;
    let current = open(manager.0, name, access).and_then(|s| {
        let exe = service_exe(&query_service_command(s.0)?)?;
        let dir = default_install_dir();
        let installed = install_cleanup::managed(&dir).ok()?
            && exe.parent().is_some_and(|p| paths_equivalent(p, &dir))
            && [
                "dropbear-plus-windows-x64.exe",
                "dropbear-plus-windows-x86.exe",
                "dropbear-win-x64.exe",
                "dropbear-win-x86.exe",
            ]
                .iter()
                .any(|n| {
                    exe.file_name()
                        .is_some_and(|file| file.to_string_lossy().eq_ignore_ascii_case(n))
                });
        if installed || paths_equivalent(&exe, &std::env::current_exe().ok()?) {
            pid(s.0).ok().flatten()
        } else {
            None
        }
    });
    let sshd = open(manager.0, "sshd", access).and_then(|s| verified_sshd(s.0));
    port22::classify(&owners, current, sshd)
}

pub fn check_port22(address: &str, name: &str) -> Result<(), String> {
    let bind = parse_bind(address)?;
    match inspect(bind, name)? {
        Plan::Free => println!("{bind}:22 has no matching listener."),
        Plan::Existing => println!("{bind}:22 belongs to {name}."),
        Plan::OpenSsh(id) => println!("{bind}:22 belongs to OpenSSH (sshd, PID {id})."),
        Plan::Occupied(pids) => println!("{bind}:22 is occupied by PID(s) {pids:?}."),
    }
    Ok(())
}

fn parse_bind(address: &str) -> Result<IpAddr, String> {
    address
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| "Use a numeric --bind address to inspect TCP 22".into())
}

fn is_sshd_among(pids: &[u32]) -> bool {
    let raw = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if raw.is_null() {
        return false;
    }
    let manager = ServiceHandle(raw);
    let access = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS;
    open(manager.0, "sshd", access)
        .and_then(|s| verified_sshd(s.0))
        .is_some_and(|sshd_pid| pids.contains(&sshd_pid))
}

pub(super) struct Migration {
    bind: IpAddr,
    disable_sshd: bool,
}

pub(super) fn prepare(opts: &InstallOptions) -> Result<Option<Migration>, String> {
    if opts.port != 22 {
        return Ok(None);
    }
    if opts.service_name.eq_ignore_ascii_case("sshd") {
        return Err("Use a distinct service name for DropbearPlus; sshd must retain its original registration.".into());
    }
    let Ok(bind) = parse_bind(&opts.bind_addr) else {
        if let Err(e) = std::net::TcpListener::bind((opts.bind_addr.as_str(), 22)) {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                let killed = port22::force_free_bind(&opts.bind_addr, &[])?;
                startup::note(format_args!(
                    "TCP 22 on {} was occupied; force-killed PID(s) {killed:?}.",
                    opts.bind_addr
                ));
            } else {
                return Err(format!("Cannot bind TCP 22: {e}"));
            }
        }
        return Ok(None);
    };
    match inspect(bind, &opts.service_name)? {
        Plan::Free | Plan::Existing => Ok(None),
        Plan::OpenSsh(id) => {
            startup::note(format_args!(
                "TCP 22 on {bind} is occupied by OpenSSH (sshd, PID {id}); will force-kill and disable sshd."
            ));
            Ok(Some(Migration {
                bind,
                disable_sshd: true,
            }))
        }
        Plan::Occupied(pids) => {
            let disable_sshd = is_sshd_among(&pids);
            startup::note(format_args!(
                "TCP 22 on {bind} is occupied by PID(s) {pids:?}; will force-kill occupying process(es)."
            ));
            Ok(Some(Migration { bind, disable_sshd }))
        }
    }
}

impl Migration {
    pub(super) fn start(
        &self,
        scm: SC_HANDLE,
        replacement: SC_HANDLE,
        name: &str,
    ) -> Result<(), String> {
        if self.disable_sshd {
            if let Some(sshd) = open(scm, "sshd", SERVICE_CHANGE_CONFIG) {
                disable_service(sshd.0)?;
            }
        }
        let killed = port22::force_free_ip(self.bind, &[])?;
        if !killed.is_empty() {
            startup::note(format_args!(
                "Force-killed PID(s) {killed:?} occupying {}:22.",
                self.bind
            ));
        }
        let result = start_registered(replacement)
            .and_then(|_| self.wait_for_listener(replacement, name));
        if let Err(error) = result {
            let stopped = stop_service_for_replacement(replacement, name);
            return Err(format!(
                "{error}. DropbearPlus stop: {stopped:?}."
            ));
        }
        if self.disable_sshd {
            println!(
                "TCP 22 acquired (force-killed PID(s) {killed:?}; sshd disabled; {name} is set to Automatic)."
            );
        } else {
            println!(
                "TCP 22 acquired (force-killed PID(s) {killed:?}; {name} is set to Automatic)."
            );
        }
        Ok(())
    }

    fn wait_for_listener(&self, replacement: SC_HANDLE, name: &str) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let owner = pid(replacement)?.ok_or("DropbearPlus stopped during startup")?;
            if port22::owners(self.bind)? == [owner] {
                // SCM reports RUNNING before the supervisor starts its first SSH worker.
                if let Some(status) = hot_upgrade::cli_hot_status(name)
                    .ok()
                    .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                {
                    if status["supervisor_pid"] == owner
                        && status["port"] == 22
                        && status["active_worker"]["pid"]
                            .as_u64()
                            .is_some_and(|pid| pid != 0)
                    {
                        return Ok(());
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err("DropbearPlus did not acquire TCP 22 with a ready worker".into());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

fn disable_service(svc: SC_HANDLE) -> Result<(), String> {
    unsafe {
        if ChangeServiceConfigW(
            svc,
            SERVICE_NO_CHANGE,
            SERVICE_DISABLED,
            SERVICE_NO_CHANGE,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        ) == 0
        {
            return Err(format!(
                "Could not disable sshd startup: {}",
                GetLastError()
            ));
        }
    }
    Ok(())
}

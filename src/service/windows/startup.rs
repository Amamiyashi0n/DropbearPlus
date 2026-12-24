//! Interactive Windows launcher. No console waits or progress on protocol/CLI paths.
use super::scm as win_scm;
use crate::service::{self, InstallOptions, ServiceInstallState};
use crate::{account::AccountStore, agent, hot_upgrade};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Trace {
    start: Instant,
    file: Mutex<Option<File>>,
}
static TRACE: OnceLock<Trace> = OnceLock::new();

pub(super) fn active() -> bool {
    TRACE.get().is_some()
}

pub(super) fn note(message: impl std::fmt::Display) {
    let Some(trace) = TRACE.get() else { return };
    let line = format!("[+{:7.2}s] {message}", trace.start.elapsed().as_secs_f64());
    let _ = writeln!(io::stdout(), "{line}");
    if let Ok(mut file) = trace.file.lock() {
        if let Some(f) = file.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn new_log(kind: &str) -> io::Result<(PathBuf, File)> {
    let path = std::env::temp_dir().join(format!(
        "DropbearPlus-{kind}-{}-{:08x}.log",
        std::process::id(),
        rand::random::<u32>()
    ));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)?;
    Ok((path, file))
}

fn pause() {
    let _ = writeln!(
        io::stdout(),
        "\nPress Enter or close this window to dismiss the diagnostics."
    );
    let _ = io::stdin().read_line(&mut String::new());
}

pub fn run(opts: &InstallOptions, install: bool) -> i32 {
    let log = new_log("startup");
    let file = match log {
        Ok((path, file)) => {
            println!("Startup log: {}", path.display());
            Some(file)
        }
        Err(e) => {
            eprintln!("Cannot create startup log: {e}");
            None
        }
    };
    let _ = TRACE.set(Trace {
        start: Instant::now(),
        file: Mutex::new(file),
    });
    std::panic::set_hook(Box::new(|info| {
        note(format_args!("[PANIC] {info}"));
        pause();
    }));
    note(format_args!(
        "{} / {} / PID {} / administrator={}",
        agent::SERVER_VERSION,
        std::env::consts::ARCH,
        std::process::id(),
        win_scm::is_current_process_admin()
    ));
    let code = match launch(opts, install) {
        Ok(()) => 0,
        Err(err) => {
            note(format_args!("[ERROR] {err}"));
            1
        }
    };
    if !win_scm::elevated_console_finished() {
        pause();
    }
    code
}

fn launch(opts: &InstallOptions, install: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate executable: {e}"))?;
    note(format_args!("Executable: {}", exe.display()));
    note(format_args!(
        "Target: {} on {}:{}",
        opts.service_name, opts.bind_addr, opts.port
    ));
    if !install
        && win_scm::inspect_existing_service_state(&opts.service_name)
            == ServiceInstallState::ManagedCurrent
    {
        note("Checking the installed service. No second listener will be started.");
        if let Some(dir) = crate::account::installed_data_path() {
            note(format_args!(
                "Default service log: {}",
                dir.join("service.log").display()
            ));
        }
        let status = hot_upgrade::cli_hot_status(&opts.service_name)?;
        note(status);
        note("[OK] The Windows service runs independently of this window.");
        return Ok(());
    }
    note("Resolving SSH data directory...");
    let accounts = AccountStore::new(opts.data_dir.clone())?;
    note(format_args!(
        "Account configuration: {}",
        accounts.account_path().display()
    ));
    if let Err(e) = accounts.load_account() {
        note(format_args!("SSH setup required: {e}"));
        accounts.prompt_first_run_setup()?;
    }
    accounts.load_account()?;
    note("SSH account configuration validated.");
    if install {
        service::install_service(opts, &accounts.data_dir, false)?;
    } else if !service::prompt_register_autostart_if_interactive(opts, &accounts.data_dir)? {
        if !service::read_yes_confirmation(
            "Run a portable SSH server in the background until stopped or signed out (no autostart)? [y/N] ")? {
            note("Cancelled. No portable server started.");
            return Ok(());
        }
        return portable(&exe, opts, &accounts.data_dir);
    }
    note(format_args!(
        "[OK] Service {} started on {}:{}. Closing this window will not stop it.",
        opts.service_name, opts.bind_addr, opts.port
    ));
    Ok(())
}

fn portable(exe: &Path, opts: &InstallOptions, data: &Path) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let (path, log) =
        new_log("portable").map_err(|e| format!("Cannot create portable log: {e}"))?;
    note(format_args!("Portable server log: {}", path.display()));
    note("Starting portable SSH server and waiting for the listener...");
    let mut child = Command::new(exe)
        .arg("--data-dir")
        .arg(data)
        .arg("--bind")
        .arg(&opts.bind_addr)
        .arg("--port")
        .arg(opts.port.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| format!("Could not launch {}: {e}", exe.display()))?;
    let id = child.id();
    note(format_args!(
        "Portable PID {id}. To stop it, run: Stop-Process -Id {id}"
    ));
    let mut reader = File::open(&path)
        .map_err(|e| format!("Cannot open {}: {e}", path.display()))?
        .take(65536);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut bytes = Vec::new();
    loop {
        let status = child.try_wait().map_err(|e| e.to_string())?;
        reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let output = String::from_utf8_lossy(&bytes);
        if let Some(status) = status {
            return Err(format!(
                "Portable server exited ({status}): {}",
                output.trim()
            ));
        }
        if output
            .lines()
            .any(|l| l.starts_with(&format!("[{}] listening on ", agent::SERVER_VERSION)))
        {
            note(output.trim());
            note("[OK] Portable SSH server ready. Closing this window will not stop it.");
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "PID {id} has not confirmed startup. See {}. {}",
                path.display(),
                output.trim()
            ));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

// Never replay previous launches, unrelated maintenance output, or the user's input.
pub(super) fn show_service_log(data: &Path, start: u64) {
    use std::io::{Seek, SeekFrom};
    let Ok(mut log) = File::open(data.join("service.log")) else {
        return;
    };
    if log.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut recent = Vec::new();
    if log.take(65536).read_to_end(&mut recent).is_ok() {
        for line in String::from_utf8_lossy(&recent).lines() {
            if line.starts_with("[startup]")
                || line.starts_with("[ready]")
                || line.starts_with("service ")
            {
                note(format_args!("[SCM] {line}"));
            }
        }
    }
}

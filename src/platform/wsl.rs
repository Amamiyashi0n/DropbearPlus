//! Cross-platform WSL bridge facade (Windows delegates to `platform::windows::wsl`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

#[cfg(has_embedded_wsl_bridge)]
const EMBEDDED_WSL_BRIDGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wsl-bridge-embedded.bin"));

#[cfg(not(has_embedded_wsl_bridge))]
const EMBEDDED_WSL_BRIDGE: &[u8] = &[];

#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct WslHostInfo {
    pub available: bool,
    pub running_as_system: bool,
    pub distro: String,
    pub default_uid: u32,
    pub owner_sid: String,
    pub owner_domain: String,
    pub owner_user: String,
}

pub fn has_embedded() -> bool {
    !EMBEDDED_WSL_BRIDGE.is_empty()
}

pub(crate) fn write_embedded_if_changed(target: &Path) -> Result<(), String> {
    if EMBEDDED_WSL_BRIDGE.is_empty() {
        return Err("no embedded wsl-bridge.exe in this binary".to_string());
    }
    if let Ok(existing) = fs::read(target) {
        if existing == EMBEDDED_WSL_BRIDGE {
            return Ok(());
        }
    }
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = target.with_extension(format!("exe.tmp-{}", std::process::id()));
    fs::write(&tmp, EMBEDDED_WSL_BRIDGE)
        .map_err(|e| format!("failed to write {}: {}", tmp.display(), e))?;
    if fs::rename(&tmp, target).is_err() {
        let _ = fs::remove_file(target);
        fs::rename(&tmp, target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to replace {}: {}", target.display(), e)
        })?;
    }
    Ok(())
}

pub fn extract_to_dir(dir: &Path, also_shims: bool) -> Result<PathBuf, String> {
    if !has_embedded() {
        return Err("embedded wsl-bridge.exe is not present in this build".to_string());
    }
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create directory {}: {}", dir.display(), e))?;
    let main_exe = dir.join("wsl-bridge.exe");
    write_embedded_if_changed(&main_exe)?;
    if also_shims {
        for shim in ["bash.exe", "sh.exe"] {
            let p = dir.join(shim);
            let _ = write_embedded_if_changed(&p);
        }
    }
    Ok(main_exe)
}

#[cfg(windows)]
pub use super::windows::wsl::{broker_is_reachable, probe_host, resolve_executable, supervisor_loop};

#[cfg(not(windows))]
pub fn resolve_executable() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn probe_host() -> WslHostInfo {
    WslHostInfo::default()
}

#[cfg(not(windows))]
fn supervisor_loop(_stop_flag: Arc<AtomicBool>) {}

pub fn is_available() -> bool {
    if !has_embedded() && resolve_executable().is_none() {
        return false;
    }
    probe_host().available
}

pub fn distro_name() -> String {
    #[cfg(windows)]
    if let Some(d) = super::windows::wsl::cached_distro_name() {
        return d;
    }
    let info = probe_host();
    if info.available && !info.distro.is_empty() {
        return info.distro;
    }
    env::var("WSL_BRIDGE_DISTRO").unwrap_or_else(|_| "Debian".to_string())
}

/// Handle local `--wsl-bridge ...` CLI invocations.
pub fn run_wsl_bridge_cli(cli_args: &[String]) -> i32 {
    if let Some(first) = cli_args.first().map(|s| s.as_str()) {
        if first == "--extract" || first == "--install-shims" {
            let also_shims = first == "--install-shims";
            let target_dir = if cli_args.len() >= 2 {
                PathBuf::from(&cli_args[1])
            } else {
                env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\DropbearPlus"))
            };
            match extract_to_dir(&target_dir, also_shims) {
                Ok(p) => {
                    println!(
                        "Extracted wsl-bridge.exe{} to {}",
                        if also_shims { " + bash.exe/sh.exe shims" } else { "" },
                        p.display()
                    );
                    return 0;
                }
                Err(e) => {
                    eprintln!("--wsl-bridge {}: {}", first, e);
                    return 1;
                }
            }
        }
    }

    let exe = match resolve_executable() {
        Some(p) => p,
        None => {
            eprintln!("wsl-bridge.exe not found (not embedded and not on disk)");
            return 1;
        }
    };
    match Command::new(&exe).args(cli_args).status() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("failed to run {}: {}", exe.display(), e);
            1
        }
    }
}

pub struct WslSupervisor {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WslSupervisor {
    pub fn start() -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let handle = thread::Builder::new()
            .name("wsl-bridge-supervisor".to_string())
            .spawn(move || supervisor_loop(stop_clone))
            .ok();
        Self { stop_flag, handle }
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WslSupervisor {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

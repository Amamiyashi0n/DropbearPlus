//! Cross-platform installation, data, and runtime directory resolution.
//!
//! Environment variables accept canonical `DROPBEAR_PLUS_*` names first and fall
//! back to legacy `DROPBEAR_WIN_*` names when unset.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const INSTALLED_MARKER_FILE: &str = "dropbear-plus.installed";
pub const LEGACY_INSTALLED_MARKER_FILE: &str = "dropbear-win.installed";
pub const PORTABLE_DATA_DIR_NAME: &str = "dropbear-plus-data";
pub const LEGACY_PORTABLE_DATA_DIR_NAME: &str = "dropbear-win-data";

/// Read a canonical environment variable, falling back to its legacy name.
pub fn env_var_compat(primary: &str, legacy: &str) -> Option<String> {
    if let Ok(v) = env::var(primary) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    if let Ok(v) = env::var(legacy) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    None
}

#[cfg(unix)]
pub fn is_effective_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[cfg(not(unix))]
pub fn is_effective_root() -> bool {
    false
}

/// Default managed program installation directory for the current OS.
pub fn default_install_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(sd) = env::var("SystemDrive") {
            let trimmed = sd.trim();
            if trimmed.len() == 2 && trimmed.ends_with(':') {
                return PathBuf::from(format!("{}\\Program Files\\DropbearPlus", trimmed));
            }
        }
        if let Ok(pf) = env::var("ProgramFiles") {
            if !pf.trim().is_empty() {
                return Path::new(&pf).join("DropbearPlus");
            }
        }
        PathBuf::from(r"C:\Program Files\DropbearPlus")
    }
    #[cfg(not(windows))]
    {
        if is_effective_root() {
            PathBuf::from("/usr/local/lib/dropbear-plus")
        } else if let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty()) {
            PathBuf::from(home)
                .join(".local")
                .join("lib")
                .join("dropbear-plus")
        } else {
            PathBuf::from("/tmp/dropbear-plus-lib")
        }
    }
}

/// Default managed data directory for installed services (`account.conf`, host keys, logs).
pub fn installed_data_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(pd) = env::var("ProgramData") {
            if !pd.is_empty() {
                return Some(Path::new(&pd).join("DropbearPlus"));
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if is_effective_root() {
            return Some(PathBuf::from("/var/lib/dropbear-plus"));
        }
        if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("dropbear-plus"));
        }
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("dropbear-plus"),
            );
        }
        Some(env::temp_dir().join("dropbear-plus"))
    }
}

/// Runtime directory for IPC sockets / PID state on Unix.
#[cfg(unix)]
pub fn default_runtime_dir() -> PathBuf {
    if let Ok(v) = env::var("DROPBEAR_PLUS_RUNTIME_DIR") {
        if !v.trim().is_empty() {
            return PathBuf::from(v.trim());
        }
    }
    if is_effective_root() {
        let run = PathBuf::from("/run/dropbear-plus");
        if run.is_dir() || fs::create_dir_all(&run).is_ok() {
            return run;
        }
    }
    if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(xdg).join("dropbear-plus");
        if p.is_dir() || fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    let uid = unsafe { libc::geteuid() };
    env::temp_dir().join(format!("dropbear-plus-run-{uid}"))
}

/// Resolve the active SSH data directory (`account.conf`, `authorized_keys`, host key).
pub fn resolve_data_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(d) = explicit {
        return Ok(d);
    }
    if let Some(env_dir) = env_var_compat("DROPBEAR_PLUS_DATA_DIR", "DROPBEAR_WIN_DATA_DIR") {
        return Ok(PathBuf::from(env_dir));
    }
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    if let Some(ref dir) = exe_dir {
        if dir.join(INSTALLED_MARKER_FILE).is_file()
            || dir.join(LEGACY_INSTALLED_MARKER_FILE).is_file()
        {
            if let Some(pd) = installed_data_path() {
                return Ok(pd);
            }
        }
        let portable = dir.join(PORTABLE_DATA_DIR_NAME);
        let legacy_portable = dir.join(LEGACY_PORTABLE_DATA_DIR_NAME);
        if portable.is_dir() {
            return Ok(portable);
        }
        if legacy_portable.is_dir() {
            return Ok(legacy_portable);
        }
        if fs::create_dir_all(&portable).is_ok() {
            return Ok(portable);
        }
    }
    if let Some(pd) = installed_data_path() {
        return Ok(pd);
    }
    Ok(env::temp_dir().join("DropbearPlus"))
}

pub fn has_installed_marker(dir: &Path) -> bool {
    dir.join(INSTALLED_MARKER_FILE).is_file() || dir.join(LEGACY_INSTALLED_MARKER_FILE).is_file()
}

//! Cross-platform system info, live PATH resolution, and tool discovery facade.

use serde_json::{json, Map, Value};
use std::env;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct RuntimeSecurity {
    /// OS user identity (`DOMAIN\\user` on Windows, `user` on Linux).
    pub host_user: String,
    /// Legacy alias kept in sync with `host_user` for Windows callers.
    pub windows_user: String,
    pub access_token: String,
    pub session_id: u32,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub is_privileged: bool,
}

#[cfg(windows)]
pub use super::windows::sysinfo::{
    cpuinfo_output, discover_tools, diskinfo_output, live_path, meminfo_output, runtime_security,
    uname_output,
};

#[cfg(not(windows))]
pub use super::linux::sysinfo::{
    cpuinfo_output, discover_tools, diskinfo_output, live_path, meminfo_output, runtime_security,
    uname_output,
};

pub fn find_wsl_bridge_exe() -> Option<PathBuf> {
    crate::wsl::resolve_executable()
}

pub fn wsl_bridge_available() -> bool {
    crate::wsl::is_available()
}

pub fn wsl_distro_name() -> String {
    crate::wsl::distro_name()
}

pub fn tools_summary_line() -> String {
    let tools = discover_tools();
    let mut names: Vec<String> = Vec::new();
    if tools.contains_key("wsl-bridge") {
        names.push("wsl-bridge".to_string());
    }
    for k in tools.keys() {
        if k != "wsl-bridge" {
            names.push(k.clone());
        }
    }
    if names.is_empty() {
        if cfg!(windows) {
            "cmd".to_string()
        } else {
            "sh".to_string()
        }
    } else {
        names.join(", ")
    }
}

pub fn toolsinfo_json() -> String {
    let mut obj = Map::new();
    for (k, v) in discover_tools() {
        obj.insert(k, Value::String(v));
    }
    Value::Object(obj).to_string() + "\n"
}

pub fn tools_json_value() -> Value {
    let mut obj = Map::new();
    for (k, v) in discover_tools() {
        obj.insert(k, Value::String(v));
    }
    json!(obj)
}

pub fn default_root_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\")
    } else {
        PathBuf::from("/")
    }
}

pub fn sysinfo_output() -> String {
    let cwd = env::current_dir().unwrap_or_else(|_| default_root_dir());
    let sec = runtime_security();
    if cfg!(windows) {
        format!(
            "{}User: {} (Session {})\n{}{}{}",
            uname_output(),
            sec.host_user,
            sec.session_id,
            cpuinfo_output(),
            meminfo_output(),
            diskinfo_output(&cwd)
        )
    } else {
        format!(
            "{}User: {} ({}, Session {})\n{}{}{}",
            uname_output(),
            sec.host_user,
            sec.access_token,
            sec.session_id,
            cpuinfo_output(),
            meminfo_output(),
            diskinfo_output(&cwd)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn sysinfo_reports_live_host_metrics() {
        let sec = runtime_security();
        assert!(!sec.host_user.is_empty());
        assert!(!uname_output().trim().is_empty());
        assert!(cpuinfo_output().contains("LogicalProcessors:"));
        #[cfg(target_os = "linux")]
        {
            let mem = meminfo_output();
            assert!(mem.contains("TotalMemoryMB:"), "mem={mem}");
            let disk = diskinfo_output(Path::new("/"));
            assert!(disk.contains("TotalGB:"), "disk={disk}");
            let tools = discover_tools();
            assert!(tools.contains_key("sh"), "expected /bin/sh in {tools:?}");
        }
    }
}

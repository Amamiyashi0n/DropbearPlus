//! Windows system information, Registry PATH merging, and tool discovery.

use crate::platform::sysinfo::RuntimeSecurity;
use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_EXPAND_SZ, REG_SZ,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

pub fn runtime_security() -> RuntimeSecurity {
    let user = env::var("USERNAME").unwrap_or_else(|_| "unknown".to_string());
    let domain = env::var("USERDOMAIN").unwrap_or_default();
    let windows_user = if !domain.is_empty() {
        format!("{}\\{}", domain, user)
    } else {
        user.clone()
    };
    let mut session_id: u32 = 0;
    unsafe {
        let pid = GetCurrentProcessId();
        let _ = ProcessIdToSessionId(pid, &mut session_id);
    }
    let is_system = user.eq_ignore_ascii_case("SYSTEM") || windows_user.ends_with('$');
    let access_token = if is_system {
        "LocalSystem (elevated)".to_string()
    } else if session_id == 0 {
        "Service token (Session 0)".to_string()
    } else {
        "Interactive user token".to_string()
    };
    RuntimeSecurity {
        host_user: windows_user.clone(),
        windows_user,
        access_token,
        session_id,
        uid: None,
        gid: None,
        is_privileged: is_system,
    }
}

fn read_reg_string(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    let sub_w: Vec<u16> = OsStr::new(subkey).encode_wide().chain(Some(0)).collect();
    let name_w: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut rtype: u32 = 0;
        let mut cb: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut rtype,
            std::ptr::null_mut(),
            &mut cb,
        );
        if rc != 0 || cb == 0 || (rtype != REG_SZ && rtype != REG_EXPAND_SZ) {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (cb as usize + 1) / 2];
        let rc2 = RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut rtype,
            buf.as_mut_ptr() as *mut u8,
            &mut cb,
        );
        RegCloseKey(hkey);
        if rc2 != 0 {
            return None;
        }
        while buf.last() == Some(&0) {
            buf.pop();
        }
        let raw = OsString::from_wide(&buf).to_string_lossy().into_owned();
        Some(expand_env_vars(&raw))
    }
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(end) = input[i + 1..].find('%') {
                let var_name = &input[i + 1..i + 1 + end];
                if !var_name.is_empty() {
                    if let Ok(val) = env::var(var_name) {
                        out.push_str(&val);
                        i = i + 1 + end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Refreshes Machine + User PATH from Windows Registry on every call.
pub fn live_path() -> String {
    let sys_p = read_reg_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    )
    .unwrap_or_default();
    let usr_p = read_reg_string(HKEY_CURRENT_USER, "Environment", "Path").unwrap_or_default();
    let inst_dir = crate::core::paths::default_install_dir();
    let mut parts: Vec<String> = Vec::new();
    for src in [
        inst_dir.to_string_lossy().into_owned(),
        sys_p,
        usr_p,
        env::var("PATH").unwrap_or_default(),
    ] {
        for seg in src.split(';') {
            let s = seg.trim();
            if s.is_empty() {
                continue;
            }
            if !parts.iter().any(|p| p.eq_ignore_ascii_case(s)) {
                parts.push(s.to_string());
            }
        }
    }
    parts.join(";")
}

fn find_in_path(exe_name: &str, path_str: &str) -> Option<PathBuf> {
    for dir in path_str.split(';') {
        let d = dir.trim();
        if d.is_empty() {
            continue;
        }
        let cand = Path::new(d).join(exe_name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

pub fn discover_tools() -> BTreeMap<String, String> {
    let path_str = live_path();
    let mut map = BTreeMap::new();
    if let Some(wb) = crate::platform::sysinfo::find_wsl_bridge_exe() {
        map.insert("wsl-bridge".to_string(), wb.to_string_lossy().into_owned());
    }
    let candidates = [
        ("cmd", "cmd.exe"),
        ("powershell", "powershell.exe"),
        ("pwsh", "pwsh.exe"),
        ("node", "node.exe"),
        ("npm", "npm.cmd"),
        ("git", "git.exe"),
        ("python", "python.exe"),
        ("python3", "python3.exe"),
        ("bash", "bash.exe"),
        ("curl", "curl.exe"),
        ("tar", "tar.exe"),
        ("ssh", "ssh.exe"),
        ("scp", "scp.exe"),
        ("cargo", "cargo.exe"),
        ("rustc", "rustc.exe"),
    ];
    for (name, bin) in candidates {
        if let Some(p) = find_in_path(bin, &path_str) {
            map.insert(name.to_string(), p.to_string_lossy().into_owned());
        }
    }
    map
}

pub fn uname_output() -> String {
    let host = env::var("COMPUTERNAME").unwrap_or_else(|_| "windows".to_string());
    let arch = env::consts::ARCH;
    format!("Windows_NT {} {} (DropbearPlus Rust)\n", host, arch)
}

pub fn meminfo_output() -> String {
    unsafe {
        let mut st: MEMORYSTATUSEX = std::mem::zeroed();
        st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut st) != 0 {
            let total_mb = st.ullTotalPhys / (1024 * 1024);
            let avail_mb = st.ullAvailPhys / (1024 * 1024);
            return format!(
                "TotalMemoryMB: {}\nAvailMemoryMB: {}\nMemoryLoadPct: {}%\n",
                total_mb, avail_mb, st.dwMemoryLoad
            );
        }
    }
    "Memory info unavailable\n".to_string()
}

pub fn cpuinfo_output() -> String {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    format!(
        "Architecture: {}\nLogicalProcessors: {}\n",
        env::consts::ARCH,
        cores
    )
}

pub fn diskinfo_output(dir: &Path) -> String {
    let w: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    unsafe {
        if GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) != 0 {
            return format!(
                "Path: {}\nTotalGB: {:.2}\nFreeGB: {:.2}\nAvailGB: {:.2}\n",
                dir.display(),
                total as f64 / (1024.0 * 1024.0 * 1024.0),
                free as f64 / (1024.0 * 1024.0 * 1024.0),
                avail as f64 / (1024.0 * 1024.0 * 1024.0),
            );
        }
    }
    format!("Disk info unavailable for {}\n", dir.display())
}

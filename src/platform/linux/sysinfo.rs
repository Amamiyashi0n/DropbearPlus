//! Linux / POSIX system information, PATH resolution, and tool discovery.

use crate::platform::sysinfo::RuntimeSecurity;
use std::collections::BTreeMap;
use std::env;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn lookup_username_by_uid(uid: u32) -> Option<String> {
    let content = fs::read_to_string("/etc/passwd").ok()?;
    for line in content.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _pw = parts.next()?;
        let id = parts.next()?.parse::<u32>().ok()?;
        if id == uid {
            return Some(name.to_string());
        }
    }
    None
}

fn current_session_id() -> u32 {
    if let Ok(raw) = fs::read_to_string("/proc/self/sessionid") {
        if let Ok(id) = raw.trim().parse::<u32>() {
            if id != u32::MAX {
                return id;
            }
        }
    }
    if let Ok(v) = env::var("XDG_SESSION_ID") {
        if let Ok(id) = v.trim().parse::<u32>() {
            return id;
        }
    }
    0
}

pub fn runtime_security() -> RuntimeSecurity {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let user = lookup_username_by_uid(uid)
        .or_else(|| env::var("USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| format!("uid:{uid}"));
    let is_root = uid == 0;
    let access_token = if is_root {
        "root (uid=0, gid=0)".to_string()
    } else {
        format!("posix (uid={uid}, gid={gid})")
    };
    RuntimeSecurity {
        host_user: user.clone(),
        windows_user: user,
        access_token,
        session_id: current_session_id(),
        uid: Some(uid),
        gid: Some(gid),
        is_privileged: is_root,
    }
}

pub fn live_path() -> String {
    let mut parts: Vec<String> = Vec::new();
    let bin_dir = crate::core::paths::default_install_dir().join("bin");
    if bin_dir.is_dir() {
        parts.push(bin_dir.to_string_lossy().into_owned());
    }
    let cur = env::var("PATH").unwrap_or_default();
    let fallback = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    for src in [cur.as_str(), fallback] {
        for seg in src.split(':') {
            let s = seg.trim();
            if s.is_empty() {
                continue;
            }
            if !parts.iter().any(|p| p == s) {
                parts.push(s.to_string());
            }
        }
    }
    parts.join(":")
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(m) => m.is_file() && (m.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

fn find_in_path(bin_name: &str, path_str: &str) -> Option<PathBuf> {
    for dir in path_str.split(':') {
        let d = dir.trim();
        if d.is_empty() {
            continue;
        }
        let cand = Path::new(d).join(bin_name);
        if is_executable_file(&cand) {
            return Some(cand);
        }
    }
    None
}

pub fn discover_tools() -> BTreeMap<String, String> {
    let path_str = live_path();
    let mut map = BTreeMap::new();
    let candidates = [
        "sh",
        "bash",
        "zsh",
        "python3",
        "python",
        "node",
        "npm",
        "git",
        "curl",
        "wget",
        "tar",
        "gzip",
        "ssh",
        "scp",
        "rsync",
        "cargo",
        "rustc",
        "gcc",
        "clang",
        "make",
        "cmake",
        "systemctl",
        "sudo",
        "docker",
    ];
    for name in candidates {
        if let Some(p) = find_in_path(name, &path_str) {
            map.insert(name.to_string(), p.to_string_lossy().into_owned());
        }
    }
    map
}

fn read_hostname() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "linux".to_string())
}

fn read_kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn uname_output() -> String {
    let host = read_hostname();
    let release = read_kernel_release();
    let arch = env::consts::ARCH;
    format!("Linux {} {} {} (DropbearPlus Rust)\n", host, release, arch)
}

pub fn meminfo_output() -> String {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return "Memory info unavailable\n".to_string();
    };
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "MemTotal:" => total_kb = Some(val),
            "MemAvailable:" => avail_kb = Some(val),
            "MemFree:" => free_kb = Some(val),
            _ => {}
        }
    }
    let Some(total) = total_kb else {
        return "Memory info unavailable\n".to_string();
    };
    let avail = avail_kb.or(free_kb).unwrap_or(0);
    let total_mb = total / 1024;
    let avail_mb = avail / 1024;
    let load_pct = if total > 0 {
        ((total.saturating_sub(avail)) * 100 / total).min(100)
    } else {
        0
    };
    format!(
        "TotalMemoryMB: {}\nAvailMemoryMB: {}\nMemoryLoadPct: {}%\n",
        total_mb, avail_mb, load_pct
    )
}

pub fn cpuinfo_output() -> String {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let model = fs::read_to_string("/proc/cpuinfo").ok().and_then(|text| {
        text.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            let kt = k.trim();
            if kt == "model name" || kt == "Hardware" || kt == "Processor" {
                let vt = v.trim();
                if !vt.is_empty() {
                    return Some(vt.to_string());
                }
            }
            None
        })
    });
    match model {
        Some(m) => format!(
            "Architecture: {}\nLogicalProcessors: {}\nModel: {}\n",
            env::consts::ARCH,
            cores,
            m
        ),
        None => format!(
            "Architecture: {}\nLogicalProcessors: {}\n",
            env::consts::ARCH,
            cores
        ),
    }
}

pub fn diskinfo_output(dir: &Path) -> String {
    let Ok(cpath) = CString::new(dir.as_os_str().as_bytes()) else {
        return format!("Disk info unavailable for {}\n", dir.display());
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc == 0 {
        let frsize = if st.f_frsize > 0 {
            st.f_frsize as u64
        } else {
            st.f_bsize as u64
        };
        let total = (st.f_blocks as u64).saturating_mul(frsize);
        let free = (st.f_bfree as u64).saturating_mul(frsize);
        let avail = (st.f_bavail as u64).saturating_mul(frsize);
        let gb = 1024.0 * 1024.0 * 1024.0;
        return format!(
            "Path: {}\nTotalGB: {:.2}\nFreeGB: {:.2}\nAvailGB: {:.2}\n",
            dir.display(),
            total as f64 / gb,
            free as f64 / gb,
            avail as f64 / gb,
        );
    }
    format!("Disk info unavailable for {}\n", dir.display())
}

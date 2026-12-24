//! Cross-platform TCP 22 listener inspection (Windows IPHelper / Linux procfs).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn conflicts(bind: IpAddr, local: IpAddr, port: u16) -> bool {
    port == 22
        && bind.is_ipv4() == local.is_ipv4()
        && (bind.is_unspecified() || local.is_unspecified() || bind == local)
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub(crate) enum Plan {
    Free,
    Existing,
    OpenSsh(u32),
    Occupied(Vec<u32>),
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn classify(
    owners: &[u32],
    current: Option<u32>,
    sshd: Option<u32>,
) -> Result<Plan, String> {
    if owners.is_empty() {
        return Ok(Plan::Free);
    }
    let others: Vec<u32> = owners
        .iter()
        .copied()
        .filter(|&pid| pid == 0 || Some(pid) != current)
        .collect();
    if others.is_empty() {
        return Ok(Plan::Existing);
    }
    #[cfg(windows)]
    if others.iter().any(|&pid| pid == 0 || pid == 4) {
        return Err(format!(
            "TCP 22 is occupied by Windows System PID(s) {others:?}, which cannot be terminated."
        ));
    }
    #[cfg(not(windows))]
    if others.iter().any(|&pid| pid == 0) {
        return Err(format!(
            "TCP 22 is occupied by kernel/unattributed socket owner(s) {others:?}."
        ));
    }
    if others.len() == 1 && Some(others[0]) == sshd {
        return Ok(Plan::OpenSsh(others[0]));
    }
    Ok(Plan::Occupied(others))
}

pub(crate) fn resolve_bind_ips(bind_addr: &str) -> Vec<IpAddr> {
    let trimmed = bind_addr.trim_matches(['[', ']']);
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return vec![ip];
    }
    use std::net::ToSocketAddrs;
    if let Ok(addrs) = (trimmed, 22u16).to_socket_addrs() {
        let mut ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
        ips.sort_unstable();
        ips.dedup();
        if !ips.is_empty() {
            return ips;
        }
    }
    vec![
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    ]
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_listening_inodes(bind: IpAddr, port: u16) -> Result<Vec<u64>, String> {
    use std::fs;
    let mut inodes = Vec::new();
    let table_path = if bind.is_ipv4() {
        "/proc/net/tcp"
    } else {
        "/proc/net/tcp6"
    };
    let Ok(content) = fs::read_to_string(table_path) else {
        return Ok(inodes);
    };
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        // State 0A == TCP_LISTEN
        if cols[3] != "0A" {
            continue;
        }
        let Some((hex_ip, hex_port)) = cols[1].split_once(':') else {
            continue;
        };
        let Ok(local_port) = u16::from_str_radix(hex_port, 16) else {
            continue;
        };
        if local_port != port {
            continue;
        }
        let local_ip = if bind.is_ipv4() {
            let Ok(v) = u32::from_str_radix(hex_ip, 16) else {
                continue;
            };
            IpAddr::V4(Ipv4Addr::from(v.to_ne_bytes()))
        } else {
            if hex_ip.len() != 32 {
                continue;
            }
            let mut octets = [0u8; 16];
            let mut ok = true;
            for chunk in 0..4 {
                let s = &hex_ip[chunk * 8..(chunk + 1) * 8];
                if let Ok(word) = u32::from_str_radix(s, 16) {
                    octets[chunk * 4..(chunk + 1) * 4].copy_from_slice(&word.to_ne_bytes());
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }
            IpAddr::V6(Ipv6Addr::from(octets))
        };
        if bind.is_unspecified() || local_ip.is_unspecified() || bind == local_ip {
            if let Ok(inode) = cols[9].parse::<u64>() {
                if inode != 0 {
                    inodes.push(inode);
                }
            }
        }
    }
    inodes.sort_unstable();
    inodes.dedup();
    Ok(inodes)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_owners_for_port(bind: IpAddr, port: u16) -> Result<Vec<(u32, String)>, String> {
    use std::collections::HashSet;
    use std::fs;
    let inodes: HashSet<u64> = linux_listening_inodes(bind, port)?.into_iter().collect();
    if inodes.is_empty() {
        return Ok(Vec::new());
    }
    let mut found: Vec<(u32, String)> = Vec::new();
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return Ok(found);
    };
    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        let Some(pid) = fname.to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut matched = false;
        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path()) {
                let s = target.to_string_lossy();
                if let Some(rest) = s.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']')) {
                    if let Ok(inode) = rest.parse::<u64>() {
                        if inodes.contains(&inode) {
                            matched = true;
                            break;
                        }
                    }
                }
            }
        }
        if matched {
            let comm = fs::read_to_string(entry.path().join("comm"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "unknown".to_string());
            found.push((pid, comm));
        }
    }
    found.sort_by_key(|(pid, _)| *pid);
    found.dedup_by_key(|(pid, _)| *pid);
    Ok(found)
}

#[cfg(windows)]
pub(crate) fn owners(bind: IpAddr) -> Result<Vec<u32>, String> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    let family = if bind.is_ipv4() { AF_INET } else { AF_INET6 };
    let mut bytes = 0u32;
    let mut table = Vec::<u32>::new();
    for _ in 0..5 {
        let ptr = if table.is_empty() {
            std::ptr::null_mut()
        } else {
            table.as_mut_ptr().cast()
        };
        let rc = unsafe {
            GetExtendedTcpTable(
                ptr,
                &mut bytes,
                0,
                family.into(),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            table.resize((bytes as usize).div_ceil(4), 0);
            continue;
        }
        if rc != 0 {
            return Err(format!("Cannot inspect TCP listeners: Windows error {rc}"));
        }
        let count = *table.first().ok_or("Empty TCP table")? as usize;
        let mut result = Vec::new();
        macro_rules! rows {
            ($row:ty, $ip:expr) => {{
                if count > (table.len() - 1) * 4 / std::mem::size_of::<$row>() {
                    return Err("Truncated TCP listener table".into());
                }
                let rows = unsafe {
                    std::slice::from_raw_parts(table[1..].as_ptr().cast::<$row>(), count)
                };
                for row in rows {
                    let ip: IpAddr = ($ip)(row);
                    if conflicts(bind, ip, u16::from_be(row.dwLocalPort as u16)) {
                        result.push(row.dwOwningPid);
                    }
                }
            }};
        }
        if bind.is_ipv4() {
            rows!(MIB_TCPROW_OWNER_PID, |r: &MIB_TCPROW_OWNER_PID| {
                IpAddr::from(r.dwLocalAddr.to_ne_bytes())
            });
        } else {
            rows!(MIB_TCP6ROW_OWNER_PID, |r: &MIB_TCP6ROW_OWNER_PID| {
                IpAddr::from(r.ucLocalAddr)
            });
        }
        result.sort_unstable();
        result.dedup();
        return Ok(result);
    }
    Err("TCP listener table changed repeatedly. Retry installation.".into())
}

#[cfg(windows)]
struct ProcessHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
pub(crate) fn force_kill_pid(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };
    if pid == 0 || pid == 4 {
        return Err(format!("Cannot terminate Windows System PID {pid}"));
    }
    if pid == std::process::id() {
        return Ok(());
    }
    unsafe {
        let raw = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if raw.is_null() {
            let err = GetLastError();
            if err == ERROR_INVALID_PARAMETER {
                return Ok(());
            }
            return Err(format!("OpenProcess(PID {pid}) failed: Windows error {err}"));
        }
        let handle = ProcessHandle(raw);
        if TerminateProcess(handle.0, 1) == 0 {
            let err = GetLastError();
            if err == ERROR_ACCESS_DENIED && WaitForSingleObject(handle.0, 0) == WAIT_OBJECT_0 {
                return Ok(());
            }
            return Err(format!(
                "TerminateProcess(PID {pid}) failed: Windows error {err}"
            ));
        }
        let wait = WaitForSingleObject(handle.0, 5_000);
        if wait == WAIT_OBJECT_0 {
            Ok(())
        } else if wait == WAIT_TIMEOUT {
            Err(format!(
                "PID {pid} did not exit within 5s after TerminateProcess"
            ))
        } else {
            Err(format!(
                "WaitForSingleObject(PID {pid}) failed: Windows error {}",
                GetLastError()
            ))
        }
    }
}

#[cfg(windows)]
pub(crate) fn force_free_ip(bind: IpAddr, exclude_pids: &[u32]) -> Result<Vec<u32>, String> {
    use std::time::{Duration, Instant};
    let self_pid = std::process::id();
    let mut killed = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current_owners = owners(bind)?;
        let targets: Vec<u32> = current_owners
            .into_iter()
            .filter(|&pid| pid != self_pid && !exclude_pids.contains(&pid))
            .collect();
        if targets.is_empty() {
            killed.sort_unstable();
            killed.dedup();
            return Ok(killed);
        }
        for pid in &targets {
            force_kill_pid(*pid)?;
            killed.push(*pid);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "TCP 22 on {bind} is still occupied by PID(s) {targets:?} after TerminateProcess"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
pub(crate) fn force_free_bind(bind_addr: &str, exclude_pids: &[u32]) -> Result<Vec<u32>, String> {
    let mut killed = Vec::new();
    for ip in resolve_bind_ips(bind_addr) {
        killed.extend(force_free_ip(ip, exclude_pids)?);
    }
    killed.sort_unstable();
    killed.dedup();
    Ok(killed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bind_conflicts_respect_address_and_port() {
        let any = "0.0.0.0".parse().unwrap();
        let local = "127.0.0.1".parse().unwrap();
        assert!(conflicts(any, local, 22));
        assert!(conflicts(local, any, 22));
        assert!(!conflicts(local, "192.0.2.1".parse().unwrap(), 22));
        assert!(!conflicts(any, local, 2222));
        assert!(!conflicts(local, "::".parse().unwrap(), 22));
        assert!(conflicts("::".parse().unwrap(), "::1".parse().unwrap(), 22));
    }
    #[test]
    fn classify_identifies_free_existing_openssh_and_occupants() {
        assert_eq!(classify(&[], None, Some(4)), Ok(Plan::Free));
        assert_eq!(classify(&[10], Some(10), None), Ok(Plan::Existing));
        assert_eq!(classify(&[12], None, Some(12)), Ok(Plan::OpenSsh(12)));
        assert_eq!(
            classify(&[12], None, Some(11)),
            Ok(Plan::Occupied(vec![12]))
        );
        assert_eq!(classify(&[10, 12], Some(10), Some(12)), Ok(Plan::OpenSsh(12)));
        assert_eq!(
            classify(&[10, 12, 13], Some(10), Some(12)),
            Ok(Plan::Occupied(vec![12, 13]))
        );
        assert!(classify(&[0], None, Some(0)).is_err());
        #[cfg(windows)]
        assert!(classify(&[4], None, None).is_err());
    }
    #[test]
    fn resolve_bind_ips_parses_numeric_and_bracketed_ipv6() {
        assert_eq!(
            resolve_bind_ips("0.0.0.0"),
            vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED)]
        );
        assert_eq!(
            resolve_bind_ips("[::1]"),
            vec![IpAddr::V6(Ipv6Addr::LOCALHOST)]
        );
    }
}

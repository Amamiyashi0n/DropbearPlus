//! Windows TCP 22 listener inspection and force-kill takeover helpers.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub(super) fn conflicts(bind: IpAddr, local: IpAddr, port: u16) -> bool {
    port == 22
        && bind.is_ipv4() == local.is_ipv4()
        && (bind.is_unspecified() || local.is_unspecified() || bind == local)
}

#[derive(Debug, PartialEq)]
pub(super) enum Plan {
    Free,
    Existing,
    OpenSsh(u32),
    Occupied(Vec<u32>),
}

pub(super) fn classify(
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
    if others.iter().any(|&pid| pid == 0 || pid == 4) {
        return Err(format!(
            "TCP 22 is occupied by Windows System PID(s) {others:?}, which cannot be terminated."
        ));
    }
    if others.len() == 1 && Some(others[0]) == sshd {
        return Ok(Plan::OpenSsh(others[0]));
    }
    Ok(Plan::Occupied(others))
}

#[cfg_attr(not(windows), allow(dead_code))]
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

#[cfg(windows)]
pub(super) fn owners(bind: IpAddr) -> Result<Vec<u32>, String> {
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
        // Both OWNER_PID table layouts begin with a DWORD count followed by DWORD-aligned rows.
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

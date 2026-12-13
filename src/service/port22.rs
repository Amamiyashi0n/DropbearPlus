//! Installation-only Windows SSH listener checks. Never terminate a process by PID.
use std::net::IpAddr;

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
}

pub(super) fn classify(
    owners: &[u32],
    current: Option<u32>,
    sshd: Option<u32>,
) -> Result<Plan, String> {
    match owners {
        [] => Ok(Plan::Free),
        &[pid] if pid != 0 && Some(pid) == current => Ok(Plan::Existing),
        &[pid] if pid != 0 && Some(pid) == sshd => Ok(Plan::OpenSsh(pid)),
        _ => Err(format!("TCP 22 is occupied by PID(s) {owners:?}. No service changed. Check the listener or use --port 2222.")),
    }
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
    fn only_unique_verified_sshd_can_be_migrated() {
        assert_eq!(classify(&[], None, Some(4)), Ok(Plan::Free));
        assert_eq!(classify(&[10], Some(10), None), Ok(Plan::Existing));
        assert_eq!(classify(&[12], None, Some(12)), Ok(Plan::OpenSsh(12)));
        assert!(classify(&[12], None, Some(11)).is_err());
        assert!(classify(&[0], None, Some(0)).is_err());
        assert!(classify(&[10, 12], Some(10), Some(12)).is_err());
    }
}

//! Cross-platform zero-downtime rolling hot-upgrade facade.
//!
//! - Windows: Named Pipes + `WSADuplicateSocketW` (`service::windows::hot_upgrade`)
//! - Linux: Unix `SOCK_SEQPACKET` + `SCM_RIGHTS` FD handoff (`service::linux::hot_upgrade`)

use std::path::Path;

pub fn sanitize_pipe_token(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        crate::service::DEFAULT_SERVICE_NAME.to_string()
    } else {
        cleaned
    }
}

#[cfg_attr(windows, allow(dead_code))]
pub fn validate_elf_binary(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat '{}': {}", path.display(), e))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file", path.display()));
    }
    if meta.len() < 64 {
        return Err(format!(
            "'{}' is too small ({} bytes) to be a valid ELF executable",
            path.display(),
            meta.len()
        ));
    }
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| format!("cannot open '{}': {}", path.display(), e))?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic)
        .map_err(|e| format!("cannot read ELF header of '{}': {}", path.display(), e))?;
    if &magic != b"\x7fELF" {
        return Err(format!(
            "'{}' is not a valid Linux ELF executable (missing \\x7fELF header)",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub use super::windows::hot_upgrade::{
    cli_hot_reload, cli_hot_status, cli_hot_upgrade, control_pipe_name, is_staged_worker_filename,
    run_service_supervisor, run_supervisor_with_shutdown, run_worker, staged_worker_filename,
    validate_pe_binary, worker_pipe_name,
};

#[cfg(not(windows))]
pub use super::linux::hot_upgrade::{
    cli_hot_reload, cli_hot_status, cli_hot_upgrade, control_socket_path,
    run_supervisor_with_shutdown, run_worker,
};

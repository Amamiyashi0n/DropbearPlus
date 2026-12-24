//! Linux systemd service lifecycle, managed shims, and TCP 22 inspection.

pub mod hot_upgrade;

use crate::account::AccountStore;
use crate::core::paths::{
    default_install_dir, installed_data_path, is_effective_root, INSTALLED_MARKER_FILE,
};
use crate::service::{
    migrate_data_files_strict, paths_equivalent, port22, purge_known_data_files,
    sibling_stage_path, InstallOptions, ServiceInstallState,
};
use std::env;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const LINUX_SHIM_NAMES: &[&str] = &["qjs", "copyparty", "bg", "runas-user"];

fn unit_filename(service_name: &str) -> String {
    let clean: String = service_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base = if clean.is_empty() {
        "dropbear-plus".to_string()
    } else {
        clean
    };
    if base.ends_with(".service") {
        base
    } else {
        format!("{base}.service")
    }
}

fn systemd_unit_path(service_name: &str) -> Result<(PathBuf, bool), String> {
    let fname = unit_filename(service_name);
    if is_effective_root() {
        Ok((PathBuf::from("/etc/systemd/system").join(fname), false))
    } else {
        let home = env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "HOME is not set; cannot resolve user systemd unit directory".to_string())?;
        Ok((
            PathBuf::from(home)
                .join(".config")
                .join("systemd")
                .join("user")
                .join(fname),
            true,
        ))
    }
}

fn public_bin_symlink_path() -> Option<PathBuf> {
    if is_effective_root() {
        Some(PathBuf::from("/usr/local/bin/dropbear-plus"))
    } else {
        env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".local").join("bin").join("dropbear-plus"))
    }
}

pub fn build_systemd_unit(exe: &Path, opts: &InstallOptions, data_dir: &Path, user_unit: bool) -> String {
    let mut exec_parts = vec![
        exe.display().to_string(),
        "--supervisor".to_string(),
        "--service-name".to_string(),
        opts.service_name.clone(),
        "--bind".to_string(),
        opts.bind_addr.clone(),
        "--port".to_string(),
        opts.port.to_string(),
        "--data-dir".to_string(),
        data_dir.display().to_string(),
    ];
    let exec_start = exec_parts
        .drain(..)
        .map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let wanted_by = if user_unit {
        "default.target"
    } else {
        "multi-user.target"
    };
    format!(
        "[Unit]\n\
Description=DropbearPlus SSH2/SFTP/SCP/MCP Service ({name})\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec_start}\n\
Restart=on-failure\n\
RestartSec=3\n\
KillMode=process\n\
LimitNOFILE=65536\n\
\n\
[Install]\n\
WantedBy={wanted_by}\n",
        name = opts.service_name,
        exec_start = exec_start,
        wanted_by = wanted_by,
    )
}

pub fn is_interactive_console() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && env::var_os("SSH_CONNECTION").is_none()
}

pub fn inspect_existing_service_state(service_name: &str) -> ServiceInstallState {
    let Ok((unit_path, _)) = systemd_unit_path(service_name) else {
        return ServiceInstallState::NotInstalled;
    };
    if !unit_path.is_file() {
        return ServiceInstallState::NotInstalled;
    }
    let install_dir = default_install_dir();
    let installed_bin = install_dir.join("dropbear-plus");
    if let Ok(cur) = env::current_exe() {
        if paths_equivalent(&cur, &installed_bin) && install_dir.join(INSTALLED_MARKER_FILE).is_file() {
            return ServiceInstallState::ManagedCurrent;
        }
    }
    ServiceInstallState::ReinstallingManaged
}

pub fn refresh_linux_shims(install_dir: &Path, installed_bin: &Path) -> Result<(), String> {
    let bin_dir = install_dir.join("bin");
    fs::create_dir_all(&bin_dir)
        .map_err(|e| format!("failed to create {}: {e}", bin_dir.display()))?;
    for name in LINUX_SHIM_NAMES {
        let link = bin_dir.join(name);
        if link.exists() || link.symlink_metadata().is_ok() {
            let _ = fs::remove_file(&link);
        }
        symlink(installed_bin, &link)
            .map_err(|e| format!("failed to symlink {} -> {}: {e}", link.display(), installed_bin.display()))?;
    }
    if let Some(pub_link) = public_bin_symlink_path() {
        if let Some(parent) = pub_link.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let can_replace = match pub_link.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Ok(m) if m.file_type().is_symlink() => true,
            _ => false,
        };
        if can_replace {
            let _ = fs::remove_file(&pub_link);
            let _ = symlink(installed_bin, &pub_link);
        }
    }
    Ok(())
}

fn systemctl_available(user_unit: bool) -> bool {
    let mut cmd = Command::new("systemctl");
    if user_unit {
        cmd.arg("--user");
    }
    cmd.arg("is-system-running")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // `is-system-running` exits 0 (running) or 1 (degraded); failure to connect exits >1 or fails to spawn.
    // Checking `systemctl [--user] list-units --no-pager` is even more reliable for D-Bus reachability.
    let mut probe = Command::new("systemctl");
    if user_unit {
        probe.arg("--user");
    }
    probe
        .args(["show-environment"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    probe.status().map(|s| s.success()).unwrap_or(false)
}

fn run_systemctl(user_unit: bool, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new("systemctl");
    if user_unit {
        cmd.arg("--user");
    }
    cmd.args(args);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to execute systemctl {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("systemctl {} failed: {}", args.join(" "), stderr));
    }
    Ok(())
}

pub fn install_service(
    opts: &InstallOptions,
    source_data_dir: &Path,
    _already_confirmed: bool,
) -> Result<(), String> {
    let cur_exe = env::current_exe().map_err(|e| format!("cannot locate current binary: {e}"))?;
    let install_dir = default_install_dir();
    fs::create_dir_all(&install_dir)
        .map_err(|e| format!("failed to create install dir {}: {e}", install_dir.display()))?;
    let installed_bin = install_dir.join("dropbear-plus");

    if !paths_equivalent(&cur_exe, &installed_bin) {
        let staged = sibling_stage_path(&installed_bin);
        fs::copy(&cur_exe, &staged)
            .map_err(|e| format!("failed to stage {}: {e}", staged.display()))?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("failed to chmod {}: {e}", staged.display()))?;
        if let Err(e) = fs::rename(&staged, &installed_bin) {
            let _ = fs::remove_file(&staged);
            return Err(format!(
                "failed to publish {}: {e}",
                installed_bin.display()
            ));
        }
    }

    fs::write(install_dir.join(INSTALLED_MARKER_FILE), b"installed\n")
        .map_err(|e| format!("failed to write install marker: {e}"))?;
    refresh_linux_shims(&install_dir, &installed_bin)?;

    let target_data_dir = opts
        .data_dir
        .clone()
        .or_else(installed_data_path)
        .ok_or_else(|| "cannot resolve target data directory".to_string())?;
    fs::create_dir_all(&target_data_dir)
        .map_err(|e| format!("failed to create data dir {}: {e}", target_data_dir.display()))?;
    let _ = fs::set_permissions(&target_data_dir, fs::Permissions::from_mode(0o700));
    migrate_data_files_strict(source_data_dir, &target_data_dir)?;

    let accounts = AccountStore::new(Some(target_data_dir.clone()))?;
    accounts.load_account()?;
    accounts.load_or_create_hostkey()?;

    let (unit_path, user_unit) = systemd_unit_path(&opts.service_name)?;
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let unit_body = build_systemd_unit(&installed_bin, opts, &target_data_dir, user_unit);
    fs::write(&unit_path, unit_body.as_bytes())
        .map_err(|e| format!("failed to write systemd unit {}: {e}", unit_path.display()))?;

    let unit_name = unit_filename(&opts.service_name);
    if systemctl_available(user_unit) {
        run_systemctl(user_unit, &["daemon-reload"])?;
        run_systemctl(user_unit, &["enable", "--now", &unit_name])?;
    } else {
        eprintln!(
            "Installed binary ({}) and systemd unit ({}), but systemd D-Bus is not active in this environment. Start manually with: {} --supervisor --service-name {} --bind {} --port {} --data-dir {}",
            installed_bin.display(),
            unit_path.display(),
            installed_bin.display(),
            opts.service_name,
            opts.bind_addr,
            opts.port,
            target_data_dir.display()
        );
    }
    Ok(())
}

pub fn uninstall_service(
    service_name: &str,
    purge_data: bool,
    explicit_data_dir: Option<&Path>,
) -> Result<(), String> {
    let (unit_path, user_unit) = systemd_unit_path(service_name)?;
    let unit_name = unit_filename(service_name);
    if systemctl_available(user_unit) {
        let _ = run_systemctl(user_unit, &["disable", "--now", &unit_name]);
    }
    if unit_path.is_file() {
        let _ = fs::remove_file(&unit_path);
        if systemctl_available(user_unit) {
            let _ = run_systemctl(user_unit, &["daemon-reload"]);
        }
    }

    let install_dir = default_install_dir();
    if let Some(pub_link) = public_bin_symlink_path() {
        if let Ok(target) = fs::read_link(&pub_link) {
            if target.starts_with(&install_dir) {
                let _ = fs::remove_file(&pub_link);
            }
        }
    }
    let bin_dir = install_dir.join("bin");
    for name in LINUX_SHIM_NAMES {
        let _ = fs::remove_file(bin_dir.join(name));
    }
    let _ = fs::remove_dir(&bin_dir);
    let _ = fs::remove_file(install_dir.join("dropbear-plus"));
    let _ = fs::remove_file(install_dir.join(INSTALLED_MARKER_FILE));
    let _ = fs::remove_dir(&install_dir);

    if purge_data {
        let target_data = explicit_data_dir
            .map(Path::to_path_buf)
            .or_else(installed_data_path);
        if let Some(dir) = target_data {
            let _ = purge_known_data_files(&dir)?;
        }
    }
    Ok(())
}

pub fn run_service(
    service_name: &str,
    bind_addr: &str,
    port: u16,
    data_dir: Option<PathBuf>,
) -> Result<(), String> {
    let accounts = AccountStore::new(data_dir)?;
    accounts.load_account()?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build service tokio runtime: {e}"))?;
    rt.block_on(hot_upgrade::run_supervisor_with_shutdown(
        service_name,
        bind_addr,
        port,
        accounts,
        async {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        },
    ))
}

pub fn check_port22(bind_addr: &str, service_name: &str) -> Result<(), String> {
    let ips = port22::resolve_bind_ips(bind_addr);
    let mut reported = false;
    for ip in ips {
        #[cfg(target_os = "linux")]
        {
            let owners = port22::linux_owners_for_port(ip, 22)?;
            if owners.is_empty() {
                let inodes = port22::linux_listening_inodes(ip, 22)?;
                if inodes.is_empty() {
                    println!("{ip}:22 has no matching listener.");
                } else {
                    println!(
                        "{ip}:22 has listener socket inode(s) {inodes:?} (run as root to resolve owning PIDs)."
                    );
                }
            } else {
                let desc: Vec<String> = owners
                    .iter()
                    .map(|(pid, comm)| format!("{comm} (PID {pid})"))
                    .collect();
                if owners.iter().all(|(_, comm)| comm == "dropbear-plus" || comm == service_name) {
                    println!("{ip}:22 belongs to {service_name}: {}", desc.join(", "));
                } else {
                    println!("{ip}:22 is occupied by: {}", desc.join(", "));
                }
            }
            reported = true;
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (ip, service_name);
        }
    }
    if !reported {
        println!("TCP 22 procfs inspection is only supported on Linux.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_systemd_unit_generation() {
        let opts = InstallOptions {
            service_name: "dropbear-plus".to_string(),
            port: 2222,
            bind_addr: "127.0.0.1".to_string(),
            data_dir: None,
            elevated_relaunch: false,
        };
        let unit = build_systemd_unit(
            Path::new("/usr/local/lib/dropbear-plus/dropbear-plus"),
            &opts,
            Path::new("/var/lib/dropbear-plus"),
            false,
        );
        assert!(unit.contains("ExecStart=/usr/local/lib/dropbear-plus/dropbear-plus --supervisor --service-name dropbear-plus --bind 127.0.0.1 --port 2222 --data-dir /var/lib/dropbear-plus"));
        assert!(unit.contains("WantedBy=multi-user.target"));
        assert!(unit.contains("KillMode=process"));
    }
}

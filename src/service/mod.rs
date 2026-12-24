//! Cross-platform service lifecycle, hot-upgrade, port 22 checks, and host maintenance.
//!
//! - Windows: `service::windows` (Windows SCM, Named-Pipe hot-upgrade, NTFS shim hardlinks)
//! - Linux: `service::linux` (systemd system/user units, Unix `SCM_RIGHTS` hot-upgrade, symlinks)

pub mod hot_upgrade;
pub(crate) mod port22;

#[cfg(not(windows))]
pub mod linux;
#[cfg(any(windows, test))]
pub mod windows;

#[cfg(windows)]
pub use windows::startup;

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub const DEFAULT_SERVICE_NAME: &str = "DropbearPlus";
#[cfg(not(windows))]
pub const DEFAULT_SERVICE_NAME: &str = "dropbear-plus";

#[allow(dead_code)]
pub const SERVICE_DISPLAY_NAME: &str = "DropbearPlus SSH Service";
pub const INSTALLED_MARKER_FILE: &str = crate::core::paths::INSTALLED_MARKER_FILE;
#[allow(dead_code)]
pub const UNINSTALL_SCRIPT_FILE: &str = "uninstall-dropbear-service.cmd";

pub const KNOWN_DATA_FILES: &[&str] = &[
    "account.conf",
    "account.tmp",
    "hostkey_ed25519_openssh",
    "authorized_keys",
    "service.log",
];

#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub service_name: String,
    pub port: u16,
    pub bind_addr: String,
    pub data_dir: Option<PathBuf>,
    #[allow(dead_code)]
    pub elevated_relaunch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceInstallState {
    NotInstalled,
    ManagedCurrent,
    MigratingCurrent,
    ReinstallingManaged,
    ReplacingOther,
}

// Only normalize our own release filenames. Custom portable names are preserved.
#[cfg(any(windows, test))]
pub(crate) fn installed_filename(filename: &str) -> &str {
    use crate::core::version;
    let legacy_ver = format!("{}.git{}", version::PKG_VERSION, version::BUILD_META);
    for (arch, stable) in [
        ("x64", "dropbear-plus-windows-x64.exe"),
        ("x86", "dropbear-plus-windows-x86.exe"),
    ] {
        for ver in [version::FILE_VERSION, version::SEMVER, legacy_ver.as_str()] {
            if filename.eq_ignore_ascii_case(&format!("dropbear-plus-windows-{arch}-{ver}.exe"))
                || filename.eq_ignore_ascii_case(&format!("dropbear-plus-{arch}-{ver}.exe"))
                || filename.eq_ignore_ascii_case(&format!("dropbear-win-{arch}-{ver}.exe"))
            {
                return stable;
            }
        }
    }
    filename
}

pub fn build_service_binary_path(exe: &Path, opts: &InstallOptions) -> String {
    let mut parts = vec![
        format!("\"{}\"", exe.display()),
        "\"--service\"".to_string(),
        format!("\"{}\"", opts.service_name),
    ];
    if opts.port != 22 {
        parts.push("\"--port\"".to_string());
        parts.push(format!("\"{}\"", opts.port));
    }
    if opts.bind_addr != "0.0.0.0" && !opts.bind_addr.is_empty() {
        parts.push("\"--bind\"".to_string());
        parts.push(format!("\"{}\"", opts.bind_addr));
    }
    if let Some(ref d) = opts.data_dir {
        parts.push("\"--data-dir\"".to_string());
        parts.push(format!("\"{}\"", d.display()));
    }
    parts.join(" ")
}

pub const CLI_SHIM_EXES: &[&str] = &[
    "runas-user.exe",
    "bg.exe",
    "qjs.exe",
    "cua.exe",
    "cua-mcp.exe",
    "rdp.exe",
    "screenshot.exe",
    "copyparty.exe",
];
pub const CLI_SHIM_CMDS: &[(&str, &str)] = &[
    ("runas-user.cmd", "--runas-user"),
    ("bg.cmd", "--bg"),
    ("qjs.cmd", "--qjs"),
    ("copyparty.cmd", "--copyparty"),
    ("cua.cmd", "--cua"),
    ("rdp.cmd", "--rdp"),
    ("cua-repl.cmd", "--cua-mcp"),
    ("cua-mcp.cmd", "--cua-mcp"),
    ("screenshot.cmd", "--session-screenshot"),
];

pub fn active_cli_shims() -> Vec<&'static str> {
    #[cfg(windows)]
    {
        CLI_SHIM_EXES
            .iter()
            .copied()
            .chain(CLI_SHIM_CMDS.iter().map(|(name, _)| *name))
            .collect()
    }
    #[cfg(not(windows))]
    {
        linux::LINUX_SHIM_NAMES.to_vec()
    }
}

fn is_cua_helper_entry(s: &str) -> bool {
    s.rsplit(['\\', '/'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("cua-amiya-helper.exe"))
}

/// Unwrap the historical root notify command without reinterpreting other settings.
pub fn sanitize_codex_config_toml_str(content: &str) -> Result<Option<(String, usize)>, String> {
    let mut doc: toml_edit::DocumentMut = content
        .parse()
        .map_err(|e: toml_edit::TomlError| format!("invalid TOML: {}", e.message()))?;
    let Some(array) = doc.get("notify").and_then(toml_edit::Item::as_array) else {
        return Ok(None);
    };
    if !array
        .get(0)
        .and_then(toml_edit::Value::as_str)
        .is_some_and(is_cua_helper_entry)
    {
        return Ok(None);
    }
    let mut hook = array
        .iter()
        .map(|arg| {
            arg.as_str()
                .map(str::to_owned)
                .ok_or("notify hook contains a non-string argument")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut depth = 0;
    while hook
        .first()
        .is_some_and(|entry| is_cua_helper_entry(entry))
    {
        depth += 1;
        hook = match hook.iter().position(|arg| arg == "--previous-notify") {
            Some(pos) => {
                let previous = hook
                    .get(pos + 1)
                    .ok_or("notify hook is missing --previous-notify value")?;
                serde_json::from_str::<Vec<String>>(previous)
                    .map_err(|e| format!("invalid --previous-notify JSON: {}", e))?
            }
            None => Vec::new(),
        };
    }
    if hook.is_empty() {
        doc.remove("notify");
    } else {
        let mut restored: toml_edit::Array = hook.into_iter().collect();
        *restored.decor_mut() = array.decor().clone();
        doc["notify"] = toml_edit::value(restored);
    }
    Ok(Some((doc.to_string(), depth)))
}

fn open_codex_config(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFinalPathNameByHandleW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_READ,
        };
        let file = options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let info = file_info(&file)?;
        let mut buf = vec![0; 32_768];
        let len = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        };
        if len == 0 || len as usize >= buf.len() {
            return Err(io::Error::last_os_error());
        }
        let actual = String::from_utf16_lossy(&buf[..len as usize]);
        let expected = path.to_string_lossy();
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.nNumberOfLinks != 1
            || !actual
                .trim_start_matches(r"\\?\")
                .eq_ignore_ascii_case(expected.trim_start_matches(r"\\?\"))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to edit an aliased Codex config",
            ));
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to edit a symlinked Codex config",
            ));
        }
        options.open(path)
    }
}

fn sanitize_codex_config_file(path: &Path) -> Result<Option<(usize, u64, u64)>, String> {
    use std::io::{Read, Seek};
    let mut file = match open_codex_config(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to open '{}': {}", path.display(), e)),
    };
    let mut raw = String::new();
    file.read_to_string(&mut raw)
        .map_err(|e| format!("failed to read '{}': {}", path.display(), e))?;
    let Some((cleaned, depth)) = sanitize_codex_config_toml_str(&raw)
        .map_err(|e| format!("{}: {}", path.display(), e))?
    else {
        return Ok(None);
    };
    file.rewind()
        .and_then(|_| file.write_all(cleaned.as_bytes()))
        .and_then(|_| file.set_len(cleaned.len() as u64))
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("failed to write '{}': {}", path.display(), e))?;
    Ok(Some((depth, raw.len() as u64, cleaned.len() as u64)))
}

fn codex_profile_config(profile: &Path) -> PathBuf {
    profile.join(".codex").join("config.toml")
}

pub fn sanitize_all_codex_configs_on_host() -> Vec<serde_json::Value> {
    let mut results = Vec::new();
    let mut candidates = Vec::<PathBuf>::new();
    #[cfg(windows)]
    {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let users = PathBuf::from(format!(r"{}\Users", drive));
        match fs::read_dir(&users) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => match entry.file_type() {
                            Ok(kind) if kind.is_dir() && !kind.is_symlink() => {
                                candidates.push(codex_profile_config(&entry.path()));
                            }
                            Ok(_) => {}
                            Err(e) => results.push(
                                serde_json::json!({"path": entry.path(), "error": e.to_string()}),
                            ),
                        },
                        Err(e) => {
                            results.push(serde_json::json!({"path": users, "error": e.to_string()}))
                        }
                    }
                }
            }
            Err(e) => results.push(serde_json::json!({"path": users, "error": e.to_string()})),
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let cfg = codex_profile_config(Path::new(&profile));
            if !candidates.iter().any(|p| paths_equivalent(p, &cfg)) {
                candidates.push(cfg);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(entries) = fs::read_dir("/home") {
            for entry in entries.flatten() {
                if entry
                    .file_type()
                    .map(|k| k.is_dir() && !k.is_symlink())
                    .unwrap_or(false)
                {
                    candidates.push(codex_profile_config(&entry.path()));
                }
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let cfg = codex_profile_config(Path::new(&home));
            if !candidates.iter().any(|p| paths_equivalent(p, &cfg)) {
                candidates.push(cfg);
            }
        }
    }
    for cfg in candidates {
        match sanitize_codex_config_file(&cfg) {
            Ok(Some((depth, old_bytes, new_bytes))) => results.push(serde_json::json!({
                "path": cfg, "unwrapped_layers": depth, "old_bytes": old_bytes, "new_bytes": new_bytes,
            })),
            Ok(None) => {}
            Err(error) => results.push(serde_json::json!({"path": cfg, "error": error})),
        }
    }
    results
}

#[cfg(windows)]
fn file_info(
    file: &fs::File,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut info = std::mem::MaybeUninit::uninit();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init() })
}

#[cfg(any(windows, test))]
fn file_id(file: &fs::File) -> io::Result<(u32, u64)> {
    #[cfg(windows)]
    {
        let info = file_info(file)?;
        Ok((
            info.dwVolumeSerialNumber,
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ))
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let info = file.metadata()?;
        Ok((info.dev() as u32, info.ino()))
    }
}

pub fn sibling_stage_path(path: &Path) -> PathBuf {
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("dropbear");
    path.with_file_name(format!(
        "{}.stage.{}.{:016x}",
        base,
        std::process::id(),
        rand::random::<u64>()
    ))
}

#[cfg(any(windows, test))]
pub fn publish_executable(staged: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(staged, dst) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT,
            };
            let prev = dst.with_extension(format!(
                "exe.prev.{}.{:016x}",
                std::process::id(),
                rand::random::<u64>()
            ));
            fs::rename(dst, &prev)?;
            if let Err(publish) = fs::rename(staged, dst) {
                return match fs::rename(&prev, dst) {
                    Ok(()) => Err(publish),
                    Err(rollback) => Err(io::Error::other(format!(
                        "{publish}; rollback from '{}': {rollback}",
                        prev.display()
                    ))),
                };
            }
            let wide: Vec<u16> = prev.as_os_str().encode_wide().chain(Some(0)).collect();
            if unsafe {
                MoveFileExW(wide.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT)
            } == 0
            {
                eprintln!(
                    "could not schedule removal of '{}': {}",
                    prev.display(),
                    io::Error::last_os_error()
                );
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[cfg(any(windows, test))]
pub(crate) fn refresh_installed_cli(
    installed: &Path,
) -> io::Result<windows::install_cleanup::Cleanup> {
    let dir = installed.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !windows::install_cleanup::managed(dir)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a managed DropbearPlus directory",
        ));
    }
    ensure_cli_shims_in_dir(dir, installed)?;
    windows::install_cleanup::sweep(installed)
}

#[cfg(any(windows, test))]
pub fn ensure_cli_shims_in_dir(install_dir: &Path, target_exe: &Path) -> io::Result<()> {
    let target_id = file_id(&fs::File::open(target_exe)?)?;
    let exe_name = target_exe
        .file_name()
        .expect("install executable path")
        .to_string_lossy();
    for shim_name in CLI_SHIM_EXES {
        let shim = install_dir.join(shim_name);
        match fs::File::open(&shim) {
            Ok(file) if file_id(&file)? == target_id => continue,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {}", shim.display(), e))),
        }
        let stage = sibling_stage_path(&shim);
        fs::hard_link(target_exe, &stage)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {}", shim.display(), e)))?;
        if let Err(e) = publish_executable(&stage, &shim) {
            let _ = fs::remove_file(stage);
            return Err(io::Error::new(e.kind(), format!("{}: {}", shim.display(), e)));
        }
    }
    for (name, flag) in CLI_SHIM_CMDS {
        let path = install_dir.join(name);
        let body = format!("@echo off\r\n\"%~dp0{}\" {} %*\r\n", exe_name, flag);
        let stage = sibling_stage_path(&path);
        let mut f = fs::File::create_new(&stage)?;
        let result = f.write_all(body.as_bytes());
        drop(f);
        if let Err(e) = result.and_then(|_| fs::rename(&stage, &path)) {
            let _ = fs::remove_file(&stage);
            return Err(io::Error::new(e.kind(), format!("{}: {}", path.display(), e)));
        }
    }
    Ok(())
}

pub fn build_uninstall_cmd(exe_file_name: &str, service_name: &str) -> String {
    let svc_arg = if service_name == DEFAULT_SERVICE_NAME {
        String::new()
    } else {
        format!(" --service-name \"{}\"", service_name)
    };
    format!(
        "@echo off\r\nsetlocal\r\n\"%~dp0{}\" --uninstall{} %*\r\nendlocal\r\n",
        exe_file_name, svc_arg
    )
}

pub fn parse_yes_no(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
}

pub fn prompt_text_for_state(state: ServiceInstallState, service_name: &str) -> String {
    match state {
        ServiceInstallState::MigratingCurrent => format!(
            "\nA service named \"{}\" points to this binary, but this copy is not a managed installation.\n             Installing will migrate the binary to the managed install directory,\n             move its data to the installed data directory, and update the service for automatic startup.\n             Continue with the installation? [y/N] ",
            service_name
        ),
        ServiceInstallState::ReinstallingManaged => format!(
            "\nAn existing {} installation was found.\n             The old service will be uninstalled and reinstalled from this copy.\n             The old SSH account, host key and authorized keys will be replaced.\n             SSH clients may report a changed host key.\n             Uninstall and reinstall? [y/N] ",
            service_name
        ),
        ServiceInstallState::ReplacingOther => format!(
            "\nA service named \"{}\" already exists and points to another program.\n             Installing this version will stop that service and replace its service configuration.\n             Continue with the replacement? [y/N] ",
            service_name
        ),
        ServiceInstallState::NotInstalled | ServiceInstallState::ManagedCurrent => {
            let kind = if cfg!(windows) {
                "Windows service"
            } else {
                "systemd service"
            };
            format!("\nRegister this server as the {} \"{}\"? [y/N] ", kind, service_name)
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScmPollOutcome {
    Done,
    Retry,
    Conflict,
}

#[cfg(any(windows, test))]
pub(crate) fn classify_create_error(err: u32) -> Result<ScmPollOutcome, u32> {
    match err {
        1072 => Ok(ScmPollOutcome::Retry),
        1073 => Ok(ScmPollOutcome::Conflict),
        other => Err(other),
    }
}

#[cfg(any(windows, test))]
pub(crate) fn classify_delete_poll_error(err: u32) -> Result<ScmPollOutcome, u32> {
    match err {
        1060 => Ok(ScmPollOutcome::Done),
        1072 => Ok(ScmPollOutcome::Retry),
        other => Err(other),
    }
}

#[cfg(any(windows, test))]
pub(crate) fn classify_delete_poll_open(
    observed_command: Option<&str>,
    expected_command: &str,
) -> ScmPollOutcome {
    match observed_command {
        Some(cmd) if !cmd.eq_ignore_ascii_case(expected_command) => ScmPollOutcome::Conflict,
        _ => ScmPollOutcome::Retry,
    }
}

pub fn default_install_dir() -> PathBuf {
    crate::core::paths::default_install_dir()
}

pub fn same_file_bytes(left: &Path, right: &Path) -> bool {
    let Ok(a) = fs::read(left) else {
        return false;
    };
    let Ok(b) = fs::read(right) else {
        return false;
    };
    a == b
}

pub fn migrate_data_files_strict(src_dir: &Path, dst_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if paths_equivalent(src_dir, dst_dir) {
        return Ok(Vec::new());
    }
    fs::create_dir_all(dst_dir).map_err(|e| {
        format!(
            "failed to create installed data dir {}: {}",
            dst_dir.display(),
            e
        )
    })?;

    let mut created: Vec<PathBuf> = Vec::new();
    for name in ["account.conf", "hostkey_ed25519_openssh", "authorized_keys"] {
        let src = src_dir.join(name);
        let dst = dst_dir.join(name);
        if !src.exists() {
            continue;
        }
        if src.is_dir() {
            rollback_files(&created);
            return Err(format!("invalid portable data entry (directory): {}", name));
        }
        if dst.exists() {
            if dst.is_dir() || !same_file_bytes(&src, &dst) {
                rollback_files(&created);
                return Err(format!(
                    "Installed {} differs from the portable copy; preserving both.",
                    name
                ));
            }
            continue;
        }
        if let Err(e) = fs::copy(&src, &dst) {
            let _ = fs::remove_file(&dst);
            rollback_files(&created);
            return Err(format!(
                "failed to migrate {} -> {}: {}",
                src.display(),
                dst.display(),
                e
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o600));
        }
        if !same_file_bytes(&src, &dst) {
            let _ = fs::remove_file(&dst);
            rollback_files(&created);
            return Err(format!(
                "migrated {} failed byte verification; rolled back.",
                name
            ));
        }
        created.push(dst);
    }
    Ok(created)
}

pub(crate) fn rollback_files(files: &[PathBuf]) {
    for p in files {
        let _ = fs::remove_file(p);
    }
}

pub fn purge_known_data_files(dir: &Path) -> Result<usize, String> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    let purge_only = ["account", "hostkey_ed25519", "dropbear.pid"];
    for name in KNOWN_DATA_FILES.iter().copied().chain(purge_only) {
        let p = dir.join(name);
        if p.is_file() {
            fs::remove_file(&p)
                .map_err(|e| format!("failed to remove {}: {}", p.display(), e))?;
            removed += 1;
        }
    }
    let rdp_dir = dir.join("rdp");
    if rdp_dir.is_dir() {
        let dpapi = rdp_dir.join("profile.dpapi");
        if dpapi.is_file() {
            fs::remove_file(&dpapi)
                .map_err(|e| format!("failed to remove {}: {}", dpapi.display(), e))?;
            removed += 1;
        }
        if let Ok(entries) = fs::read_dir(&rdp_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if p.is_file() && fname.starts_with("session-") && fname.ends_with(".json") {
                    fs::remove_file(&p)
                        .map_err(|e| format!("failed to remove {}: {}", p.display(), e))?;
                    removed += 1;
                }
            }
        }
        let _ = fs::remove_dir(&rdp_dir);
    }
    let _ = fs::remove_dir(dir);
    Ok(removed)
}

pub(crate) fn paths_equivalent(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    #[cfg(windows)]
    {
        ca.to_string_lossy()
            .eq_ignore_ascii_case(&cb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        ca == cb
    }
}

pub fn is_interactive_console() -> bool {
    #[cfg(windows)]
    {
        windows::is_interactive_console()
    }
    #[cfg(not(windows))]
    {
        linux::is_interactive_console()
    }
}

pub(crate) fn read_yes_confirmation(prompt: &str) -> Result<bool, String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    loop {
        print!("{}", prompt);
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        input.read_line(&mut line).map_err(|e| e.to_string())?;
        if parse_yes_no(&line) {
            return Ok(true);
        }
        if matches!(line.trim().to_ascii_lowercase().as_str(), "" | "n" | "no") {
            return Ok(false);
        }
        println!("Enter Y to confirm or N to decline.");
    }
}

pub fn prompt_register_autostart_if_interactive(
    opts: &InstallOptions,
    source_data_dir: &Path,
) -> Result<bool, String> {
    if !is_interactive_console() {
        return Ok(false);
    }
    if std::env::var("SSH_CONNECTION")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return Ok(false);
    }

    #[cfg(windows)]
    let state = windows::inspect_existing_service_state(&opts.service_name);
    #[cfg(not(windows))]
    let state = linux::inspect_existing_service_state(&opts.service_name);

    if state == ServiceInstallState::ManagedCurrent {
        #[cfg(windows)]
        windows::ensure_uninstall_script_if_installed(&opts.service_name);
        return Ok(false);
    }

    let prompt = prompt_text_for_state(state, &opts.service_name);
    if !read_yes_confirmation(&prompt)? {
        if state == ServiceInstallState::ReinstallingManaged {
            return Err("Reinstall cancelled. The installed service was left unchanged.".into());
        }
        return Ok(false);
    }

    install_service(opts, source_data_dir, true)?;
    Ok(true)
}

#[cfg(windows)]
pub use windows::{
    check_port22, install_service, is_current_process_admin, run_cleanup_portable, run_service,
    uninstall_service,
};

#[cfg(not(windows))]
pub use linux::{check_port22, install_service, run_service, uninstall_service};

#[cfg(not(windows))]
pub fn run_cleanup_portable(_args: &[String]) -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_names_install_to_stable_paths() {
        use crate::core::version;
        let legacy_ver = format!("{}.git{}", version::PKG_VERSION, version::BUILD_META);
        for arch in ["x64", "x86"] {
            for ver in [version::FILE_VERSION, version::SEMVER, legacy_ver.as_str()] {
                let portable = format!("dropbear-plus-windows-{arch}-{ver}.exe");
                assert_eq!(
                    installed_filename(&portable),
                    format!("dropbear-plus-windows-{arch}.exe")
                );
                let legacy = format!("dropbear-win-{arch}-{ver}.exe");
                assert_eq!(
                    installed_filename(&legacy),
                    format!("dropbear-plus-windows-{arch}.exe")
                );
            }
        }
        assert!(version::SEMVER.contains("+git."));
        assert!(version::FILE_VERSION.contains("-git."));
        assert_eq!(installed_filename("custom.exe"), "custom.exe");
    }

    #[test]
    fn test_service_binary_path_and_uninstall_cmd() {
        let opts = InstallOptions {
            service_name: "DropbearPlus".to_string(),
            port: 22,
            bind_addr: "0.0.0.0".to_string(),
            data_dir: None,
            elevated_relaunch: false,
        };
        let p = build_service_binary_path(
            Path::new(r"C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe"),
            &opts,
        );
        assert_eq!(
            p,
            r#""C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe" "--service" "DropbearPlus""#
        );

        let opts2 = InstallOptions {
            service_name: "DropbearCustom".to_string(),
            port: 2222,
            bind_addr: "127.0.0.1".to_string(),
            data_dir: Some(PathBuf::from(r"C:\Data\DB")),
            elevated_relaunch: false,
        };
        let p2 = build_service_binary_path(
            Path::new(r"C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe"),
            &opts2,
        );
        assert!(p2.contains(r#""--service" "DropbearCustom""#));
        assert!(p2.contains(r#""--port" "2222""#));
        assert!(p2.contains(r#""--bind" "127.0.0.1""#));
        assert!(p2.contains(r#""--data-dir" "C:\Data\DB""#));

        let inst = default_install_dir();
        let inst_s = inst.to_string_lossy();
        assert!(
            inst_s.ends_with("DropbearPlus") || inst_s.ends_with("dropbear-plus") || inst_s.ends_with("dropbear-plus-lib"),
            "unexpected install dir: {}",
            inst_s
        );

        let cmd = build_uninstall_cmd("dropbear-plus-windows-x64.exe", DEFAULT_SERVICE_NAME);
        assert!(cmd.contains(r#""%~dp0dropbear-plus-windows-x64.exe" --uninstall %*"#));

        assert!(parse_yes_no("y"));
        assert!(parse_yes_no("  Yes\n"));
        assert!(!parse_yes_no("A"));
        assert!(!parse_yes_no("yesterday"));
        assert!(!parse_yes_no("n"));
        assert!(!parse_yes_no(""));

        assert!(
            prompt_text_for_state(ServiceInstallState::ReplacingOther, "DropbearPlus")
                .contains("points to another program")
        );
        assert!(
            prompt_text_for_state(ServiceInstallState::ReinstallingManaged, "DropbearPlus")
                .contains("Uninstall and reinstall")
        );
        assert!(
            prompt_text_for_state(ServiceInstallState::MigratingCurrent, "DropbearPlus")
                .contains("not a managed installation")
        );
    }

    #[test]
    fn test_strict_migrate_conflict_and_purge() {
        let base = std::env::temp_dir().join(format!("db-svc-mig-{}", std::process::id()));
        let src = base.join("src");
        let dst = base.join("dst");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("account.conf"), b"u\nh1\n").unwrap();
        fs::write(src.join("authorized_keys"), b"ssh-ed25519 AAAA\n").unwrap();
        fs::write(src.join("unrelated.txt"), b"keep").unwrap();
        fs::write(src.join("hostkey_ed25519"), b"historical file").unwrap();

        let created = migrate_data_files_strict(&src, &dst).unwrap();
        assert_eq!(created.len(), 2);
        assert!(dst.join("account.conf").is_file());
        assert!(dst.join("authorized_keys").is_file());
        assert!(!dst.join("unrelated.txt").is_file());
        assert!(!dst.join("hostkey_ed25519").exists());

        assert_eq!(migrate_data_files_strict(&src, &dst).unwrap().len(), 0);

        fs::write(src.join("account.conf"), b"u\nh2_different\n").unwrap();
        let err = migrate_data_files_strict(&src, &dst).unwrap_err();
        assert!(err.contains("differs from the portable copy"), "err={}", err);
        assert_eq!(fs::read(dst.join("account.conf")).unwrap(), b"u\nh1\n");

        fs::write(dst.join("hostkey_ed25519"), b"historical file").unwrap();
        fs::create_dir_all(dst.join("rdp")).unwrap();
        fs::write(dst.join("rdp").join("profile.dpapi"), b"sealed-dpapi-blob").unwrap();
        fs::write(dst.join("rdp").join("session-zcode.json"), b"{}").unwrap();
        let purged = purge_known_data_files(&dst).unwrap();
        assert_eq!(purged, 5);
        assert!(!dst.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn shims_follow_published_executable_not_its_backup() {
        let dir = std::env::temp_dir().join(format!("db-shims-{:016x}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let installed = dir.join("dropbear-plus-windows-x64.exe");
        let prev = dir.join("dropbear-plus-windows-x64.exe.prev");
        fs::write(&installed, b"legacy").unwrap();
        ensure_cli_shims_in_dir(&dir, &installed).unwrap();
        fs::rename(&installed, &prev).unwrap();
        fs::write(&installed, b"current").unwrap();
        ensure_cli_shims_in_dir(&dir, &installed).unwrap();
        ensure_cli_shims_in_dir(&dir, &installed).unwrap();
        fs::write(&installed, b"updated in-place").unwrap();
        for name in CLI_SHIM_EXES {
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"updated in-place");
        }
        for (name, arg) in CLI_SHIM_CMDS {
            let cmd = fs::read_to_string(dir.join(name)).unwrap();
            assert!(cmd.contains(&format!(
                "\"%~dp0dropbear-plus-windows-x64.exe\" {} %*",
                arg
            )));
        }
        assert_eq!(fs::read(&prev).unwrap(), b"legacy");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_previous_hook_keeps_existing_config() {
        let dir = std::env::temp_dir().join(format!("db-config-{:016x}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let path = codex_profile_config(&dir);
        assert_eq!(
            path.as_os_str(),
            dir.join(".codex").join("config.toml").as_os_str()
        );
        fs::create_dir(path.parent().unwrap()).unwrap();
        let invalid =
            r#"notify = ["cua-amiya-helper.exe", "turn-ended", "--previous-notify", "invalid json"]"#;
        fs::write(&path, invalid).unwrap();
        assert!(sanitize_codex_config_file(&path)
            .unwrap_err()
            .contains("invalid --previous-notify JSON"));
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_sanitize_codex_config_exponential_notify_and_preserve_inner() {
        let helper = r"C:\Users\Amamiya\Dev-ws\repos\DropbearPlus\vendor\cua\cua-amiya-helper.exe";
        let mut cur: Vec<String> = Vec::new();
        for _ in 0..12 {
            if cur.is_empty() {
                cur = vec![helper.to_string(), "turn-ended".to_string()];
            } else {
                let prev = serde_json::to_string(&cur).unwrap();
                cur = vec![
                    helper.to_string(),
                    "turn-ended".to_string(),
                    "--previous-notify".to_string(),
                    prev,
                ];
            }
        }
        let outer_prev = cur[3].clone();
        let polluted = format!(
            "model = \"gpt-6.2-sol\"\nnotify = ['{}', \"turn-ended\", \"--previous-notify\", '{}']\n\n[mcp_servers.dropbear_plus]\nargs = [\"--mcp\"]\n",
            helper, outer_prev
        );
        assert!(
            polluted.len() > 40_000,
            "expected exponential bloat, got {}",
            polluted.len()
        );
        let (cleaned, depth) = sanitize_codex_config_toml_str(&polluted).unwrap().unwrap();
        assert_eq!(depth, 12);
        assert!(!cleaned.contains("cua-amiya-helper"));
        assert!(!cleaned.contains("notify ="));
        assert!(cleaned.contains("model = \"gpt-6.2-sol\""));
        assert!(cleaned.contains("[mcp_servers.dropbear_plus]"));
        assert!(sanitize_codex_config_toml_str(&cleaned).unwrap().is_none());

        let user_hook = vec!["C:\\Tools\\my-hook.exe".to_string(), "--done".to_string()];
        let wrapped1 = serde_json::to_string(&user_hook).unwrap();
        let wrapped2 = serde_json::to_string(&vec![
            helper.to_string(),
            "turn-ended".to_string(),
            "--previous-notify".to_string(),
            wrapped1,
        ])
        .unwrap();
        let with_inner = format!(
            "model = \"o3\"\nnotify = ['{}', \"turn-ended\", \"--previous-notify\", '{}']\n",
            helper, wrapped2
        );
        let (cleaned2, depth2) = sanitize_codex_config_toml_str(&with_inner).unwrap().unwrap();
        assert_eq!(depth2, 2);
        let doc: toml_edit::DocumentMut = cleaned2.parse().unwrap();
        let actual = doc["notify"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual, user_hook);
    }

    #[test]
    fn test_scm_delete_and_create_race_classifiers() {
        assert_eq!(classify_create_error(1072), Ok(ScmPollOutcome::Retry));
        assert_eq!(classify_create_error(1073), Ok(ScmPollOutcome::Conflict));
        assert_eq!(classify_create_error(5), Err(5));

        assert_eq!(classify_delete_poll_error(1060), Ok(ScmPollOutcome::Done));
        assert_eq!(classify_delete_poll_error(1072), Ok(ScmPollOutcome::Retry));
        assert_eq!(classify_delete_poll_error(5), Err(5));

        let expected =
            r#""C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe" "--service" "DropbearPlus""#;
        assert_eq!(
            classify_delete_poll_open(Some(expected), expected),
            ScmPollOutcome::Retry
        );
        assert_eq!(
            classify_delete_poll_open(Some(&expected.to_ascii_lowercase()), expected),
            ScmPollOutcome::Retry
        );
        assert_eq!(
            classify_delete_poll_open(None, expected),
            ScmPollOutcome::Retry
        );
        assert_eq!(
            classify_delete_poll_open(Some(r#""C:\Other\svc.exe""#), expected),
            ScmPollOutcome::Conflict
        );
    }
}

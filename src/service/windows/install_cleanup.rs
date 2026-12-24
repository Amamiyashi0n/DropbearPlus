//! Only retire files in the managed program directory after publishing all
//! entry points. Never walk a portable bundle, user profile or data directory.
use crate::service::{CLI_SHIM_EXES, INSTALLED_MARKER_FILE};
use crate::core::paths::LEGACY_INSTALLED_MARKER_FILE;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

// Exact legacy bundle contents. Filenames alone do not establish ownership.
// Keep modified launchers, unrelated Node runtimes and unknown versions.
const LEGACY: &[(&str, &str)] = &[
    (
        "cua-mcp.mjs",
        "46dcbf9cd0c2b38aa71af22db8f09a674a71ab53ba39c4cff86a82bfa04131fc",
    ),
    (
        "helper-broker.mjs",
        "3dbf8814cd90d3edf251b1326f6189d689f25323f55c69d9879bf33615b63114",
    ),
    (
        "cua-amiya-host.exe",
        "3f42b12274b353ecb3ec555e6c8d0a43f6c6cb29c3a546179bc12dee4855deb6",
    ),
    (
        "cua-amiya-helper.exe",
        "978003cc9eab90cf23d90e646152406cbf681b09cc78e16164f9e97d5d1fb00a",
    ),
    (
        "node_repl.exe",
        "8ced681094fefa0c44ee49d0889ce5301bbd5d6124e44e9d348445284d54a790",
    ),
];

#[derive(Default, Debug, serde::Serialize)]
pub(crate) struct Cleanup {
    pub previous: usize,
    pub legacy: Vec<String>,
    pub retained: Vec<String>,
    pub pending: Vec<String>,
}

fn is_backup(name: &str, installed: &str) -> bool {
    let Some((exe, suffix)) = name.split_once(".prev") else {
        return false;
    };
    if !exe.eq_ignore_ascii_case(installed) && !CLI_SHIM_EXES.contains(&exe) {
        return false;
    }
    let is_nonce =
        |s: &str| !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if suffix.is_empty() {
        return true;
    }
    let Some(tail) = suffix.strip_prefix('.') else {
        return false;
    };
    match tail.split_once('.') {
        Some((pid, nonce)) => pid.parse::<u32>().is_ok() && is_nonce(nonce),
        None => is_nonce(tail),
    }
}

fn matches_digest(path: &Path, digest: &str) -> io::Result<bool> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()) == digest)
}

pub(crate) fn direct_entry(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

pub(crate) fn managed(dir: &Path) -> io::Result<bool> {
    if !direct_entry(&dir.symlink_metadata()?) {
        return Ok(false);
    }
    for marker in [INSTALLED_MARKER_FILE, LEGACY_INSTALLED_MARKER_FILE] {
        match dir.join(marker).symlink_metadata() {
            Ok(m) if m.is_file() && direct_entry(&m) => return Ok(true),
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

pub(crate) fn sweep(installed: &Path) -> io::Result<Cleanup> {
    sweep_known(installed, LEGACY)
}

fn sweep_known(installed: &Path, known: &[(&str, &str)]) -> io::Result<Cleanup> {
    let dir = installed.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let exe = installed
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut report = Cleanup::default();
    if !managed(dir)? {
        return Ok(report);
    }
    for item in fs::read_dir(dir)? {
        let entry = item?;
        let Some(name) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
            continue;
        };
        let backup = is_backup(&name, exe);
        let legacy = known.iter().find(|(n, _)| *n == name);
        if (!backup && legacy.is_none()) || name.eq_ignore_ascii_case(exe) {
            continue;
        }
        let path = entry.path();
        match path.symlink_metadata() {
            Ok(m) if direct_entry(&m) && m.is_file() => {}
            Ok(_) => {
                report.retained.push(name);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                report.pending.push(format!("{name}: {e}"));
                continue;
            }
        };
        if let Some((_, digest)) = legacy {
            match matches_digest(&path, digest) {
                Ok(true) => {}
                Ok(false) => {
                    report.retained.push(name);
                    continue;
                }
                Err(e) => {
                    report.pending.push(format!("{name}: {e}"));
                    continue;
                }
            }
        }
        match fs::remove_file(&path) {
            Ok(()) if backup => report.previous += 1,
            Ok(()) => report.legacy.push(name),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => report.pending.push(format!("{name}: {e}")),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::refresh_installed_cli;

    #[test]
    fn migration_requires_marker_and_matching_content_and_preserves_user_files() {
        let dir = std::env::temp_dir().join(format!("dbw-clean-{:016x}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("dropbear-plus-windows-x64.exe");
        fs::write(&exe, "main").unwrap();
        let old = dir.join("cua-mcp.mjs");
        fs::write(&old, "original").unwrap();
        let digest = hex::encode(Sha256::digest(b"original"));
        let known = [
            ("cua-mcp.mjs", digest.as_str()),
            ("helper-broker.mjs", digest.as_str()),
        ];
        let preserved = [
            "helper-broker.mjs",
            "custom.exe.prev",
            "cua.exe.prev.keep",
            "cua-mcp.exe.install-backup-123",
            "account.conf",
            "authorized_keys",
            "config.toml",
        ];
        for file in preserved {
            fs::write(dir.join(file), "custom").unwrap();
        }
        let prev = dir.join("cua-mcp.exe.prev.1234.abcde");
        fs::write(&prev, "old image").unwrap();
        fs::create_dir(dir.join("amiya-home")).unwrap();
        assert!(refresh_installed_cli(&exe).is_err());
        assert!(!dir.join("cua-mcp.exe").exists());
        assert_eq!(sweep_known(&exe, &known).unwrap().previous, 0);
        assert!(old.exists() && prev.exists());
        fs::write(dir.join(INSTALLED_MARKER_FILE), "").unwrap();
        let report = sweep_known(&exe, &known).unwrap();
        assert_eq!(report.previous, 1);
        assert_eq!(report.legacy, ["cua-mcp.mjs"]);
        assert_eq!(report.retained, ["helper-broker.mjs"]);
        assert!(!old.exists() && !prev.exists());
        assert!(sweep_known(&exe, &known).unwrap().legacy.is_empty());
        for file in preserved {
            assert_eq!(fs::read(dir.join(file)).unwrap(), b"custom");
        }
        assert!(dir.join("amiya-home").is_dir());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn publish_before_cleanup_and_refresh_after_replacement() {
        let dir = std::env::temp_dir().join(format!("dbw-cli-{:016x}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("dropbear-plus-windows-x64.exe");
        let shim = dir.join("cua-mcp.exe");
        let prev = dir.join("dropbear-plus-windows-x64.exe.prev");
        fs::write(dir.join(INSTALLED_MARKER_FILE), "").unwrap();
        fs::write(&exe, "one").unwrap();
        fs::write(&prev, "backup").unwrap();
        fs::create_dir(&shim).unwrap();
        assert!(refresh_installed_cli(&exe).is_err());
        assert!(prev.exists());
        fs::remove_dir(&shim).unwrap();
        assert_eq!(refresh_installed_cli(&exe).unwrap().previous, 1);
        assert_eq!(fs::read(&shim).unwrap(), b"one");
        fs::rename(&exe, &prev).unwrap();
        fs::write(&exe, "two").unwrap();
        assert_eq!(refresh_installed_cli(&exe).unwrap().previous, 1);
        assert_eq!(fs::read(&shim).unwrap(), b"two");
        assert_eq!(refresh_installed_cli(&exe).unwrap().previous, 0);
        fs::remove_dir_all(dir).unwrap();
    }
}

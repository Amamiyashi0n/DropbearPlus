//! Virtual filesystem, permission checks, Windows-safe path sanitization, MIME and date helpers.

use super::config::{normalize_vpath, CopypartyConfig, Perms, ShareWho, VolumeSpec};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const WIN_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Clone, Debug)]
pub struct MountedVolume {
    pub real_root: PathBuf,
    pub vpath: String,
    pub access: BTreeMap<String, Perms>,
    pub flags: BTreeMap<String, String>,
}

impl MountedVolume {
    pub fn from_spec(spec: &VolumeSpec) -> Result<Self, String> {
        let canonical = fs::canonicalize(&spec.real_path).unwrap_or_else(|_| spec.real_path.clone());
        Ok(Self {
            real_root: canonical,
            vpath: spec.vpath.clone(),
            access: spec.access.clone(),
            flags: spec.flags.clone(),
        })
    }

    pub fn has_flag(&self, key: &str) -> bool {
        self.flags.contains_key(key)
    }

    pub fn perms_for(&self, user: &str, cfg: &CopypartyConfig) -> Perms {
        let mut p = Perms::NONE;
        if let Some(anon) = self.access.get("*") {
            p.merge(*anon);
        }
        if user != "*" {
            if let Some(auth) = self.access.get("@auth") {
                p.merge(*auth);
            }
            if let Some(u) = self.access.get(user) {
                p.merge(*u);
            }
        }
        if !cfg.enable_del || self.has_flag("nodel") {
            p.delete = false;
        }
        if !cfg.enable_mv || self.has_flag("nomv") {
            p.move_ = false;
        }
        p
    }
}

#[derive(Clone, Debug)]
pub struct Vfs {
    pub volumes: Vec<MountedVolume>,
}

#[derive(Clone, Debug)]
pub struct VfsMatch {
    pub volume: MountedVolume,
    /// Relative normalized path inside the matched volume (`""` for volume root).
    pub rem: String,
    /// Effective permissions for the current user.
    pub perms: Perms,
    /// If non-empty and this is a share, restricts access to these filenames under share root.
    pub share_files: Option<Vec<String>>,
    /// Set when resolved through a share URL prefix.
    pub share_key: Option<String>,
    /// Virtual path prefix before `rem` (e.g. `s/mykey` for a share, or `volume.vpath`).
    pub req_vtop: String,
}

impl Vfs {
    pub fn from_config(cfg: &CopypartyConfig) -> Result<Self, String> {
        let mut volumes = Vec::with_capacity(cfg.volumes.len());
        for spec in &cfg.volumes {
            volumes.push(MountedVolume::from_spec(spec)?);
        }
        // Longest mount prefix first for deterministic matching.
        volumes.sort_by(|a, b| b.vpath.len().cmp(&a.vpath.len()).then_with(|| a.vpath.cmp(&b.vpath)));
        Ok(Self { volumes })
    }

    pub fn match_volume(&self, vpath: &str) -> Option<(&MountedVolume, String)> {
        let norm = normalize_vpath(vpath);
        for vol in &self.volumes {
            if vol.vpath.is_empty() {
                return Some((vol, norm));
            }
            if norm == vol.vpath {
                return Some((vol, String::new()));
            }
            if let Some(rest) = norm.strip_prefix(&vol.vpath) {
                if let Some(rem) = rest.strip_prefix('/') {
                    return Some((vol, rem.to_string()));
                }
            }
        }
        None
    }

    pub fn resolve(&self, vpath: &str, user: &str, cfg: &CopypartyConfig) -> Option<VfsMatch> {
        let (vol, rem) = self.match_volume(vpath)?;
        let perms = vol.perms_for(user, cfg);
        Some(VfsMatch {
            volume: vol.clone(),
            rem,
            perms,
            share_files: None,
            share_key: None,
            req_vtop: vol.vpath.clone(),
        })
    }

    /// Child virtual mount names directly beneath `parent_vpath`.
    pub fn virtual_children(&self, parent_vpath: &str, user: &str, cfg: &CopypartyConfig) -> Vec<(String, Perms)> {
        let parent = normalize_vpath(parent_vpath);
        let mut seen: BTreeMap<String, Perms> = BTreeMap::new();
        for vol in &self.volumes {
            if vol.vpath.is_empty() {
                continue;
            }
            let tail = if parent.is_empty() {
                Some(vol.vpath.as_str())
            } else {
                vol.vpath
                    .strip_prefix(&parent)
                    .and_then(|s| s.strip_prefix('/'))
            };
            let Some(rest) = tail else {
                continue;
            };
            let Some(child) = rest.split('/').next().filter(|s| !s.is_empty()) else {
                continue;
            };
            let p = vol.perms_for(user, cfg);
            if p.any_access() {
                seen.entry(child.to_string())
                    .and_modify(|existing| existing.merge(p))
                    .or_insert(p);
            }
        }
        seen.into_iter().collect()
    }

    pub fn readable_mounts(&self, user: &str, cfg: &CopypartyConfig) -> Vec<String> {
        let mut out = Vec::new();
        for vol in &self.volumes {
            if vol.perms_for(user, cfg).read {
                out.push(if vol.vpath.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{}/", vol.vpath)
                });
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn writable_mounts(&self, user: &str, cfg: &CopypartyConfig) -> Vec<String> {
        let mut out = Vec::new();
        for vol in &self.volumes {
            if vol.perms_for(user, cfg).write {
                out.push(if vol.vpath.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{}/", vol.vpath)
                });
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn admin_mounts(&self, user: &str, cfg: &CopypartyConfig) -> Vec<String> {
        let mut out = Vec::new();
        for vol in &self.volumes {
            if vol.perms_for(user, cfg).admin {
                out.push(if vol.vpath.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{}/", vol.vpath)
                });
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn can_create_share(&self, vol: &MountedVolume, user: &str, cfg: &CopypartyConfig) -> bool {
        if !cfg.enable_shares || user == "*" {
            return false;
        }
        match cfg.shr_who {
            ShareWho::Disabled => false,
            ShareWho::Auth => true,
            ShareWho::Admin => vol.perms_for(user, cfg).admin,
        }
    }
}

/// Sanitize a single uploaded/created filename so it cannot traverse or hit Windows reserved names.
pub fn sanitize_filename(raw: &str) -> Result<String, String> {
    let cleaned = raw
        .replace('\0', "")
        .replace('\\', "/");
    let base = cleaned
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        return Err("invalid filename".to_string());
    }
    let mut out = String::with_capacity(base.len());
    for ch in base.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (ch as u32) < 32 {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_end_matches(|c| c == '.' || c == ' ').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("invalid filename after sanitization".to_string());
    }
    let stem = trimmed.split('.').next().unwrap_or("").trim().to_ascii_lowercase();
    let final_name = if WIN_RESERVED_NAMES.contains(&stem.as_str()) {
        format!("_{}", trimmed)
    } else {
        trimmed.to_string()
    };
    Ok(final_name)
}

/// Strictly decode and sanitize a request virtual path, rejecting `..` traversal attempts.
pub fn sanitize_request_vpath(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("null byte in path".to_string());
    }
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("path traversal rejected".to_string());
        }
        if cfg!(windows) && seg.contains(':') {
            return Err("invalid colon in path segment".to_string());
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// Join `root` with a sanitized relative path and prove the resulting path stays inside `root`.
/// Handles both existing paths (canonicalized) and not-yet-created targets (canonicalizes deepest existing ancestor).
pub fn resolve_safe_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let clean_rel = sanitize_request_vpath(rel)?;
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut joined = canon_root.clone();
    if !clean_rel.is_empty() {
        for seg in clean_rel.split('/') {
            joined.push(seg);
        }
    }
    if joined.exists() || joined.symlink_metadata().is_ok() {
        let canon = fs::canonicalize(&joined)
            .map_err(|e| format!("cannot resolve '{}': {}", clean_rel, e))?;
        if !path_starts_with_safe(&canon, &canon_root) {
            return Err("resolved path escapes volume root".to_string());
        }
        return Ok(canon);
    }
    // Walk up until we find an existing ancestor, then verify that ancestor stays within root.
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = joined.as_path();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            return Err("cannot determine safe ancestor directory".to_string());
        };
        tail.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return Err("path escapes filesystem root".to_string());
        };
        probe = parent;
    }
    let mut verified = fs::canonicalize(probe)
        .map_err(|e| format!("cannot resolve ancestor '{}': {}", clean_rel, e))?;
    if !path_starts_with_safe(&verified, &canon_root) {
        return Err("parent path escapes volume root".to_string());
    }
    for seg in tail.into_iter().rev() {
        for c in Path::new(&seg).components() {
            match c {
                Component::Normal(n) => verified.push(n),
                _ => return Err("unsafe component in target path".to_string()),
            }
        }
    }
    Ok(verified)
}

fn path_starts_with_safe(child: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let c = child.to_string_lossy().trim_start_matches(r"\\?\").to_ascii_lowercase();
        let r = root.to_string_lossy().trim_start_matches(r"\\?\").to_ascii_lowercase();
        let r_trim = r.trim_end_matches(['\\', '/']);
        if c == r_trim {
            return true;
        }
        c.strip_prefix(r_trim)
            .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    }
    #[cfg(not(windows))]
    {
        child.starts_with(root)
    }
}

/// Convert a full path inside a volume back to its normalized relative path.
pub fn relative_to_root(root: &Path, target: &Path) -> Option<String> {
    let rel = target.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        if let Component::Normal(s) = c {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    Some(parts.join("/"))
}

pub fn vjoin(a: &str, b: &str) -> String {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    match (a.is_empty(), b.is_empty()) {
        (true, true) => String::new(),
        (true, false) => b.to_string(),
        (false, true) => a.to_string(),
        (false, false) => format!("{}/{}", a, b),
    }
}

pub fn vsplit(vp: &str) -> (String, String) {
    let clean = vp.trim_matches('/');
    if let Some((dir, name)) = clean.rsplit_once('/') {
        (dir.to_string(), name.to_string())
    } else {
        (String::new(), clean.to_string())
    }
}

pub fn is_dotfile(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

pub fn read_dothidden(dir: &Path) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Ok(text) = fs::read_to_string(dir.join(".hidden")) {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
    }
    set
}

pub fn meta_mtime_unix(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Set file last-modified time (Unix seconds). Implemented on Windows via `SetFileTime`.
pub fn set_file_mtime(path: &Path, unix_secs: u64) {
    if unix_secs == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;
        if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
            // Windows FILETIME epoch is 1601-01-01 (11_644_473_600s before Unix epoch), 100ns ticks.
            let ticks = unix_secs.saturating_add(11_644_473_600).saturating_mul(10_000_000);
            let ft = FILETIME {
                dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            unsafe {
                let _ = SetFileTime(file.as_raw_handle(), std::ptr::null(), std::ptr::null(), &ft);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (path, unix_secs);
    }
}

/// Pure-Rust civil date/time from Unix timestamp (UTC) using Howard Hinnant's algorithm.
pub fn unix_to_ymdhms(secs: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = (sod / 3_600) as u32;
    let min = ((sod % 3_600) / 60) as u32;
    let sec = (sod % 60) as u32;
    let dow = ((days + 4).rem_euclid(7)) as u32; // 0=Sun..6=Sat

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d, hour, min, sec, dow)
}

pub fn format_datetime(secs: u64) -> String {
    let (y, m, d, hh, mm, ss, _) = unix_to_ymdhms(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
}

pub fn format_http_date(secs: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, m, d, hh, mm, ss, dow) = unix_to_ymdhms(secs);
    let day_name = DAYS[dow as usize % 7];
    let mon_name = MONTHS[(m.saturating_sub(1)) as usize % 12];
    format!("{day_name}, {d:02} {mon_name} {y:04} {hh:02}:{mm:02}:{ss:02} GMT")
}

pub fn format_iso_date(secs: u64) -> String {
    let (y, m, d, hh, mm, ss, _) = unix_to_ymdhms(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub fn humansize(sz: u64, terse: bool) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut val = sz as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    let num = if idx == 0 {
        format!("{sz}")
    } else if val >= 100.0 {
        format!("{val:.0}")
    } else if val >= 10.0 {
        format!("{val:.1}")
    } else {
        format!("{val:.2}")
    };
    let num = if num.contains('.') {
        num.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        num
    };
    if terse {
        format!("{}{}", num, &UNITS[idx][..1])
    } else {
        format!("{} {}", num, UNITS[idx])
    }
}

pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_decode_form(raw: &str) -> String {
    percent_decode(&raw.replace('+', " "))
}

pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@') {
            if b == b'&' || b == b'+' || b == b';' || b == b'=' {
                out.push_str(&format!("%{:02X}", b));
            } else {
                out.push(b as char);
            }
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn guess_mime(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "txt" | "log" | "conf" | "cfg" | "ini" | "toml" | "yaml" | "yml" | "csv" | "rs" | "py"
        | "c" | "h" | "cpp" | "hpp" | "go" | "java" | "ts" | "tsx" | "jsx" | "sh" | "bat"
        | "cmd" | "ps1" | "sql" | "diff" | "patch" => "text/plain; charset=utf-8",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "xz" => "application/x-xz",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "exe" | "dll" | "bin" | "iso" | "img" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 32 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Escape JSON for safe inclusion inside `<script>` tags (matches copyparty's `json_hesc`).
pub fn json_hesc(raw_json: &str) -> String {
    raw_json
        .replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('&', r"\u0026")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename_and_traversal() {
        assert_eq!(sanitize_filename("../../evil/foo.txt").unwrap(), "foo.txt");
        assert_eq!(sanitize_filename(r"C:\tmp\CON.txt").unwrap(), "_CON.txt");
        assert_eq!(sanitize_filename("normal_file.tar.gz").unwrap(), "normal_file.tar.gz");
        assert!(sanitize_filename("..").is_err());
        assert!(sanitize_request_vpath("a/../../etc/passwd").is_err());
        assert_eq!(sanitize_request_vpath("/a/b//c/").unwrap(), "a/b/c");
    }

    #[test]
    fn test_resolve_safe_path_blocks_escape() {
        let root = std::env::temp_dir().join(format!("cp-vfs-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(root.join("sub")).unwrap();
        let ok = resolve_safe_path(&root, "sub/newfile.txt").unwrap();
        assert!(ok.ends_with("newfile.txt"));
        assert!(resolve_safe_path(&root, "../escape").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_dates_and_sizes() {
        assert_eq!(format_datetime(0), "1970-01-01 00:00:00");
        assert_eq!(format_http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(format_datetime(1700000000), "2023-11-14 22:13:20");
        assert_eq!(humansize(0, false), "0 B");
        assert_eq!(humansize(2048, false), "2 KiB");
        assert_eq!(humansize(1536, true), "1.5K");
    }
}

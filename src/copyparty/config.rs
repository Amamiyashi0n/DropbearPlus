//! CLI and INI configuration parsing for embedded copyparty HTTP/WebDAV server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_PORT: u16 = 3923;
pub const DEFAULT_BIND: &str = "0.0.0.0";
pub const DEFAULT_SHR_PREFIX: &str = "/s";
pub const COPYPARTY_COMPAT_VERSION: &str = "1.20.29-rs";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perms {
    pub read: bool,
    pub write: bool,
    pub move_: bool,
    pub delete: bool,
    pub get: bool,
    pub upget: bool,
    pub dot: bool,
    pub admin: bool,
    pub html: bool,
}

impl Perms {
    pub const NONE: Self = Self {
        read: false,
        write: false,
        move_: false,
        delete: false,
        get: false,
        upget: false,
        dot: false,
        admin: false,
        html: false,
    };

    pub const READ_ONLY: Self = Self {
        read: true,
        write: false,
        move_: false,
        delete: false,
        get: true,
        upget: false,
        dot: false,
        admin: false,
        html: false,
    };

    pub const FULL_ADMIN: Self = Self {
        read: true,
        write: true,
        move_: true,
        delete: true,
        get: true,
        upget: false,
        dot: true,
        admin: true,
        html: true,
    };

    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut p = Self::NONE;
        for ch in spec.trim().chars() {
            match ch {
                'r' => p.read = true,
                'w' => p.write = true,
                'm' => p.move_ = true,
                'd' => p.delete = true,
                'g' => p.get = true,
                'G' => {
                    p.upget = true;
                    p.get = true;
                }
                '.' => p.dot = true,
                'h' => p.html = true,
                'a' => {
                    p.admin = true;
                    p.read = true;
                    p.write = true;
                    p.move_ = true;
                    p.delete = true;
                    p.dot = true;
                    p.get = true;
                }
                'A' => {
                    p = Self::FULL_ADMIN;
                }
                _ => {
                    return Err(format!("unknown permission flag '{}' in '{}'", ch, spec));
                }
            }
        }
        Ok(p)
    }

    pub fn to_flag_string(&self) -> String {
        let mut s = String::new();
        if self.read { s.push('r'); }
        if self.write { s.push('w'); }
        if self.move_ { s.push('m'); }
        if self.delete { s.push('d'); }
        if self.get && !self.upget { s.push('g'); }
        if self.upget { s.push('G'); }
        if self.dot { s.push('.'); }
        if self.admin { s.push('a'); }
        if self.html { s.push('h'); }
        s
    }

    pub fn to_vec(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.read { out.push("read"); }
        if self.write { out.push("write"); }
        if self.move_ { out.push("move"); }
        if self.delete { out.push("delete"); }
        if self.dot { out.push("dot"); }
        if self.get { out.push("get"); }
        if self.upget { out.push("upget"); }
        if self.admin { out.push("admin"); }
        out
    }

    pub fn any_access(&self) -> bool {
        self.read || self.write || self.get || self.admin
    }

    pub fn merge(&mut self, other: Perms) {
        self.read |= other.read;
        self.write |= other.write;
        self.move_ |= other.move_;
        self.delete |= other.delete;
        self.get |= other.get;
        self.upget |= other.upget;
        self.dot |= other.dot;
        self.admin |= other.admin;
        self.html |= other.html;
    }

    pub fn intersect(&self, other: Perms) -> Perms {
        Perms {
            read: self.read && other.read,
            write: self.write && other.write,
            move_: self.move_ && other.move_,
            delete: self.delete && other.delete,
            get: self.get && other.get,
            upget: self.upget && other.upget,
            dot: self.dot && other.dot,
            admin: self.admin && other.admin,
            html: self.html && other.html,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSpec {
    pub username: String,
    pub secret: String,
}

#[derive(Clone, Debug)]
pub struct VolumeSpec {
    pub real_path: PathBuf,
    /// Normalized virtual mount path without leading/trailing slash (`""` for root `/`).
    pub vpath: String,
    /// Maps username (`"*"` for anonymous) -> permissions.
    pub access: BTreeMap<String, Perms>,
    /// Per-volume flags (e.g. `e2d`, `e2t`, `nozip`, `nodel`, `nomv`, `nocp`, `nosub`, `dedup`, `nodedup`, `nohtml`).
    pub flags: BTreeMap<String, String>,
}

impl VolumeSpec {
    pub fn has_flag(&self, key: &str) -> bool {
        self.flags.contains_key(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareWho {
    Disabled,
    Auth,
    Admin,
}

#[derive(Clone, Debug)]
pub struct CopypartyConfig {
    pub bind_addr: String,
    pub port: u16,
    pub volumes: Vec<VolumeSpec>,
    pub accounts: Vec<AccountSpec>,
    pub reuse_dropbear_account: bool,
    pub dropbear_data_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub server_name: String,
    pub browser_title: String,
    pub theme: String,
    pub lang: String,
    pub shr_prefix: String,
    pub enable_shares: bool,
    pub shr_who: ShareWho,
    pub enable_dav: bool,
    pub dav_inf: bool,
    pub enable_zip: bool,
    pub enable_tarcmp: bool,
    pub enable_del: bool,
    pub enable_mv: bool,
    pub enable_cp: bool,
    pub enable_dots: bool,
    pub enable_index: bool,
    pub enable_dedup: bool,
    pub force_js: bool,
    pub localtime: bool,
    pub dotpart: bool,
    pub txt_max_kib: usize,
    pub max_conns: usize,
    pub max_upload_bytes: Option<u64>,
    pub quiet: bool,
    pub anon_default_perms: Option<Perms>,
    pub show_help: bool,
    pub show_version: bool,
}

impl Default for CopypartyConfig {
    fn default() -> Self {
        Self {
            bind_addr: DEFAULT_BIND.to_string(),
            port: DEFAULT_PORT,
            volumes: Vec::new(),
            accounts: Vec::new(),
            reuse_dropbear_account: false,
            dropbear_data_dir: None,
            data_dir: None,
            server_name: "DropbearPlus copyparty".to_string(),
            browser_title: "copyparty".to_string(),
            theme: "0".to_string(),
            lang: "eng".to_string(),
            shr_prefix: DEFAULT_SHR_PREFIX.to_string(),
            enable_shares: true,
            shr_who: ShareWho::Auth,
            enable_dav: true,
            dav_inf: false,
            enable_zip: true,
            enable_tarcmp: true,
            enable_del: true,
            enable_mv: true,
            enable_cp: true,
            enable_dots: false,
            enable_index: true,
            enable_dedup: true,
            force_js: false,
            localtime: false,
            dotpart: true,
            txt_max_kib: 1024,
            max_conns: 256,
            max_upload_bytes: None,
            quiet: false,
            anon_default_perms: None,
            show_help: false,
            show_version: false,
        }
    }
}

pub fn help_text() -> String {
    format!(
        "DropbearPlus embedded copyparty ({COPYPARTY_COMPAT_VERSION})\n\
         Pure-Rust HTTP/1.1 + WebDAV + up2k resumable upload server with embedded copyparty web UI.\n\n\
         Usage: dropbear-plus --copyparty [options]\n\n\
         Network & identity:\n\
         \x20 -i, --bind <addr>              Listen address (default: {DEFAULT_BIND})\n\
         \x20 -p, --port <port>              Listen port (default: {DEFAULT_PORT})\n\
         \x20 -a <user:pass>                 Add account (repeatable; accepts pbkdf2-sha256$... hash)\n\
         \x20 --reuse-dropbear-account       Trust DropbearPlus account.conf as admin user\n\
         \x20 --dropbear-data-dir <dir>      Override DropbearPlus data dir for account.conf\n\
         \x20 --data-dir <dir>               State dir for index, recent uploads, shares, salts\n\
         \x20 -c <file.conf>                 Load copyparty-style INI config ([global]/[accounts]/[/vpath])\n\n\
         Volumes & permissions:\n\
         \x20 -v <src:dst:perms[:flags]>     Mount directory (repeatable; supports C:\\path:dst:rw,alice:A)\n\
         \x20                                Perms: r(read) w(write) m(move) d(del) g(get) G(upget) .(dot) a(admin) A(all)\n\
         \x20 --anon-perms <perms>           Default anonymous perms when -v omits perms (default: r)\n\
         \x20 -e2d                           Enable persistent file index & search (default: on)\n\
         \x20 --no-index                     Disable file index & search\n\
         \x20 --no-dedup                     Disable SHA-512 up2k deduplication\n\
         \x20 --no-dav                       Disable WebDAV methods\n\
         \x20 --dav-inf                      Allow WebDAV PROPFIND Depth: infinity\n\
         \x20 --no-zip                       Disable streaming zip/tar downloads\n\
         \x20 --no-tarcmp                    Disable .tar.gz compression\n\
         \x20 --no-del / --no-mv / --no-cp   Disable delete / move / copy operations\n\
         \x20 --no-shr                       Disable share links\n\
         \x20 --shr <prefix>                 Share URL prefix (default: /s)\n\
         \x20 --shr-who <auth|a>             Who can create shares (default: auth)\n\
         \x20 --dots                         Allow dotfiles by default on mounts without explicit perms\n\
         \x20 --max-upload <bytes>           Optional per-file upload size limit\n\
         \x20 --max-conns <N>                Max concurrent HTTP connections (default: 256)\n\n\
         UI options:\n\
         \x20 --name <text>                  Server display name\n\
         \x20 --title <text>                 Browser window title\n\
         \x20 --lang <eng|chi>               Default UI language (default: eng)\n\
         \x20 --theme <id>                   Default theme class (default: 0)\n\
         \x20 --force-js                     Embed initial directory listing directly into HTML\n\
         \x20 --localtime                    Format timestamps in local time (default: UTC)\n\
         \x20 --txt-max <KiB>                Max text/markdown size for inline viewer (default: 1024)\n\
         \x20 -q, --quiet                    Suppress per-request access logs\n\
         \x20 -V, --version                  Print version and exit\n\
         \x20 -h, --help                     Print this help and exit\n"
    )
}

pub fn normalize_vpath(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        let s = seg.trim();
        if s.is_empty() || s == "." || s == ".." {
            continue;
        }
        parts.push(s);
    }
    parts.join("/")
}

/// Split a `-v` spec on `:` without splitting Windows drive letters like `C:\foo`.
pub fn split_volume_spec(spec: &str) -> Vec<String> {
    let bytes = spec.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let is_win_drive = i == start + 1
                && bytes[start].is_ascii_alphabetic()
                && bytes
                    .get(i + 1)
                    .is_none_or(|&b| b == b'\\' || b == b'/');
            if is_win_drive {
                i += 1;
                continue;
            }
            parts.push(spec[start..i].to_string());
            start = i + 1;
        }
        i += 1;
    }
    parts.push(spec[start..].to_string());
    parts
}

/// Parse access rules like `rw`, `r,alice:rwmda`, or `rw,bob:rwm`.
pub fn parse_access_rules(spec: &str) -> Result<BTreeMap<String, Perms>, String> {
    let mut out = BTreeMap::new();
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(out);
    }
    // Check if spec is a bare copyparty perm string for anonymous or comma-separated rules.
    for entry in trimmed.split(',') {
        let token = entry.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((perms_part, users_part)) = token.split_once(':') {
            // Support both `user:perms` (Dropbear-friendly) and `perms:user` (copyparty-style).
            let (user, perm_str) = if is_perm_string(perms_part) && !is_perm_string(users_part) {
                (users_part.trim(), perms_part.trim())
            } else if is_perm_string(users_part) {
                (perms_part.trim(), users_part.trim())
            } else {
                // Default to copyparty order `perms:user`.
                (users_part.trim(), perms_part.trim())
            };
            if user.is_empty() {
                return Err(format!("empty username in access rule '{}'", token));
            }
            let p = Perms::parse(perm_str)?;
            out.entry(user.to_string()).or_default().merge(p);
        } else {
            let p = Perms::parse(token)?;
            out.entry("*".to_string()).or_default().merge(p);
        }
    }
    Ok(out)
}

fn is_perm_string(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| matches!(c, 'r' | 'w' | 'm' | 'd' | 'g' | 'G' | '.' | 'a' | 'A' | 'h'))
}

pub fn parse_volume_spec(spec: &str, default_anon: Perms, has_accounts: bool, default_dots: bool) -> Result<VolumeSpec, String> {
    let parts = split_volume_spec(spec);
    let real_str = parts.first().map(|s| s.trim()).unwrap_or("");
    if real_str.is_empty() {
        return Err(format!("empty source path in -v '{}'", spec));
    }
    let vpath = parts
        .get(1)
        .map(|s| normalize_vpath(s))
        .unwrap_or_default();

    let mut access: BTreeMap<String, Perms> = BTreeMap::new();
    let mut flags = BTreeMap::new();
    let mut explicit_perms = false;

    if parts.len() >= 3 {
        // Supports both copyparty `-v src:dst:r:rwmda,alice:c,e2d,nodedup`
        // and user-first `-v src:dst:r,alice:rwmda` / `-v src:dst:r:alice:rwmda`.
        let mut idx = 2usize;
        while idx < parts.len() {
            let s = parts[idx].trim();
            if s.is_empty() {
                idx += 1;
                continue;
            }
            if let Some(rest) = s.strip_prefix("c,") {
                parse_vol_flags(rest, &mut flags);
                idx += 1;
                continue;
            }
            if looks_like_vol_flags(s) {
                parse_vol_flags(s, &mut flags);
                idx += 1;
                continue;
            }
            // Handle split `user:perms` pair where `split_volume_spec` separated on `:`.
            if let Some((anon_or_left, user_name)) = s.split_once(',') {
                if is_perm_string(anon_or_left.trim())
                    && !user_name.trim().is_empty()
                    && !user_name.contains('=')
                {
                    // Could be copyparty `rwmda,alice,bob` (perms followed by users)
                    // OR `r,alice:rwmda` (split across `s` and `parts[idx + 1]`).
                    if let Some(next_tok) = parts.get(idx + 1).map(|x| x.trim()) {
                        if is_perm_string(next_tok)
                            && !looks_like_vol_flags(next_tok)
                            && !next_tok.starts_with("c,")
                        {
                            // `r,alice` + `rwmda`
                            let p_anon = Perms::parse(anon_or_left.trim())?;
                            access.entry("*".to_string()).or_default().merge(p_anon);
                            let p_user = Perms::parse(next_tok)?;
                            access.entry(user_name.trim().to_string()).or_default().merge(p_user);
                            explicit_perms = true;
                            idx += 2;
                            continue;
                        }
                    }
                    // copyparty `rwmda,alice,bob`
                    let p = Perms::parse(anon_or_left.trim())?;
                    for u in user_name.split(',').map(str::trim).filter(|u| !u.is_empty()) {
                        access.entry(u.to_string()).or_default().merge(p);
                    }
                    explicit_perms = true;
                    idx += 1;
                    continue;
                }
            }
            if !is_perm_string(s) {
                if let Some(next_tok) = parts.get(idx + 1).map(|x| x.trim()) {
                    if is_perm_string(next_tok) {
                        let p = Perms::parse(next_tok)?;
                        for u in s.split(',').map(str::trim).filter(|u| !u.is_empty()) {
                            access.entry(u.to_string()).or_default().merge(p);
                        }
                        explicit_perms = true;
                        idx += 2;
                        continue;
                    }
                }
            }
            for (u, p) in parse_access_rules(s)? {
                access.entry(u).or_default().merge(p);
            }
            explicit_perms = true;
            idx += 1;
        }
    }

    if !explicit_perms {
        let mut anon = default_anon;
        if default_dots {
            anon.dot = true;
        }
        access.insert("*".to_string(), anon);
        if has_accounts {
            let mut adm = Perms::FULL_ADMIN;
            if default_dots {
                adm.dot = true;
            }
            access.entry("@auth".to_string()).or_insert(adm);
        }
    }

    Ok(VolumeSpec {
        real_path: PathBuf::from(real_str),
        vpath,
        access,
        flags,
    })
}

fn looks_like_vol_flags(s: &str) -> bool {
    let first = s.split(',').next().unwrap_or("").trim();
    let key = first.split('=').next().unwrap_or("");
    matches!(
        key,
        "e2d"
            | "e2t"
            | "nozip"
            | "nodel"
            | "nomv"
            | "nocp"
            | "nosub"
            | "dedup"
            | "nodedup"
            | "nohtml"
            | "fk"
            | "dk"
            | "dks"
            | "nodot"
            | "nosrch"
            | "nodupe"
    )
}

fn parse_vol_flags(raw: &str, flags: &mut BTreeMap<String, String>) {
    for tok in raw.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            flags.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        } else {
            flags.insert(t.to_ascii_lowercase(), "1".to_string());
        }
    }
}

pub fn parse_account_spec(spec: &str) -> Result<AccountSpec, String> {
    let (u, s) = spec
        .split_once(':')
        .ok_or_else(|| format!("invalid -a account '{}' (expected user:password)", spec))?;
    let username = u.trim();
    if username.is_empty() || username == "*" || username.starts_with('@') || username.contains('\n') || username.contains('\r') {
        return Err(format!("invalid account username '{}'", username));
    }
    if s.is_empty() {
        return Err(format!("empty password for account '{}'", username));
    }
    Ok(AccountSpec {
        username: username.to_string(),
        secret: s.to_string(),
    })
}

pub fn load_config_file(path: &Path, cfg: &mut CopypartyConfig) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read config '{}': {}", path.display(), e))?;
    #[derive(PartialEq)]
    enum Section {
        None,
        Global,
        Accounts,
        Volume(String),
    }
    let mut section = Section::None;
    let mut cur_vol: Option<VolumeSpec> = None;

    let flush_vol = |cur: &mut Option<VolumeSpec>, out: &mut Vec<VolumeSpec>| {
        if let Some(v) = cur.take() {
            out.push(v);
        }
    };

    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            flush_vol(&mut cur_vol, &mut cfg.volumes);
            let name = inner.trim();
            section = match name.to_ascii_lowercase().as_str() {
                "global" => Section::Global,
                "accounts" => Section::Accounts,
                _ => {
                    let vp = normalize_vpath(name);
                    Section::Volume(vp)
                }
            };
            continue;
        }

        match &section {
            Section::None => {
                return Err(format!(
                    "{}:{}: entry outside [global]/[accounts]/[/vpath] section",
                    path.display(),
                    line_no + 1
                ));
            }
            Section::Global => {
                let (k, v) = if let Some((k, v)) = line.split_once(':') {
                    (k.trim(), v.trim())
                } else if let Some((k, v)) = line.split_once('=') {
                    (k.trim(), v.trim())
                } else {
                    (line, "true")
                };
                match k.to_ascii_lowercase().as_str() {
                    "p" | "port" => {
                        cfg.port = v.parse().map_err(|_| format!("invalid port '{}' at line {}", v, line_no + 1))?;
                    }
                    "i" | "bind" => cfg.bind_addr = v.to_string(),
                    "name" => cfg.server_name = v.to_string(),
                    "title" | "bname" => cfg.browser_title = v.to_string(),
                    "theme" => cfg.theme = v.to_string(),
                    "lang" => cfg.lang = v.to_string(),
                    "data-dir" | "data_dir" => cfg.data_dir = Some(PathBuf::from(v)),
                    "reuse-dropbear-account" | "reuse_dropbear_account" => {
                        cfg.reuse_dropbear_account = parse_bool(v);
                    }
                    "dropbear-data-dir" => cfg.dropbear_data_dir = Some(PathBuf::from(v)),
                    "e2d" => cfg.enable_index = parse_bool(v),
                    "no-index" => cfg.enable_index = !parse_bool(v),
                    "no-dedup" => cfg.enable_dedup = !parse_bool(v),
                    "no-dav" => cfg.enable_dav = !parse_bool(v),
                    "dav-inf" => cfg.dav_inf = parse_bool(v),
                    "no-zip" => cfg.enable_zip = !parse_bool(v),
                    "no-tarcmp" => cfg.enable_tarcmp = !parse_bool(v),
                    "no-del" => cfg.enable_del = !parse_bool(v),
                    "no-mv" => cfg.enable_mv = !parse_bool(v),
                    "no-cp" => cfg.enable_cp = !parse_bool(v),
                    "no-shr" => cfg.enable_shares = !parse_bool(v),
                    "shr" => cfg.shr_prefix = normalize_shr_prefix(v),
                    "shr-who" => cfg.shr_who = parse_shr_who(v)?,
                    "dots" => cfg.enable_dots = parse_bool(v),
                    "force-js" => cfg.force_js = parse_bool(v),
                    "localtime" => cfg.localtime = parse_bool(v),
                    "quiet" | "q" => cfg.quiet = parse_bool(v),
                    "txt-max" => {
                        cfg.txt_max_kib = v.parse().map_err(|_| format!("invalid txt-max '{}' at line {}", v, line_no + 1))?;
                    }
                    "max-conns" => {
                        cfg.max_conns = v.parse().map_err(|_| format!("invalid max-conns '{}' at line {}", v, line_no + 1))?;
                    }
                    "max-upload" => {
                        cfg.max_upload_bytes = Some(v.parse().map_err(|_| format!("invalid max-upload '{}' at line {}", v, line_no + 1))?);
                    }
                    "anon-perms" => {
                        cfg.anon_default_perms = Some(Perms::parse(v)?);
                    }
                    other => {
                        return Err(format!("{}:{}: unknown [global] key '{}'", path.display(), line_no + 1, other));
                    }
                }
            }
            Section::Accounts => {
                let normalized = line.replace('=', ":");
                cfg.accounts.push(parse_account_spec(&normalized)?);
            }
            Section::Volume(vp) => {
                let vol = cur_vol.get_or_insert_with(|| VolumeSpec {
                    real_path: PathBuf::new(),
                    vpath: vp.clone(),
                    access: BTreeMap::new(),
                    flags: BTreeMap::new(),
                });
                if vol.real_path.as_os_str().is_empty() && !line.starts_with("accs:") && !line.starts_with("flags:") {
                    vol.real_path = PathBuf::from(line);
                } else if let Some(rest) = line.strip_prefix("flags:") {
                    parse_vol_flags(rest, &mut vol.flags);
                } else if let Some(rest) = line.strip_prefix("accs:") {
                    for tok in rest.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                        for (u, p) in parse_access_rules(tok)? {
                            vol.access.entry(u).or_default().merge(p);
                        }
                    }
                } else if let Some((k, v)) = line.split_once(':') {
                    let ks = k.trim();
                    let vs = v.trim();
                    if ks.eq_ignore_ascii_case("path") {
                        vol.real_path = PathBuf::from(vs);
                    } else if is_perm_string(ks) {
                        let p = Perms::parse(ks)?;
                        for u in vs.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            vol.access.entry(u.to_string()).or_default().merge(p);
                        }
                    } else if is_perm_string(vs) {
                        let p = Perms::parse(vs)?;
                        vol.access.entry(ks.to_string()).or_default().merge(p);
                    } else {
                        vol.flags.insert(ks.to_ascii_lowercase(), vs.to_string());
                    }
                } else if looks_like_vol_flags(line) {
                    parse_vol_flags(line, &mut vol.flags);
                } else {
                    vol.flags.insert(line.to_ascii_lowercase(), "1".to_string());
                }
            }
        }
    }
    flush_vol(&mut cur_vol, &mut cfg.volumes);
    Ok(())
}

fn parse_bool(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "y"
    )
}

pub fn normalize_shr_prefix(raw: &str) -> String {
    let vp = normalize_vpath(raw);
    if vp.is_empty() {
        DEFAULT_SHR_PREFIX.to_string()
    } else {
        format!("/{}", vp)
    }
}

fn parse_shr_who(raw: &str) -> Result<ShareWho, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auth" | "u" | "user" => Ok(ShareWho::Auth),
        "a" | "admin" => Ok(ShareWho::Admin),
        "no" | "off" | "none" | "disabled" => Ok(ShareWho::Disabled),
        _ => Err(format!("invalid --shr-who value '{}' (expected auth, a, or off)", raw)),
    }
}

pub fn parse_args(args: &[String]) -> Result<CopypartyConfig, String> {
    let mut cfg = CopypartyConfig::default();
    let mut raw_vols: Vec<String> = Vec::new();
    let mut config_files: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                cfg.show_help = true;
                return Ok(cfg);
            }
            "-V" | "--version" => {
                cfg.show_version = true;
                return Ok(cfg);
            }
            "-p" | "--port" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --port")?;
                cfg.port = v.parse().map_err(|_| format!("invalid port '{}'", v))?;
            }
            "-i" | "--bind" => {
                i += 1;
                cfg.bind_addr = args.get(i).ok_or("missing value for --bind")?.clone();
            }
            "-a" | "--account" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for -a <user:pass>")?;
                cfg.accounts.push(parse_account_spec(v)?);
            }
            "-v" | "--vol" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for -v <src:dst:perms>")?;
                raw_vols.push(v.clone());
            }
            "-c" | "--config" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for -c <file.conf>")?;
                config_files.push(PathBuf::from(v));
            }
            "--reuse-dropbear-account" => cfg.reuse_dropbear_account = true,
            "--dropbear-data-dir" => {
                i += 1;
                cfg.dropbear_data_dir = Some(PathBuf::from(
                    args.get(i).ok_or("missing value for --dropbear-data-dir")?,
                ));
            }
            "--data-dir" => {
                i += 1;
                cfg.data_dir = Some(PathBuf::from(
                    args.get(i).ok_or("missing value for --data-dir")?,
                ));
            }
            "--anon-perms" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --anon-perms")?;
                cfg.anon_default_perms = Some(Perms::parse(v)?);
            }
            "-e2d" => cfg.enable_index = true,
            "-e2t" => cfg.enable_index = true,
            "--no-index" => cfg.enable_index = false,
            "--no-dedup" => cfg.enable_dedup = false,
            "--no-dav" => cfg.enable_dav = false,
            "--dav-inf" => cfg.dav_inf = true,
            "--no-zip" => cfg.enable_zip = false,
            "--no-tarcmp" => cfg.enable_tarcmp = false,
            "--no-del" => cfg.enable_del = false,
            "--no-mv" => cfg.enable_mv = false,
            "--no-cp" => cfg.enable_cp = false,
            "--no-shr" => cfg.enable_shares = false,
            "--shr" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --shr")?;
                cfg.shr_prefix = normalize_shr_prefix(v);
            }
            "--shr-who" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --shr-who")?;
                cfg.shr_who = parse_shr_who(v)?;
            }
            "--dots" => cfg.enable_dots = true,
            "--name" => {
                i += 1;
                cfg.server_name = args.get(i).ok_or("missing value for --name")?.clone();
            }
            "--title" => {
                i += 1;
                cfg.browser_title = args.get(i).ok_or("missing value for --title")?.clone();
            }
            "--theme" => {
                i += 1;
                cfg.theme = args.get(i).ok_or("missing value for --theme")?.clone();
            }
            "--lang" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --lang")?;
                if !matches!(v.as_str(), "eng" | "chi") {
                    return Err(format!("unsupported --lang '{}' (embedded: eng, chi)", v));
                }
                cfg.lang = v.clone();
            }
            "--force-js" => cfg.force_js = true,
            "--localtime" => cfg.localtime = true,
            "--txt-max" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --txt-max")?;
                cfg.txt_max_kib = v.parse().map_err(|_| format!("invalid --txt-max '{}'", v))?;
            }
            "--max-conns" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --max-conns")?;
                cfg.max_conns = v.parse().map_err(|_| format!("invalid --max-conns '{}'", v))?;
                if cfg.max_conns == 0 {
                    return Err("--max-conns must be >= 1".to_string());
                }
            }
            "--max-upload" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --max-upload")?;
                cfg.max_upload_bytes = Some(
                    v.parse()
                        .map_err(|_| format!("invalid --max-upload '{}'", v))?,
                );
            }
            "-q" | "--quiet" => cfg.quiet = true,
            other => {
                return Err(format!("unknown copyparty option '{}'", other));
            }
        }
        i += 1;
    }

    for cf in &config_files {
        load_config_file(cf, &mut cfg)?;
    }

    let has_accounts = !cfg.accounts.is_empty() || cfg.reuse_dropbear_account;
    let default_anon = cfg.anon_default_perms.unwrap_or(Perms::READ_ONLY);

    for spec in &raw_vols {
        cfg.volumes
            .push(parse_volume_spec(spec, default_anon, has_accounts, cfg.enable_dots)?);
    }

    // Ensure config-file volumes with empty access get safe defaults.
    for vol in &mut cfg.volumes {
        if vol.real_path.as_os_str().is_empty() {
            return Err(format!("volume '/{}' is missing a filesystem path", vol.vpath));
        }
        if vol.access.is_empty() {
            let mut anon = default_anon;
            if cfg.enable_dots {
                anon.dot = true;
            }
            vol.access.insert("*".to_string(), anon);
            if has_accounts {
                vol.access.insert("@auth".to_string(), Perms::FULL_ADMIN);
            }
        }
    }

    if cfg.volumes.is_empty() {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut access: BTreeMap<String, Perms> = BTreeMap::new();
        let mut anon = default_anon;
        if cfg.enable_dots {
            anon.dot = true;
        }
        access.insert("*".to_string(), anon);
        if has_accounts {
            access.insert("@auth".to_string(), Perms::FULL_ADMIN);
        }
        cfg.volumes.push(VolumeSpec {
            real_path: cwd,
            vpath: String::new(),
            access,
            flags: BTreeMap::new(),
        });
    }

    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_windows_drive_volume() {
        assert_eq!(
            split_volume_spec(r"C:\data\pub:files:rw,alice:rwmda"),
            vec![r"C:\data\pub", "files", "rw,alice", "rwmda"]
        );
        assert_eq!(
            split_volume_spec(r"D:/share::r"),
            vec![r"D:/share", "", "r"]
        );
        assert_eq!(split_volume_spec("/tmp/a:sub:rw"), vec!["/tmp/a", "sub", "rw"]);
    }

    #[test]
    fn test_parse_volume_and_perms() {
        let v = parse_volume_spec(r"C:\srv\data:share:r:alice:rwmda:c,e2d,nodedup", Perms::NONE, true, false).unwrap();
        assert_eq!(v.real_path, PathBuf::from(r"C:\srv\data"));
        assert_eq!(v.vpath, "share");
        assert!(v.access["*"].read && !v.access["*"].write);
        assert!(v.access["alice"].admin && v.access["alice"].delete);
        assert!(v.has_flag("e2d"));
        assert!(v.has_flag("nodedup"));
    }

    #[test]
    fn test_parse_config_file() {
        let path = std::env::temp_dir().join(format!("cp-cfg-test-{}.conf", std::process::id()));
        let text = "\
[global]
port: 8089
bind: 127.0.0.1
no-dav: true
shr-who: a

[accounts]
alice: secret1

[/docs]
/tmp
accs: r; alice:rwmda
flags: nodedup
";
        std::fs::write(&path, text).unwrap();
        let cfg = parse_args(&["-c".into(), path.to_string_lossy().into_owned()]).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(cfg.port, 8089);
        assert_eq!(cfg.bind_addr, "127.0.0.1");
        assert!(!cfg.enable_dav);
        assert_eq!(cfg.shr_who, ShareWho::Admin);
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].username, "alice");
        assert_eq!(cfg.volumes.len(), 1);
        assert_eq!(cfg.volumes[0].vpath, "docs");
        assert!(cfg.volumes[0].access["*"].read);
        assert!(cfg.volumes[0].access["alice"].admin);
        assert!(cfg.volumes[0].has_flag("nodedup"));
    }
}

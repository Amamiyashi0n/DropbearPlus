//! Embedded pure-Rust copyparty HTTP/1.1 + WebDAV + up2k file server.

pub mod archive;
pub mod assets;
pub mod auth;
pub mod config;
pub mod http;
pub mod state;
pub mod vfs;

use auth::AuthManager;
use config::{help_text, parse_args, CopypartyConfig, COPYPARTY_COMPAT_VERSION};
use http::ServerCtx;
use serde_json::{json, Value};
use state::{normalize_share_key, random_share_key, ShareRecord, StateStore};
use std::collections::HashSet;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Semaphore};
use vfs::{now_unix, percent_encode_component, vsplit, Vfs};

pub fn is_copyparty_command(trimmed: &str) -> bool {
    trimmed == "copyparty"
        || trimmed.starts_with("copyparty ")
        || trimmed.starts_with("copyparty\t")
}

pub fn run_copyparty_cli(args: &[String]) -> i32 {
    let cfg = match parse_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("copyparty: {e}");
            return 2;
        }
    };
    if cfg.show_help {
        print!("{}", help_text());
        return 0;
    }
    if cfg.show_version {
        println!("copyparty {COPYPARTY_COMPAT_VERSION} (embedded in {})", crate::agent::SERVER_VERSION);
        return 0;
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("copyparty: failed to start runtime: {e}");
            return 1;
        }
    };
    match rt.block_on(run_server(cfg, async {
        let _ = tokio::signal::ctrl_c().await;
    })) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("copyparty: fatal: {e}");
            1
        }
    }
}

pub fn run_copyparty_command_line(line: &str, cwd: Option<&std::path::Path>) -> crate::win_runas::RunasOutput {
    let args = split_cli_line(line);
    let tail = if args.first().is_some_and(|s| s == "copyparty") {
        &args[1..]
    } else {
        &args[..]
    };
    let mut cfg = match parse_args(tail) {
        Ok(c) => c,
        Err(e) => {
            return crate::win_runas::RunasOutput {
                stdout: Vec::new(),
                stderr: format!("copyparty: {e}\n").into_bytes(),
                exit_code: 2,
            };
        }
    };
    if cfg.show_help {
        return crate::win_runas::RunasOutput {
            stdout: help_text().into_bytes(),
            stderr: Vec::new(),
            exit_code: 0,
        };
    }
    if cfg.show_version {
        return crate::win_runas::RunasOutput {
            stdout: format!("copyparty {COPYPARTY_COMPAT_VERSION} (embedded in {})\n", crate::agent::SERVER_VERSION).into_bytes(),
            stderr: Vec::new(),
            exit_code: 0,
        };
    }
    if let Some(dir) = cwd {
        if !tail.iter().any(|a| a == "-v" || a == "--vol" || a == "-c" || a == "--config") {
            if cfg.volumes.len() == 1 && cfg.volumes[0].vpath.is_empty() {
                cfg.volumes[0].real_path = dir.to_path_buf();
            }
        }
    }
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            return crate::win_runas::RunasOutput {
                stdout: Vec::new(),
                stderr: format!("copyparty: runtime error: {e}\n").into_bytes(),
                exit_code: 1,
            };
        }
    };
    match rt.block_on(run_server(cfg, async {
        let _ = tokio::signal::ctrl_c().await;
    })) {
        Ok(()) => crate::win_runas::RunasOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit_code: 0,
        },
        Err(e) => crate::win_runas::RunasOutput {
            stdout: Vec::new(),
            stderr: format!("copyparty: {e}\n").into_bytes(),
            exit_code: 1,
        },
    }
}

fn resolve_state_dir(cfg: &CopypartyConfig) -> PathBuf {
    if let Some(ref d) = cfg.data_dir {
        return d.clone();
    }
    if let Ok(base) = crate::account::resolve_data_dir(cfg.dropbear_data_dir.clone()) {
        return base.join("copyparty");
    }
    std::env::temp_dir().join("dropbear-copyparty")
}

pub async fn build_server_ctx(cfg: CopypartyConfig) -> Result<Arc<ServerCtx>, String> {
    let mut vfs = Vfs::from_config(&cfg)?;
    let auth = AuthManager::new(
        &cfg.accounts,
        cfg.reuse_dropbear_account,
        cfg.dropbear_data_dir.clone(),
    )?;
    if cfg.reuse_dropbear_account {
        if let Some(db_user) = auth.dropbear_username() {
            for vol in &mut vfs.volumes {
                vol.access
                    .entry(db_user.clone())
                    .or_insert(config::Perms::FULL_ADMIN);
            }
        }
    }
    let state_dir = resolve_state_dir(&cfg);
    let state = Arc::new(StateStore::open(
        state_dir,
        cfg.enable_index,
        cfg.enable_dedup,
        cfg.dotpart,
    )?);

    // Background initial scan of mounted volumes when indexing is enabled.
    if cfg.enable_index {
        let st = state.clone();
        let vols: Vec<(String, PathBuf)> = vfs
            .volumes
            .iter()
            .map(|v| (v.vpath.clone(), v.real_root.clone()))
            .collect();
        tokio::task::spawn_blocking(move || {
            for (vp, root) in vols {
                let _ = st.scan_volume(&vp, &root);
            }
        });
    }

    Ok(Arc::new(ServerCtx {
        cfg,
        vfs,
        auth,
        state,
        cache_ts: now_unix().to_string(),
    }))
}

pub async fn run_server<F>(cfg: CopypartyConfig, shutdown: F) -> Result<(), String>
where
    F: Future<Output = ()> + Send,
{
    let bind_addr: SocketAddr = format!("{}:{}", cfg.bind_addr, cfg.port)
        .parse()
        .or_else(|_| format!("[{}]:{}", cfg.bind_addr, cfg.port).parse())
        .map_err(|e| format!("invalid bind address '{}:{}': {e}", cfg.bind_addr, cfg.port))?;
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|e| format!("failed to bind {bind_addr}: {e}"))?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let ctx = build_server_ctx(cfg).await?;

    eprintln!(
        "[copyparty {COPYPARTY_COMPAT_VERSION}] listening on http://{local_addr}/ (dav={} index={} dedup={} shares={})",
        ctx.cfg.enable_dav, ctx.cfg.enable_index, ctx.cfg.enable_dedup, ctx.cfg.enable_shares
    );
    for v in &ctx.vfs.volumes {
        let mp = if v.vpath.is_empty() { "/".to_string() } else { format!("/{}/", v.vpath) };
        let rules: Vec<String> = v
            .access
            .iter()
            .map(|(u, p)| format!("{u}:{}", p.to_flag_string()))
            .collect();
        eprintln!("  mount {mp} -> {} [{}]", v.real_root.display(), rules.join(", "));
    }

    run_server_with_listener(listener, ctx, shutdown).await
}

pub async fn run_server_with_listener<F>(
    listener: TcpListener,
    ctx: Arc<ServerCtx>,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send,
{
    let gate = Arc::new(Semaphore::new(ctx.cfg.max_conns.max(1)));
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                ctx.state.persist_index();
                break;
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(e) => {
                        eprintln!("[copyparty] accept error: {e}");
                        continue;
                    }
                };
                let Ok(permit) = gate.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let c = ctx.clone();
                tokio::spawn(async move {
                    http::handle_connection(stream, peer, c).await;
                    drop(permit);
                });
            }
        }
    }
    Ok(())
}

struct InProcessHandle {
    local_addr: SocketAddr,
    ctx: Arc<ServerCtx>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl InProcessHandle {
    fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct DetachedHandle {
    pid: u32,
    bind_addr: String,
    port: u16,
    data_dir: Option<PathBuf>,
    volumes: Vec<String>,
    child: Child,
}

/// Lifecycle controller used by MCP (`dropbear_copyparty`) to start/query/stop
/// the embedded copyparty server without blocking the JSON-RPC stdio loop.
#[derive(Default)]
pub struct ManagedCopyparty {
    in_process: Option<InProcessHandle>,
    detached: Option<DetachedHandle>,
}

impl Drop for ManagedCopyparty {
    fn drop(&mut self) {
        // Only stop in-process servers when the MCP session ends; detached servers outlive it.
        if let Some(mut h) = self.in_process.take() {
            h.stop();
        }
    }
}

impl ManagedCopyparty {
    fn display_url(addr: SocketAddr) -> String {
        let host = match addr.ip() {
            std::net::IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            std::net::IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_string(),
            std::net::IpAddr::V6(ip) => format!("[{ip}]"),
            std::net::IpAddr::V4(ip) => ip.to_string(),
        };
        format!("http://{host}:{}/", addr.port())
    }

    pub fn start_in_process(&mut self, cfg: CopypartyConfig) -> Result<Value, String> {
        if self.in_process.is_some() {
            return Err("an in-process copyparty server is already running; call action='stop' first".to_string());
        }
        let bind_addr: SocketAddr = format!("{}:{}", cfg.bind_addr, cfg.port)
            .parse()
            .or_else(|_| format!("[{}]:{}", cfg.bind_addr, cfg.port).parse())
            .map_err(|e| format!("invalid bind address '{}:{}': {e}", cfg.bind_addr, cfg.port))?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("failed to build copyparty runtime: {e}"))?;
        let (listener, ctx) = rt.block_on(async {
            let listener = TcpListener::bind(bind_addr)
                .await
                .map_err(|e| format!("failed to bind {bind_addr}: {e}"))?;
            let ctx = build_server_ctx(cfg).await?;
            Ok::<_, String>((listener, ctx))
        })?;
        let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let ctx_thread = ctx.clone();
        let thread = std::thread::Builder::new()
            .name("copyparty-mcp".to_string())
            .spawn(move || {
                let _ = rt.block_on(run_server_with_listener(listener, ctx_thread, async move {
                    let _ = shutdown_rx.await;
                }));
            })
            .map_err(|e| format!("failed to spawn copyparty thread: {e}"))?;

        self.in_process = Some(InProcessHandle {
            local_addr,
            ctx,
            shutdown_tx: Some(shutdown_tx),
            thread: Some(thread),
        });
        Ok(self.status_json())
    }

    pub fn start_detached(&mut self, cli_args: &[String], bind_addr: &str, port: u16, data_dir: Option<PathBuf>, volumes: Vec<String>) -> Result<Value, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot locate current executable: {e}"))?;
        let mut cmd = Command::new(&exe);
        cmd.arg("--copyparty")
            .args(cli_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    let _ = libc::setsid();
                    Ok(())
                });
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn detached copyparty ({}): {e}", exe.display()))?;
        let pid = child.id();

        // Wait briefly for TCP listener readiness (best-effort when port != 0).
        let mut ready = false;
        if port != 0 {
            let probe_ip = match bind_addr {
                "" | "0.0.0.0" => "127.0.0.1",
                "::" | "[::]" => "::1",
                other => other.trim_matches(|c| c == '[' || c == ']'),
            };
            let target = format!("{probe_ip}:{port}")
                .parse::<SocketAddr>()
                .or_else(|_| format!("[{probe_ip}]:{port}").parse::<SocketAddr>());
            if let Ok(sock_addr) = target {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    if let Ok(Some(st)) = child.try_wait() {
                        return Err(format!("detached copyparty exited immediately ({st})"));
                    }
                    if std::net::TcpStream::connect_timeout(&sock_addr, Duration::from_millis(120)).is_ok() {
                        ready = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("detached copyparty exited immediately ({st})"));
        }

        let host_disp = match bind_addr {
            "" | "0.0.0.0" => "127.0.0.1",
            "::" | "[::]" => "[::1]",
            other => other,
        };
        let url = format!("http://{host_disp}:{port}/");
        self.detached = Some(DetachedHandle {
            pid,
            bind_addr: bind_addr.to_string(),
            port,
            data_dir,
            volumes: volumes.clone(),
            child,
        });
        Ok(json!({
            "ok": true,
            "running": true,
            "mode": "detached",
            "pid": pid,
            "bind": bind_addr,
            "port": port,
            "ready": ready,
            "url": url,
            "mounts": volumes,
            "version": COPYPARTY_COMPAT_VERSION,
        }))
    }

    pub fn stop(&mut self) -> Value {
        let mut stopped_in_process = false;
        let mut stopped_detached_pid: Option<u32> = None;
        if let Some(mut h) = self.in_process.take() {
            h.stop();
            stopped_in_process = true;
        }
        if let Some(mut d) = self.detached.take() {
            let _ = d.child.kill();
            let _ = d.child.wait();
            stopped_detached_pid = Some(d.pid);
        }
        json!({
            "ok": true,
            "running": false,
            "stopped_in_process": stopped_in_process,
            "stopped_detached_pid": stopped_detached_pid,
        })
    }

    pub fn status_json(&mut self) -> Value {
        if let Some(ref h) = self.in_process {
            let (indexed, up2k_active, shares) = h.ctx.state.get_index_stats();
            let (ups, dls) = h.ctx.state.snapshot_transfers();
            let mounts: Vec<Value> = h
                .ctx
                .vfs
                .volumes
                .iter()
                .map(|v| {
                    let mp = if v.vpath.is_empty() { "/".to_string() } else { format!("/{}/", v.vpath) };
                    let rules: Vec<String> = v
                        .access
                        .iter()
                        .map(|(u, p)| format!("{u}:{}", p.to_flag_string()))
                        .collect();
                    json!({
                        "vpath": mp,
                        "real_path": v.real_root.to_string_lossy(),
                        "access": rules,
                    })
                })
                .collect();
            return json!({
                "ok": true,
                "running": true,
                "mode": "in-process",
                "version": COPYPARTY_COMPAT_VERSION,
                "listen": h.local_addr.to_string(),
                "port": h.local_addr.port(),
                "url": Self::display_url(h.local_addr),
                "state_dir": h.ctx.state.state_dir.to_string_lossy(),
                "dav": h.ctx.cfg.enable_dav,
                "index": h.ctx.cfg.enable_index,
                "dedup": h.ctx.cfg.enable_dedup,
                "shares_enabled": h.ctx.cfg.enable_shares,
                "mounts": mounts,
                "stats": {
                    "indexed": indexed,
                    "up2k_active": up2k_active,
                    "shares": shares,
                    "active_uploads": ups.len(),
                    "active_downloads": dls.len(),
                },
            });
        }
        if let Some(ref mut d) = self.detached {
            let alive = d.child.try_wait().ok().flatten().is_none();
            if alive {
                let host_disp = match d.bind_addr.as_str() {
                    "" | "0.0.0.0" => "127.0.0.1",
                    "::" | "[::]" => "[::1]",
                    other => other,
                };
                return json!({
                    "ok": true,
                    "running": true,
                    "mode": "detached",
                    "pid": d.pid,
                    "version": COPYPARTY_COMPAT_VERSION,
                    "bind": d.bind_addr,
                    "port": d.port,
                    "url": format!("http://{host_disp}:{}/", d.port),
                    "data_dir": d.data_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "mounts": d.volumes,
                });
            }
            self.detached = None;
        }
        json!({
            "ok": true,
            "running": false,
            "version": COPYPARTY_COMPAT_VERSION,
        })
    }

    fn require_in_process(&self) -> Result<&InProcessHandle, String> {
        self.in_process
            .as_ref()
            .ok_or_else(|| "no in-process copyparty server is running (call action='start' with detached=false)".to_string())
    }

    pub fn scan(&self) -> Result<Value, String> {
        let h = self.require_in_process()?;
        let mut results = Vec::new();
        for v in &h.ctx.vfs.volumes {
            let count = h.ctx.state.scan_volume(&v.vpath, &v.real_root);
            let mp = if v.vpath.is_empty() { "/".to_string() } else { format!("/{}/", v.vpath) };
            results.push(json!({ "vpath": mp, "indexed": count }));
        }
        Ok(json!({ "ok": true, "volumes": results }))
    }

    pub fn list_shares(&self) -> Result<Value, String> {
        let h = self.require_in_process()?;
        let base_url = Self::display_url(h.local_addr);
        let shr_prefix = h.ctx.cfg.shr_prefix.trim_matches('/');
        let items: Vec<Value> = h
            .ctx
            .state
            .list_shares(None)
            .into_iter()
            .map(|s| {
                let fn_suf = if s.files.len() == 1 { percent_encode_component(&s.files[0]) } else { String::new() };
                json!({
                    "key": s.key,
                    "url": format!("{base_url}{shr_prefix}/{}/{fn_suf}", s.key),
                    "vpath": format!("/{}", s.vpath),
                    "files": s.files,
                    "perms": s.perms,
                    "has_password": !s.pw_hash.is_empty(),
                    "owner": s.owner,
                    "created_at": s.created_at,
                    "expires_at": s.expires_at,
                })
            })
            .collect();
        Ok(json!({ "ok": true, "shares": items }))
    }

    pub fn create_share(
        &self,
        key: Option<&str>,
        vpaths: &[String],
        perms: &str,
        password: &str,
        expires_minutes: u64,
    ) -> Result<Value, String> {
        let h = self.require_in_process()?;
        if !h.ctx.cfg.enable_shares {
            return Err("shares are disabled on this copyparty instance".to_string());
        }
        if vpaths.is_empty() {
            return Err("provide at least one path in 'paths'".to_string());
        }
        let skey = match key.map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => normalize_share_key(k)?,
            None => random_share_key(),
        };
        let (vp, files) = if vpaths.len() == 1 && vpaths[0].ends_with('/') {
            (config::normalize_vpath(&vpaths[0]), Vec::new())
        } else {
            let mut base = String::new();
            let mut fns = Vec::new();
            for item in vpaths {
                let norm = config::normalize_vpath(item);
                let (d, f) = vsplit(&norm);
                if base.is_empty() {
                    base = d;
                } else if base != d {
                    return Err("all paths in a single share must share the same parent directory".to_string());
                }
                if !f.is_empty() {
                    fns.push(f);
                }
            }
            (base, fns)
        };
        if h.ctx.vfs.match_volume(&vp).is_none() {
            return Err(format!("source path '/{vp}' does not match any mounted volume"));
        }
        let parsed_perms = config::Perms::parse(perms)?;
        if !parsed_perms.any_access() {
            return Err("share perms must grant at least one access flag (e.g. 'r', 'rg', 'rw')".to_string());
        }
        let now = now_unix();
        let rec = ShareRecord {
            key: skey.clone(),
            pw_hash: h.ctx.state.hash_share_password(password),
            vpath: vp.clone(),
            perms: parsed_perms.to_flag_string(),
            files: files.clone(),
            owner: "mcp".to_string(),
            created_at: now,
            expires_at: if expires_minutes == 0 {
                0
            } else {
                now.saturating_add(expires_minutes.saturating_mul(60))
            },
        };
        h.ctx.state.create_share(rec.clone())?;
        let base_url = Self::display_url(h.local_addr);
        let shr_prefix = h.ctx.cfg.shr_prefix.trim_matches('/');
        let fn_suf = if files.len() == 1 { percent_encode_component(&files[0]) } else { String::new() };
        Ok(json!({
            "ok": true,
            "key": skey,
            "url": format!("{base_url}{shr_prefix}/{skey}/{fn_suf}"),
            "vpath": format!("/{vp}"),
            "files": files,
            "perms": rec.perms,
            "has_password": !rec.pw_hash.is_empty(),
            "expires_at": rec.expires_at,
        }))
    }

    pub fn delete_share(&self, key: &str) -> Result<Value, String> {
        let h = self.require_in_process()?;
        h.ctx.state.delete_share(key, "mcp", true)?;
        Ok(json!({ "ok": true, "deleted": key }))
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Value, String> {
        let h = self.require_in_process()?;
        if !h.ctx.cfg.enable_index {
            return Err("file index is disabled on this copyparty instance".to_string());
        }
        let allowed: HashSet<String> = h.ctx.vfs.volumes.iter().map(|v| v.vpath.clone()).collect();
        let (hits, trunc) = h.ctx.state.search(&allowed, query, limit.clamp(1, 1000));
        Ok(json!({ "ok": true, "hits": hits, "trunc": trunc }))
    }

    pub fn recent_uploads(&self, filter: &str, limit: usize) -> Result<Value, String> {
        let h = self.require_in_process()?;
        let allowed: HashSet<String> = h.ctx.vfs.volumes.iter().map(|v| v.vpath.clone()).collect();
        let items: Vec<Value> = h
            .ctx
            .state
            .recent_uploads(&allowed, filter, limit.clamp(1, 1000))
            .into_iter()
            .map(|e| {
                json!({
                    "vpath": format!("/{}", e.vpath()),
                    "size": e.size,
                    "lmod": e.lmod,
                    "uploaded_at": e.at,
                    "user": e.user,
                    "ip": e.ip,
                })
            })
            .collect();
        Ok(json!({ "ok": true, "uploads": items }))
    }
}

fn split_cli_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_tok = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' { in_single = false; } else { cur.push(c); }
        } else if in_double {
            if c == '"' {
                in_double = false;
            } else if c == '\\' {
                if let Some(&next) = chars.peek() {
                    if matches!(next, '"' | '\\') {
                        cur.push(chars.next().unwrap());
                    } else {
                        cur.push(c);
                    }
                } else {
                    cur.push(c);
                }
            } else {
                cur.push(c);
            }
        } else {
            match c {
                '\'' => { in_single = true; has_tok = true; }
                '"' => { in_double = true; has_tok = true; }
                ' ' | '\t' | '\r' | '\n' => {
                    if has_tok {
                        args.push(std::mem::take(&mut cur));
                        has_tok = false;
                    }
                }
                _ => { cur.push(c); has_tok = true; }
            }
        }
    }
    if has_tok {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;

    async fn read_http_response_framed(s: &mut TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let hdr_end = loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut tmp))
                .await
                .expect("timeout reading HTTP headers")
                .unwrap();
            assert!(n > 0, "unexpected EOF before HTTP headers completed");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let hdr_text = String::from_utf8_lossy(&buf[..hdr_end]).to_ascii_lowercase();
        if hdr_text.contains("transfer-encoding: chunked") {
            loop {
                if buf[hdr_end..].windows(5).any(|w| w == b"0\r\n\r\n") || buf[hdr_end..].starts_with(b"0\r\n\r\n") {
                    break;
                }
                let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut tmp))
                    .await
                    .expect("timeout reading chunked body")
                    .unwrap();
                if n == 0 { break; }
                buf.extend_from_slice(&tmp[..n]);
            }
            return buf;
        }
        let cl = hdr_text
            .lines()
            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
            .unwrap_or(0);
        while buf.len() < hdr_end + cl {
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut tmp))
                .await
                .expect("timeout reading HTTP body")
                .unwrap();
            if n == 0 { break; }
            buf.extend_from_slice(&tmp[..n]);
        }
        buf
    }

    async fn http_req(addr: SocketAddr, raw: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        let buf = read_http_response_framed(&mut s).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn http_req_bytes(addr: SocketAddr, raw: &[u8]) -> Vec<u8> {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(raw).await.unwrap();
        s.flush().await.unwrap();
        read_http_response_framed(&mut s).await
    }

    #[test]
    fn test_end_to_end_http_webdav_up2k_share_zip() {
        let dir = std::env::temp_dir().join(format!("cp-e2e-{:016x}", rand::random::<u64>()));
        let vol_dir = dir.join("files");
        let state_dir = dir.join("state");
        std::fs::create_dir_all(&vol_dir).unwrap();
        std::fs::write(vol_dir.join("readme.md"), b"# Hello DropbearWin\n\n**works**\n").unwrap();

        let cfg = parse_args(&[
            "-i".into(), "127.0.0.1".into(),
            "-p".into(), "0".into(),
            "-a".into(), "admin:secret".into(),
            "-v".into(), format!("{}:/:r,admin:rwmda.", vol_dir.display()),
            "--data-dir".into(), state_dir.to_string_lossy().into_owned(),
            "--quiet".into(),
        ]).unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let ctx = build_server_ctx(cfg).await.unwrap();
            let (tx, rx) = oneshot::channel::<()>();
            let srv = tokio::spawn(run_server_with_listener(listener, ctx, async move {
                let _ = rx.await;
            }));

            // 1. Embedded web UI HTML + static gzip asset + sha512.hw.js + marked.js
            let browser = http_req(addr, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(browser.starts_with("HTTP/1.1 200 OK"), "{browser}");
            assert!(browser.contains("browser.js"));
            assert!(browser.contains("readme.md"));

            let js_gz = http_req_bytes(addr, b"GET /.cpr/w/browser.js HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n").await;
            let js_str = String::from_utf8_lossy(&js_gz[..js_gz.len().min(300)]);
            assert!(js_str.starts_with("HTTP/1.1 200 OK"));
            assert!(js_str.contains("Content-Encoding: gzip"));

            let hw = http_req(addr, "GET /.cpr/w/deps/sha512.hw.js HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(hw.starts_with("HTTP/1.1 200 OK"));
            assert!(hw.contains("hashwasm"));

            let mk = http_req(addr, "GET /.cpr/w/deps/marked.js HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(mk.starts_with("HTTP/1.1 200 OK"));
            assert!(mk.contains("marked"));

            // 2. JSON ?ls and Range download
            let ls = http_req(addr, "GET /?ls HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(ls.contains("\"readme.md\""));

            let rng = http_req(addr, "GET /readme.md HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=0-6\r\nConnection: close\r\n\r\n").await;
            assert!(rng.starts_with("HTTP/1.1 206 Partial Content"));
            assert!(rng.ends_with("# Hello"));

            // 3. Markdown viewer (?v)
            let md = http_req(addr, "GET /readme.md?v HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(md.starts_with("HTTP/1.1 200 OK"));
            assert!(md.contains("Hello DropbearWin"));

            // 4. Streaming ZIP download
            let zip = http_req_bytes(addr, b"GET /?zip=crc HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(zip.starts_with(b"HTTP/1.1 200 OK"));
            assert!(zip.windows(4).any(|w| w == b"PK\x03\x04"));

            // 5. WebDAV OPTIONS + PROPFIND + MKCOL + PUT + MOVE + DELETE (auth enforcement)
            let opt = http_req(addr, "OPTIONS / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(opt.contains("DAV: 1, 2"));

            let pf = http_req(addr, "PROPFIND / HTTP/1.1\r\nHost: 127.0.0.1\r\nDepth: 1\r\nConnection: close\r\n\r\n").await;
            assert!(pf.starts_with("HTTP/1.1 207 Multi-Status"));
            assert!(pf.contains("readme.md"));

            let unauth_put = http_req(addr, "PUT /nope.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi").await;
            assert!(unauth_put.starts_with("HTTP/1.1 401"));

            let auth_hdr = "Basic YWRtaW46c2VjcmV0"; // admin:secret
            let put = http_req(addr, &format!("PUT /uploaded.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")).await;
            assert!(put.starts_with("HTTP/1.1 201"));
            assert_eq!(std::fs::read(vol_dir.join("uploaded.txt")).unwrap(), b"hello");

            let mkcol = http_req(addr, &format!("MKCOL /dir1 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nConnection: close\r\n\r\n")).await;
            assert!(mkcol.starts_with("HTTP/1.1 201"));

            let mv = http_req(addr, &format!("MOVE /uploaded.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nDestination: /dir1/moved.txt\r\nConnection: close\r\n\r\n")).await;
            assert!(mv.starts_with("HTTP/1.1 201"));
            assert_eq!(std::fs::read(vol_dir.join("dir1/moved.txt")).unwrap(), b"hello");

            // 6. up2k resumable upload handshake + binary chunk + dedup
            let data = b"up2k-chunk-data-verified-by-sha512";
            let h0 = state::up2k_chunk_hash(data);
            let hs_body = json!({
                "name": "chunked.bin",
                "size": data.len(),
                "lmod": 1700000000u64,
                "hash": [h0],
            }).to_string();
            let hs = http_req(addr, &format!("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{hs_body}", hs_body.len())).await;
            assert!(hs.starts_with("HTTP/1.1 200 OK"), "{hs}");
            let hs_json: Value = serde_json::from_str(hs.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            let wark = hs_json["wark"].as_str().unwrap();

            let mut post_bin = format!(
                "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: application/octet-stream\r\nx-up2k-wark: {wark}\r\nx-up2k-hash: {h0}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            ).into_bytes();
            post_bin.extend_from_slice(data);
            let bin_resp = String::from_utf8_lossy(&http_req_bytes(addr, &post_bin).await).into_owned();
            assert!(bin_resp.starts_with("HTTP/1.1 200 OK") && bin_resp.ends_with("thank"), "{bin_resp}");
            assert_eq!(std::fs::read(vol_dir.join("chunked.bin")).unwrap(), data);

            // 6b. up2k HTTP deduplication returns empty needed hash list immediately.
            let hs2_body = json!({
                "name": "chunked_dupe.bin",
                "size": data.len(),
                "lmod": 1700000001u64,
                "hash": [h0],
            }).to_string();
            let hs2 = http_req(addr, &format!("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{hs2_body}", hs2_body.len())).await;
            assert!(hs2.starts_with("HTTP/1.1 200 OK"), "{hs2}");
            let hs2_json: Value = serde_json::from_str(hs2.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert!(hs2_json["hash"].as_array().unwrap().is_empty(), "{hs2}");
            assert_eq!(std::fs::read(vol_dir.join("chunked_dupe.bin")).unwrap(), data);

            // 6c. multipart upload (?want=url) + search + ?ru&j + ?tree + tput markdown edit
            let bnd = "----DbwTestBoundary";
            let mp_body = format!(
                "--{bnd}\r\nContent-Disposition: form-data; name=\"act\"\r\n\r\nbput\r\n\
                 --{bnd}\r\nContent-Disposition: form-data; name=\"f\"; filename=\"note.md\"\r\nContent-Type: text/markdown\r\n\r\n# Note v1\r\n\
                 --{bnd}--\r\n"
            );
            let mp = http_req(addr, &format!("POST /?want=url HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: multipart/form-data; boundary={bnd}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mp_body}", mp_body.len())).await;
            assert!(mp.starts_with("HTTP/1.1 201"), "{mp}");
            assert!(mp.contains("/note.md"), "{mp}");

            let srch_body = json!({ "q": "note ext:md" }).to_string();
            let srch = http_req(addr, &format!("POST /?srch HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{srch_body}", srch_body.len())).await;
            assert!(srch.starts_with("HTTP/1.1 200 OK") && srch.contains("/note.md"), "{srch}");

            let ru = http_req(addr, "GET /?ru&j HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(ru.starts_with("HTTP/1.1 200 OK") && ru.contains("/note.md"), "{ru}");

            let tree = http_req(addr, "GET /?tree HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(tree.starts_with("HTTP/1.1 200 OK") && tree.contains("\"dir1\""), "{tree}");

            let tput_body = format!(
                "--{bnd}\r\nContent-Disposition: form-data; name=\"act\"\r\n\r\ntput\r\n\
                 --{bnd}\r\nContent-Disposition: form-data; name=\"lastmod\"\r\n\r\n-1\r\n\
                 --{bnd}\r\nContent-Disposition: form-data; name=\"body\"\r\n\r\n# Note v2\r\n\
                 --{bnd}--\r\n"
            );
            let tput = http_req(addr, &format!("POST /note.md HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: multipart/form-data; boundary={bnd}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{tput_body}", tput_body.len())).await;
            assert!(tput.starts_with("HTTP/1.1 200 OK") && tput.contains("\"ok\":true"), "{tput}");
            assert_eq!(std::fs::read_to_string(vol_dir.join("note.md")).unwrap(), "# Note v2");

            // 6d. WebDAV COPY, LOCK/UNLOCK, PROPPATCH, DELETE
            let cp = http_req(addr, &format!("COPY /note.md HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nDestination: /dir1/note_copy.md\r\nConnection: close\r\n\r\n")).await;
            assert!(cp.starts_with("HTTP/1.1 201"), "{cp}");
            let lock = http_req(addr, &format!("LOCK /dir1/note_copy.md HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nConnection: close\r\n\r\n")).await;
            assert!(lock.starts_with("HTTP/1.1 200 OK") && lock.contains("Lock-Token:"), "{lock}");
            let unlock = http_req(addr, "UNLOCK /dir1/note_copy.md HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(unlock.starts_with("HTTP/1.1 204"), "{unlock}");
            let del = http_req(addr, &format!("DELETE /dir1/note_copy.md HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nConnection: close\r\n\r\n")).await;
            assert!(del.starts_with("HTTP/1.1 200 OK"), "{del}");
            assert!(!vol_dir.join("dir1/note_copy.md").exists());

            // 7. Create share link with password & verify lock/unlock
            let shr_body = json!({
                "k": "secretshare",
                "vp": ["/dir1/moved.txt"],
                "perms": ["read", "get"],
                "pw": "unlockme",
                "exp": 60
            }).to_string();
            let shr = http_req(addr, &format!("POST /?share HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{shr_body}", shr_body.len())).await;
            assert!(shr.starts_with("HTTP/1.1 201"), "{shr}");
            assert!(shr.contains("created share: "));

            let locked = http_req(addr, "GET /s/secretshare/moved.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(locked.starts_with("HTTP/1.1 401"));
            let unlocked = http_req(addr, "GET /s/secretshare/moved.txt?pw=unlockme HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(unlocked.starts_with("HTTP/1.1 200 OK") && unlocked.ends_with("hello"));

            // 8. Traversal protection
            let trav = http_req(addr, "GET /../../etc/passwd HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            assert!(trav.starts_with("HTTP/1.1 400") || trav.starts_with("HTTP/1.1 404"));

            let _ = tx.send(());
            let _ = srv.await;
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_reuse_dropbear_account_grants_admin_unless_explicitly_overridden() {
        let dir = std::env::temp_dir().join(format!("cp-reuse-adm-{:016x}", rand::random::<u64>()));
        let vol_dir = dir.join("files");
        let ssh_dir = dir.join("ssh");
        let state_dir = dir.join("state");
        std::fs::create_dir_all(&vol_dir).unwrap();
        let store = crate::account::AccountStore::new(Some(ssh_dir.clone())).unwrap();
        store.write_account("sshadmin", "pw9999").unwrap();

        let cfg = parse_args(&[
            "--reuse-dropbear-account".into(),
            "--dropbear-data-dir".into(), ssh_dir.to_string_lossy().into_owned(),
            "--data-dir".into(), state_dir.to_string_lossy().into_owned(),
            "-v".into(), format!("{}::r", vol_dir.display()),
        ]).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let ctx = rt.block_on(build_server_ctx(cfg)).unwrap();
        let anon = ctx.vfs.volumes[0].perms_for("*", &ctx.cfg);
        let adm = ctx.vfs.volumes[0].perms_for("sshadmin", &ctx.cfg);
        assert!(anon.read && !anon.write);
        assert!(adm.read && adm.write && adm.delete && adm.admin);

        // Explicit per-user rule is preserved.
        let cfg_ro = parse_args(&[
            "--reuse-dropbear-account".into(),
            "--dropbear-data-dir".into(), ssh_dir.to_string_lossy().into_owned(),
            "--data-dir".into(), state_dir.to_string_lossy().into_owned(),
            "-v".into(), format!("{}::r,sshadmin:r", vol_dir.display()),
        ]).unwrap();
        let ctx_ro = rt.block_on(build_server_ctx(cfg_ro)).unwrap();
        let limited = ctx_ro.vfs.volumes[0].perms_for("sshadmin", &ctx_ro.cfg);
        assert!(limited.read && !limited.write && !limited.admin);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

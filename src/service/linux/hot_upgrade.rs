//! Linux zero-downtime rolling hot-upgrade (Supervisor + Worker via Unix `SOCK_SEQPACKET` + `SCM_RIGHTS`).
//!
//! Architecture:
//! - **Supervisor** holds the listening TCP socket and a local control Unix socket
//!   (`<runtime_dir>/dropbear-plus-ctl-<service>.sock`, mode `0600`).
//! - **Worker** runs from a staged copy under `<data_dir>/workers/dropbear-worker-g<gen>-p<pid>`
//!   and receives accepted TCP stream file descriptors over an `AF_UNIX` `SOCK_SEQPACKET`
//!   socket using `SCM_RIGHTS` ancillary messages.
//! - **Hot-Upgrade** (`--hot-upgrade <new_bin>`) validates the ELF binary, boots a new Worker
//!   generation, waits for its `ready` handshake, atomically routes all new connections to the
//!   new Worker (0 ms listener gap), optionally updates the installed binary atomically, and
//!   sends `drain` to the old Worker so in-flight SSH sessions complete uninterrupted.

use crate::account::AccountStore;
use crate::core::paths::{default_install_dir, default_runtime_dir, INSTALLED_MARKER_FILE};
use crate::service::hot_upgrade::{sanitize_pipe_token, validate_elf_binary};
use crate::service::{same_file_bytes, sibling_stage_path};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::future::Future;
use std::io::{self, BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::sync::mpsc;

pub fn control_socket_path(service_name: &str) -> PathBuf {
    let dir = default_runtime_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    dir.join(format!("ctl-{}.sock", sanitize_pipe_token(service_name)))
}

fn worker_socket_path(sup_pid: u32, generation: u64, nonce: u32) -> PathBuf {
    let dir = default_runtime_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    dir.join(format!("worker-{sup_pid}-g{generation}-{nonce:08x}.sock"))
}

fn staged_worker_filename(generation: u64, sup_pid: u32) -> String {
    format!("dropbear-worker-g{generation}-p{sup_pid}")
}

// ============================================================================
// Low-level AF_UNIX SOCK_SEQPACKET + SCM_RIGHTS helpers
// ============================================================================

fn bind_seqpacket_listener(path: &Path) -> io::Result<OwnedFd> {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in socket path"))?;
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = cpath.as_bytes_with_nul();
    if bytes.len() > addr.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Unix socket path too long: {}", path.display()),
        ));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr() as *const libc::c_char,
            addr.sun_path.as_mut_ptr(),
            bytes.len(),
        );
        let addr_len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len())
            as libc::socklen_t;
        if libc::bind(
            owned.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast(),
            addr_len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        if libc::listen(owned.as_raw_fd(), 8) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(owned)
}

fn accept_seqpacket_with_timeout(listener: RawFd, timeout: Duration) -> io::Result<OwnedFd> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(i32::MAX as u128) as i32;
        if remaining_ms == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for worker connection",
            ));
        }
        let mut pfd = libc::pollfd {
            fd: listener,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for worker connection",
            ));
        }
        let conn = unsafe {
            libc::accept4(
                listener,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if conn < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(unsafe { OwnedFd::from_raw_fd(conn) });
    }
}

fn connect_seqpacket(path: &Path) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in socket path"))?;
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = cpath.as_bytes_with_nul();
    if bytes.len() > addr.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unix socket path too long",
        ));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr() as *const libc::c_char,
            addr.sun_path.as_mut_ptr(),
            bytes.len(),
        );
        let addr_len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len())
            as libc::socklen_t;
        if libc::connect(
            owned.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast(),
            addr_len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(owned)
}

#[repr(C)]
union CmsgSpaceFd {
    buf: [u8; 64],
    _align: libc::cmsghdr,
}

fn send_msg_with_fd(sock: RawFd, payload: &[u8], attach_fd: Option<RawFd>) -> io::Result<()> {
    let mut iov = libc::iovec {
        iov_base: payload.as_ptr() as *mut libc::c_void,
        iov_len: payload.len(),
    };
    let mut cmsg_space = CmsgSpaceFd { buf: [0u8; 64] };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;

    if let Some(fd) = attach_fd {
        let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) as usize };
        assert!(space <= 64);
        msg.msg_control = unsafe { cmsg_space.buf.as_mut_ptr().cast() };
        msg.msg_controllen = space as _;
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
            std::ptr::copy_nonoverlapping(
                &fd as *const RawFd as *const u8,
                libc::CMSG_DATA(cmsg),
                std::mem::size_of::<RawFd>(),
            );
        }
    }

    loop {
        let rc = unsafe { libc::sendmsg(sock, &msg, libc::MSG_NOSIGNAL) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(());
    }
}

fn recv_msg_with_fd(sock: RawFd, timeout: Option<Duration>) -> io::Result<Option<(Vec<u8>, Option<OwnedFd>)>> {
    if let Some(t) = timeout {
        let mut pfd = libc::pollfd {
            fd: sock,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = t.as_millis().min(i32::MAX as u128) as i32;
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        if rc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out receiving worker message",
            ));
        }
    }

    let mut data = vec![0u8; 4096];
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    let mut cmsg_space = CmsgSpaceFd { buf: [0u8; 64] };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = unsafe { cmsg_space.buf.as_mut_ptr().cast() };
    msg.msg_controllen = 64 as _;

    let n = loop {
        let rc = unsafe { libc::recvmsg(sock, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        break rc as usize;
    };
    if n == 0 {
        return Ok(None);
    }
    data.truncate(n);

    let mut received_fd: Option<OwnedFd> = None;
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let mut raw: RawFd = -1;
                std::ptr::copy_nonoverlapping(
                    libc::CMSG_DATA(cmsg),
                    &mut raw as *mut RawFd as *mut u8,
                    std::mem::size_of::<RawFd>(),
                );
                if raw >= 0 {
                    received_fd = Some(OwnedFd::from_raw_fd(raw));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok(Some((data, received_fd)))
}

// ============================================================================
// Supervisor State & Worker Lifecycle
// ============================================================================

struct WorkerHandle {
    generation: u64,
    pid: u32,
    version: String,
    binary: PathBuf,
    staged_path: PathBuf,
    sock_fd: Arc<OwnedFd>,
    sock_path: PathBuf,
    active_conns: Arc<AtomicUsize>,
    child: Arc<Mutex<Option<Child>>>,
}

impl WorkerHandle {
    fn status_json(&self) -> Value {
        json!({
            "generation": self.generation,
            "pid": self.pid,
            "version": self.version,
            "binary": self.binary.display().to_string(),
            "active_connections": self.active_conns.load(Ordering::Relaxed),
        })
    }

    fn send_handoff(&self, stream: TcpStream, peer: SocketAddr) -> Result<(), String> {
        let std_stream = stream
            .into_std()
            .map_err(|e| format!("into_std failed: {e}"))?;
        let raw_fd = std_stream.as_raw_fd();
        let payload = json!({
            "type": "conn",
            "peer": peer.to_string(),
        })
        .to_string();
        send_msg_with_fd(self.sock_fd.as_raw_fd(), payload.as_bytes(), Some(raw_fd))
            .map_err(|e| format!("SCM_RIGHTS handoff failed: {e}"))?;
        // std_stream drops here, closing Supervisor's copy while Worker owns the dup'd FD.
        Ok(())
    }

    fn send_drain(&self) {
        let payload = br#"{"type":"drain"}"#;
        let _ = send_msg_with_fd(self.sock_fd.as_raw_fd(), payload, None);
    }

    fn shutdown_force(&self) {
        self.send_drain();
        if let Ok(mut guard) = self.child.lock() {
            if let Some(ref mut ch) = *guard {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
        let _ = fs::remove_file(&self.sock_path);
        let _ = fs::remove_file(&self.staged_path);
    }
}

struct SupervisorState {
    service_name: String,
    bind_addr: String,
    port: u16,
    accounts: AccountStore,
    next_gen: u64,
    active: Option<Arc<WorkerHandle>>,
    draining: HashMap<u64, Arc<WorkerHandle>>,
}

impl SupervisorState {
    fn spawn_worker(&mut self, source_bin: &Path) -> Result<Arc<WorkerHandle>, String> {
        validate_elf_binary(source_bin)?;
        let generation = self.next_gen;
        self.next_gen += 1;
        let sup_pid = std::process::id();
        let nonce: u32 = rand::random();

        let workers_dir = self.accounts.data_dir.join("workers");
        fs::create_dir_all(&workers_dir)
            .map_err(|e| format!("cannot create {}: {e}", workers_dir.display()))?;
        let staged = workers_dir.join(staged_worker_filename(generation, sup_pid));
        fs::copy(source_bin, &staged)
            .map_err(|e| format!("failed to stage worker binary: {e}"))?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("failed to chmod staged worker: {e}"))?;

        let sock_path = worker_socket_path(sup_pid, generation, nonce);
        let listener_fd = bind_seqpacket_listener(&sock_path)
            .map_err(|e| format!("failed to bind worker socket {}: {e}", sock_path.display()))?;

        let mut cmd = Command::new(&staged);
        cmd.arg("--worker")
            .arg("--worker-pipe")
            .arg(&sock_path)
            .arg("--port")
            .arg(self.port.to_string())
            .arg("--data-dir")
            .arg(&self.accounts.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = fs::remove_file(&sock_path);
                let _ = fs::remove_file(&staged);
                return Err(format!("failed to spawn worker '{}': {e}", staged.display()));
            }
        };
        let pid = child.id();

        let conn_fd = match accept_seqpacket_with_timeout(listener_fd.as_raw_fd(), Duration::from_secs(15)) {
            Ok(fd) => fd,
            Err(e) => {
                let mut ch = child;
                let _ = ch.kill();
                let _ = ch.wait();
                let _ = fs::remove_file(&sock_path);
                let _ = fs::remove_file(&staged);
                return Err(format!("worker g{generation} (PID {pid}) did not connect: {e}"));
            }
        };
        drop(listener_fd);
        // Unlink the listening socket path immediately; connected socket remains open.
        let _ = fs::remove_file(&sock_path);

        let ready_msg = match recv_msg_with_fd(conn_fd.as_raw_fd(), Some(Duration::from_secs(15))) {
            Ok(Some((bytes, _))) => bytes,
            Ok(None) => {
                let mut ch = child;
                let _ = ch.kill();
                let _ = ch.wait();
                let _ = fs::remove_file(&staged);
                return Err(format!("worker g{generation} closed before ready handshake"));
            }
            Err(e) => {
                let mut ch = child;
                let _ = ch.kill();
                let _ = ch.wait();
                let _ = fs::remove_file(&staged);
                return Err(format!("worker g{generation} ready handshake failed: {e}"));
            }
        };

        let ready_val: Value = serde_json::from_slice(&ready_msg)
            .map_err(|e| format!("invalid worker ready JSON: {e}"))?;
        if ready_val.get("type").and_then(Value::as_str) != Some("ready") {
            let mut ch = child;
            let _ = ch.kill();
            let _ = ch.wait();
            let _ = fs::remove_file(&staged);
            return Err(format!("unexpected worker handshake: {ready_val}"));
        }
        let version = ready_val
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();

        let handle = Arc::new(WorkerHandle {
            generation,
            pid,
            version,
            binary: source_bin.to_path_buf(),
            staged_path: staged,
            sock_fd: Arc::new(conn_fd),
            sock_path,
            active_conns: Arc::new(AtomicUsize::new(0)),
            child: Arc::new(Mutex::new(Some(child))),
        });

        Ok(handle)
    }

    fn status_json(&self) -> Value {
        let draining: Vec<Value> = self.draining.values().map(|w| w.status_json()).collect();
        json!({
            "ok": true,
            "platform": "linux",
            "service_name": self.service_name,
            "supervisor_pid": std::process::id(),
            "supervisor_version": crate::agent::SERVER_VERSION,
            "bind": self.bind_addr,
            "port": self.port,
            "active_worker": self.active.as_ref().map(|w| w.status_json()),
            "draining_workers": draining,
        })
    }
}

fn spawn_worker_monitor(
    worker: Arc<WorkerHandle>,
    reap_tx: mpsc::UnboundedSender<u64>,
) {
    std::thread::Builder::new()
        .name(format!("worker-mon-g{}", worker.generation))
        .spawn(move || {
            loop {
                match recv_msg_with_fd(worker.sock_fd.as_raw_fd(), None) {
                    Ok(Some((bytes, _))) => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                            if v.get("type").and_then(Value::as_str) == Some("stats") {
                                if let Some(n) = v.get("active").and_then(Value::as_u64) {
                                    worker.active_conns.store(n as usize, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            if let Ok(mut guard) = worker.child.lock() {
                if let Some(ref mut ch) = *guard {
                    let _ = ch.wait();
                }
            }
            let _ = fs::remove_file(&worker.staged_path);
            let _ = reap_tx.send(worker.generation);
        })
        .ok();
}

fn sync_installed_binary_linux(source: &Path) -> Result<bool, String> {
    let install_dir = default_install_dir();
    if !install_dir.join(INSTALLED_MARKER_FILE).is_file() {
        return Ok(false);
    }
    let installed_bin = install_dir.join("dropbear-plus");
    if same_file_bytes(source, &installed_bin) {
        let _ = super::refresh_linux_shims(&install_dir, &installed_bin);
        return Ok(true);
    }
    let staged = sibling_stage_path(&installed_bin);
    fs::copy(source, &staged).map_err(|e| format!("stage installed binary: {e}"))?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod installed binary: {e}"))?;
    if let Err(e) = fs::rename(&staged, &installed_bin) {
        let _ = fs::remove_file(&staged);
        return Err(format!("replace installed binary: {e}"));
    }
    let _ = super::refresh_linux_shims(&install_dir, &installed_bin);
    Ok(true)
}

pub async fn run_supervisor_with_shutdown<F>(
    service_name: &str,
    bind_addr: &str,
    port: u16,
    accounts: AccountStore,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send,
{
    let addr = format!("{bind_addr}:{port}");
    let tcp_listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("supervisor failed to bind {addr}: {e}"))?;

    let ctl_path = control_socket_path(service_name);
    if ctl_path.exists() {
        let _ = fs::remove_file(&ctl_path);
    }
    let ctl_listener = UnixListener::bind(&ctl_path)
        .map_err(|e| format!("failed to bind control socket {}: {e}", ctl_path.display()))?;
    let _ = fs::set_permissions(&ctl_path, fs::Permissions::from_mode(0o600));

    let cur_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let mut state = SupervisorState {
        service_name: service_name.to_string(),
        bind_addr: bind_addr.to_string(),
        port,
        accounts,
        next_gen: 1,
        active: None,
        draining: HashMap::new(),
    };

    let (reap_tx, mut reap_rx) = mpsc::unbounded_channel::<u64>();
    let first = state.spawn_worker(&cur_exe)?;
    spawn_worker_monitor(first.clone(), reap_tx.clone());
    state.active = Some(first.clone());

    eprintln!(
        "[{}] supervisor listening on {} (ctl={}, worker g{} pid={})",
        crate::agent::SERVER_VERSION,
        addr,
        ctl_path.display(),
        first.generation,
        first.pid,
    );

    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                if let Some(active) = state.active.take() {
                    active.shutdown_force();
                }
                for (_, w) in state.draining.drain() {
                    w.shutdown_force();
                }
                let _ = fs::remove_file(&ctl_path);
                break;
            }
            Some(exited_gen) = reap_rx.recv() => {
                state.draining.remove(&exited_gen);
                if state.active.as_ref().is_some_and(|w| w.generation == exited_gen) {
                    state.active = None;
                    // Auto-restart crashed active worker so listener stays healthy.
                    let bin = std::env::current_exe().unwrap_or_else(|_| cur_exe.clone());
                    if let Ok(restarted) = state.spawn_worker(&bin) {
                        spawn_worker_monitor(restarted.clone(), reap_tx.clone());
                        state.active = Some(restarted);
                    }
                }
            }
            accepted = tcp_listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        if let Some(ref worker) = state.active {
                            if let Err(e) = worker.send_handoff(stream, peer) {
                                eprintln!("[supervisor] handoff to g{} failed: {e}", worker.generation);
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("[supervisor] accept error: {e}");
                    }
                }
            }
            ctl_acc = ctl_listener.accept() => {
                if let Ok((mut stream, _)) = ctl_acc {
                    let mut line = String::new();
                    let mut reader = tokio::io::BufReader::new(&mut stream);
                    if reader.read_line(&mut line).await.is_ok() && !line.trim().is_empty() {
                        let resp = handle_control_cmd(&mut state, &reap_tx, line.trim());
                        let out = format!("{resp}\n");
                        let _ = reader.into_inner().write_all(out.as_bytes()).await;
                    }
                }
            }
        }
    }
    Ok(())
}

fn handle_control_cmd(
    state: &mut SupervisorState,
    reap_tx: &mpsc::UnboundedSender<u64>,
    line: &str,
) -> Value {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": format!("invalid control JSON: {e}") }),
    };
    match req.get("cmd").and_then(Value::as_str).unwrap_or("") {
        "status" => state.status_json(),
        "reload" => {
            let bin = state
                .active
                .as_ref()
                .map(|w| w.binary.clone())
                .or_else(|| std::env::current_exe().ok())
                .unwrap_or_default();
            match state.spawn_worker(&bin) {
                Ok(new_w) => {
                    spawn_worker_monitor(new_w.clone(), reap_tx.clone());
                    if let Some(old_w) = state.active.replace(new_w.clone()) {
                        old_w.send_drain();
                        state.draining.insert(old_w.generation, old_w);
                    }
                    let mut st = state.status_json();
                    if let Some(obj) = st.as_object_mut() {
                        obj.insert("reloaded".to_string(), Value::Bool(true));
                    }
                    st
                }
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "upgrade" => {
            let Some(path_str) = req.get("binary").and_then(Value::as_str) else {
                return json!({ "ok": false, "error": "missing 'binary' path" });
            };
            let sync_installed = req
                .get("sync_installed")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let bin_path = PathBuf::from(path_str);
            match state.spawn_worker(&bin_path) {
                Ok(new_w) => {
                    spawn_worker_monitor(new_w.clone(), reap_tx.clone());
                    if let Some(old_w) = state.active.replace(new_w.clone()) {
                        old_w.send_drain();
                        state.draining.insert(old_w.generation, old_w);
                    }
                    let synced = if sync_installed {
                        sync_installed_binary_linux(&bin_path).unwrap_or(false)
                    } else {
                        false
                    };
                    let mut st = state.status_json();
                    if let Some(obj) = st.as_object_mut() {
                        obj.insert("upgraded".to_string(), Value::Bool(true));
                        obj.insert("synced_installed".to_string(), Value::Bool(synced));
                    }
                    st
                }
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        other => json!({ "ok": false, "error": format!("unknown control command '{other}'") }),
    }
}

// ============================================================================
// Worker Entrypoint
// ============================================================================

pub async fn run_worker(
    worker_sock: &str,
    port: u16,
    accounts: AccountStore,
) -> Result<(), String> {
    let config = crate::server::build_ssh_config(&accounts)?;
    let sock_fd = Arc::new(
        connect_seqpacket(Path::new(worker_sock))
            .map_err(|e| format!("worker connect '{}' failed: {e}", worker_sock))?,
    );

    let ready = json!({
        "type": "ready",
        "pid": std::process::id(),
        "version": crate::agent::SERVER_VERSION,
    })
    .to_string();
    send_msg_with_fd(sock_fd.as_raw_fd(), ready.as_bytes(), None)
        .map_err(|e| format!("worker ready send failed: {e}"))?;

    let active_conns = Arc::new(AtomicUsize::new(0));
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<()>();

    enum WorkerMsg {
        Conn(OwnedFd, Option<SocketAddr>),
        Drain,
        Closed,
    }

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<WorkerMsg>();
    let rx_sock = sock_fd.clone();
    std::thread::Builder::new()
        .name("worker-recv".to_string())
        .spawn(move || {
            loop {
                match recv_msg_with_fd(rx_sock.as_raw_fd(), None) {
                    Ok(Some((bytes, fd_opt))) => {
                        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "conn" => {
                                if let Some(fd) = fd_opt {
                                    let peer = val
                                        .get("peer")
                                        .and_then(Value::as_str)
                                        .and_then(|s| s.parse::<SocketAddr>().ok());
                                    if msg_tx.send(WorkerMsg::Conn(fd, peer)).is_err() {
                                        break;
                                    }
                                }
                            }
                            "drain" => {
                                let _ = msg_tx.send(WorkerMsg::Drain);
                                break;
                            }
                            _ => {}
                        }
                    }
                    Ok(None) | Err(_) => {
                        let _ = msg_tx.send(WorkerMsg::Closed);
                        break;
                    }
                }
            }
        })
        .map_err(|e| format!("spawn worker-recv thread failed: {e}"))?;

    let mut draining = false;
    loop {
        if draining && active_conns.load(Ordering::Acquire) == 0 {
            break;
        }
        tokio::select! {
            msg = msg_rx.recv(), if !draining => {
                match msg {
                    Some(WorkerMsg::Conn(owned_fd, peer)) => {
                        let raw = owned_fd.into_raw_fd();
                        let std_stream = unsafe { std::net::TcpStream::from_raw_fd(raw) };
                        if std_stream.set_nonblocking(true).is_err() {
                            continue;
                        }
                        let Ok(tokio_stream) = TcpStream::from_std(std_stream) else {
                            continue;
                        };
                        let cnt = active_conns.fetch_add(1, Ordering::AcqRel) + 1;
                        let stat = json!({"type": "stats", "active": cnt}).to_string();
                        let _ = send_msg_with_fd(sock_fd.as_raw_fd(), stat.as_bytes(), None);

                        let cfg = config.clone();
                        let acc = accounts.clone();
                        let conns_ref = active_conns.clone();
                        let sock_ref = sock_fd.clone();
                        let done = done_tx.clone();
                        tokio::spawn(async move {
                            let _ = crate::server::run_single_connection(cfg, acc, port, tokio_stream, peer).await;
                            let rem = conns_ref.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
                            let stat = json!({"type": "stats", "active": rem}).to_string();
                            let _ = send_msg_with_fd(sock_ref.as_raw_fd(), stat.as_bytes(), None);
                            let _ = done.send(());
                        });
                    }
                    Some(WorkerMsg::Drain) | Some(WorkerMsg::Closed) | None => {
                        draining = true;
                    }
                }
            }
            _ = done_rx.recv() => {
                // Re-check drain condition at top of loop.
            }
        }
    }
    Ok(())
}

// ============================================================================
// CLI Control Clients (--hot-status, --hot-reload, --hot-upgrade)
// ============================================================================

fn send_control_request(service_name: &str, payload: &Value) -> Result<String, String> {
    let sock_path = control_socket_path(service_name);
    let mut stream = StdUnixStream::connect(&sock_path).map_err(|e| {
        format!(
            "cannot connect to supervisor control socket '{}' (is --supervisor / service '{}' running?): {e}",
            sock_path.display(),
            service_name
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let line = format!("{payload}\n");
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("control write failed: {e}"))?;
    let _ = stream.flush();

    let mut resp_line = String::new();
    let mut reader = BufReader::new(stream);
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("control read failed: {e}"))?;
    let val: Value = serde_json::from_str(resp_line.trim())
        .map_err(|e| format!("invalid supervisor response: {e}"))?;
    let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
    if val.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(pretty)
    } else {
        let err = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("supervisor command failed");
        Err(format!("{err}\n{pretty}"))
    }
}

pub fn cli_hot_status(service_name: &str) -> Result<String, String> {
    send_control_request(service_name, &json!({ "cmd": "status" }))
}

pub fn cli_hot_reload(service_name: &str) -> Result<String, String> {
    send_control_request(service_name, &json!({ "cmd": "reload" }))
}

pub fn cli_hot_upgrade(
    service_name: &str,
    binary_path: &str,
    sync_installed: bool,
) -> Result<String, String> {
    let path = fs::canonicalize(binary_path)
        .map_err(|e| format!("cannot resolve '{}': {e}", binary_path))?;
    validate_elf_binary(&path)?;
    send_control_request(
        service_name,
        &json!({
            "cmd": "upgrade",
            "binary": path.display().to_string(),
            "sync_installed": sync_installed,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_seqpacket_scm_rights_roundtrip() {
        let dir = std::env::temp_dir().join(format!("dbp-scm-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("test.sock");
        let listener = bind_seqpacket_listener(&sock_path).unwrap();

        let sp = sock_path.clone();
        let client_handle = std::thread::spawn(move || {
            let client = connect_seqpacket(&sp).unwrap();
            let (msg, fd_opt) = recv_msg_with_fd(client.as_raw_fd(), Some(Duration::from_secs(5)))
                .unwrap()
                .unwrap();
            assert_eq!(msg, b"hello-fd");
            let fd = fd_opt.expect("expected transferred FD");
            let mut file = unsafe { fs::File::from_raw_fd(fd.into_raw_fd()) };
            let mut buf = String::new();
            use std::io::Read;
            file.read_to_string(&mut buf).unwrap();
            assert_eq!(buf, "fd-payload");
        });

        let server = accept_seqpacket_with_timeout(listener.as_raw_fd(), Duration::from_secs(5)).unwrap();
        let tmp_file = dir.join("payload.txt");
        fs::write(&tmp_file, "fd-payload").unwrap();
        let f = fs::File::open(&tmp_file).unwrap();
        send_msg_with_fd(server.as_raw_fd(), b"hello-fd", Some(f.as_raw_fd())).unwrap();
        client_handle.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}

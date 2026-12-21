//! Async HTTP/1.1 + WebDAV + up2k server backed by embedded copyparty web UI.

use super::archive;
use super::assets::{self, BrowserRow};
use super::auth::AuthManager;
use super::config::{normalize_vpath, CopypartyConfig, Perms};
use super::state::{clone_chunk_offsets, normalize_share_key, random_share_key, ShareRecord, StateStore};
use super::vfs::{
    format_datetime, format_http_date, guess_mime, html_escape, humansize, is_dotfile,
    meta_mtime_unix, now_unix, now_unix_ms, percent_decode, percent_decode_form,
    percent_encode_component, percent_encode_path, read_dothidden, resolve_safe_path,
    sanitize_filename, sanitize_request_vpath, set_file_mtime, vjoin, vsplit, xml_escape,
    MountedVolume, Vfs, VfsMatch,
};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 200;
const MAX_JSON_BODY: usize = 2 * 1024 * 1024;
const IO_CHUNK: usize = 64 * 1024;

pub struct ServerCtx {
    pub cfg: CopypartyConfig,
    pub vfs: Vfs,
    pub auth: AuthManager,
    pub state: Arc<StateStore>,
    pub cache_ts: String,
}

#[derive(Debug)]
struct RequestHead {
    method: String,
    raw_target: String,
    path_raw: String,
    vpath: String,
    trailing_slash: bool,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    cookies: HashMap<String, String>,
    content_length: Option<u64>,
    is_chunked: bool,
    keep_alive: bool,
    peer_ip: String,
}

impl RequestHead {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn host(&self) -> &str {
        self.header("host").unwrap_or("127.0.0.1")
    }

    fn ua(&self) -> &str {
        self.header("user-agent").unwrap_or("")
    }

    fn accepts_gzip(&self) -> bool {
        self.header("accept-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"))
    }

    fn lang(&self, cfg: &CopypartyConfig) -> String {
        if let Some(c) = self.cookies.get("cplng") {
            if matches!(c.as_str(), "eng" | "chi") {
                return c.clone();
            }
        }
        cfg.lang.clone()
    }
}

fn gen_nonce() -> String {
    let mut b = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn parse_cookies(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for part in raw.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            out.insert(k.trim().to_string(), percent_decode(v.trim()));
        }
    }
    out
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if q.is_empty() {
        return out;
    }
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            out.insert(percent_decode_form(k).to_ascii_lowercase(), percent_decode_form(v));
        } else {
            out.insert(percent_decode_form(pair).to_ascii_lowercase(), String::new());
        }
    }
    out
}

fn status_reason(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

async fn read_request_head(
    reader: &mut BufReader<OwnedReadHalf>,
    peer: SocketAddr,
) -> io::Result<Option<RequestHead>> {
    let mut req_line = String::new();
    let n = reader.read_line(&mut req_line).await?;
    if n == 0 {
        return Ok(None);
    }
    while req_line.trim().is_empty() {
        req_line.clear();
        let n = reader.read_line(&mut req_line).await?;
        if n == 0 {
            return Ok(None);
        }
    }
    if req_line.len() > 16 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "request line too long"));
    }
    let mut parts = req_line.trim_end_matches(&['\r', '\n'][..]).split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/").to_string();
    let version = parts.next().unwrap_or("HTTP/1.1");
    if method.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty method"));
    }

    let mut headers = HashMap::new();
    let mut total_hdr = req_line.len();
    for _ in 0..MAX_HEADERS {
        let mut line = String::new();
        let m = reader.read_line(&mut line).await?;
        if m == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof in headers"));
        }
        total_hdr += m;
        if total_hdr > MAX_HEADER_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "headers too large"));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let (path_raw, query_raw) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (raw_target.clone(), ""),
    };
    let trailing_slash = path_raw.ends_with('/');
    let decoded_path = percent_decode(&path_raw);
    let vpath = normalize_vpath(&decoded_path);
    let query = parse_query(query_raw);
    let cookies = headers
        .get("cookie")
        .map(|c| parse_cookies(c))
        .unwrap_or_default();
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let conn_hdr = headers
        .get("connection")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let keep_alive = if version.ends_with("1.0") {
        conn_hdr.contains("keep-alive")
    } else {
        !conn_hdr.contains("close")
    };

    Ok(Some(RequestHead {
        method,
        raw_target,
        path_raw,
        vpath,
        trailing_slash,
        query,
        headers,
        cookies,
        content_length,
        is_chunked,
        keep_alive,
        peer_ip: peer.ip().to_string(),
    }))
}

async fn write_response(
    writer: &mut OwnedWriteHalf,
    status: u16,
    mime: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
    is_head: bool,
    keep_alive: bool,
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: {}\r\n",
        status,
        status_reason(status),
        mime,
        body.len(),
        if keep_alive { "keep-alive" } else { "close" }
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes()).await?;
    if !is_head && !body.is_empty() {
        writer.write_all(body).await?;
    }
    writer.flush().await
}

async fn write_chunked_header(
    writer: &mut OwnedWriteHalf,
    status: u16,
    mime: &str,
    extra_headers: &[(&str, String)],
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n",
        status,
        status_reason(status),
        mime,
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes()).await
}

async fn write_chunk(writer: &mut OwnedWriteHalf, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let prefix = format!("{:x}\r\n", data.len());
    writer.write_all(prefix.as_bytes()).await?;
    writer.write_all(data).await?;
    writer.write_all(b"\r\n").await
}

async fn finish_chunked(writer: &mut OwnedWriteHalf) -> io::Result<()> {
    writer.write_all(b"0\r\n\r\n").await?;
    writer.flush().await
}

fn csp_header(nonce: &str) -> (&'static str, String) {
    (
        "Content-Security-Policy",
        format!(
            "default-src 'self'; script-src 'self' 'nonce-{nonce}' 'unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; worker-src 'self' blob:; connect-src 'self'"
        ),
    )
}

async fn send_html(
    writer: &mut OwnedWriteHalf,
    status: u16,
    html: &str,
    nonce: &str,
    extra: &[(&str, String)],
    is_head: bool,
    keep_alive: bool,
) -> io::Result<()> {
    let mut headers = Vec::with_capacity(extra.len() + 2);
    headers.push(csp_header(nonce));
    headers.push(("Cache-Control", "no-store".to_string()));
    headers.extend_from_slice(extra);
    write_response(writer, status, "text/html; charset=utf-8", &headers, html.as_bytes(), is_head, keep_alive).await
}

async fn send_error(
    writer: &mut OwnedWriteHalf,
    status: u16,
    msg: &str,
    req: &RequestHead,
) -> io::Result<()> {
    let nonce = gen_nonce();
    let wants_plain = req.method != "GET"
        || req.header("accept").is_some_and(|a| !a.contains("html"))
        || req.ua().starts_with("curl/");
    if wants_plain {
        let mut hdrs = Vec::new();
        if status == 401 {
            hdrs.push(("WWW-Authenticate", "Basic realm=\"copyparty\"".to_string()));
        }
        write_response(
            writer,
            status,
            "text/plain; charset=utf-8",
            &hdrs,
            format!("{status} {}: {msg}\n", status_reason(status)).as_bytes(),
            req.method == "HEAD",
            false,
        )
        .await
    } else {
        let html = assets::render_msg_html(
            &format!("{status} {}", status_reason(status)),
            &format!("{status} — {msg}"),
            "<a href=\"/\">home</a> &middot; <a href=\"/?h\">control-panel</a>",
            &nonce,
            None,
        );
        let mut hdrs = Vec::new();
        if status == 401 {
            hdrs.push(("WWW-Authenticate", "Basic realm=\"copyparty\"".to_string()));
        }
        send_html(writer, status, &html, &nonce, &hdrs, req.method == "HEAD", false).await
    }
}

async fn read_body_limited(
    reader: &mut BufReader<OwnedReadHalf>,
    req: &RequestHead,
    max_bytes: usize,
) -> Result<Vec<u8>, (u16, String)> {
    if req.is_chunked {
        let mut out = Vec::new();
        loop {
            let mut sz_line = String::new();
            let n = reader.read_line(&mut sz_line).await.map_err(|e| (400, e.to_string()))?;
            if n == 0 {
                return Err((400, "unexpected EOF in chunked body".into()));
            }
            let hex = sz_line.trim().split(';').next().unwrap_or("").trim();
            let chunk_len = usize::from_str_radix(hex, 16)
                .map_err(|_| (400, "invalid chunk size".into()))?;
            if chunk_len == 0 {
                let mut crlf = String::new();
                let _ = reader.read_line(&mut crlf).await;
                break;
            }
            if out.len() + chunk_len > max_bytes {
                return Err((413, "request body too large".into()));
            }
            let start = out.len();
            out.resize(start + chunk_len, 0);
            reader
                .read_exact(&mut out[start..])
                .await
                .map_err(|e| (400, e.to_string()))?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
        return Ok(out);
    }
    let len = req.content_length.unwrap_or(0);
    if len > max_bytes as u64 {
        return Err((413, "request body too large".into()));
    }
    let mut buf = vec![0u8; len as usize];
    if !buf.is_empty() {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| (400, e.to_string()))?;
    }
    Ok(buf)
}

async fn drain_request_body(reader: &mut BufReader<OwnedReadHalf>, req: &RequestHead) -> io::Result<()> {
    if req.is_chunked {
        loop {
            let mut sz_line = String::new();
            if reader.read_line(&mut sz_line).await? == 0 {
                break;
            }
            let hex = sz_line.trim().split(';').next().unwrap_or("").trim();
            let chunk_len = usize::from_str_radix(hex, 16).unwrap_or(0);
            if chunk_len == 0 {
                let mut end = String::new();
                let _ = reader.read_line(&mut end).await;
                break;
            }
            let mut left = chunk_len;
            let mut sink = [0u8; 8192];
            while left > 0 {
                let m = reader.read(&mut sink[..left.min(8192)]).await?;
                if m == 0 { break; }
                left -= m;
            }
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else if let Some(mut left) = req.content_length {
        let mut sink = [0u8; 8192];
        while left > 0 {
            let want = (left as usize).min(sink.len());
            let m = reader.read(&mut sink[..want]).await?;
            if m == 0 { break; }
            left -= m as u64;
        }
    }
    Ok(())
}

/// Stream body bytes (handles Content-Length or chunked) directly into a callback.
async fn stream_request_body<F>(
    reader: &mut BufReader<OwnedReadHalf>,
    req: &RequestHead,
    max_bytes: Option<u64>,
    mut on_chunk: F,
) -> Result<u64, (u16, String)>
where
    F: FnMut(&[u8]) -> Result<(), (u16, String)>,
{
    let mut total = 0u64;
    let mut buf = vec![0u8; IO_CHUNK];
    if req.is_chunked {
        loop {
            let mut sz_line = String::new();
            let n = reader.read_line(&mut sz_line).await.map_err(|e| (400, e.to_string()))?;
            if n == 0 {
                return Err((400, "unexpected EOF in chunked body".into()));
            }
            let hex = sz_line.trim().split(';').next().unwrap_or("").trim();
            let mut left = u64::from_str_radix(hex, 16)
                .map_err(|_| (400, "invalid chunk length".into()))?;
            if left == 0 {
                let mut end = String::new();
                let _ = reader.read_line(&mut end).await;
                break;
            }
            while left > 0 {
                let want = (left as usize).min(buf.len());
                let m = reader.read(&mut buf[..want]).await.map_err(|e| (400, e.to_string()))?;
                if m == 0 {
                    return Err((400, "unexpected EOF inside chunk".into()));
                }
                total = total.saturating_add(m as u64);
                if max_bytes.is_some_and(|lim| total > lim) {
                    return Err((413, "upload exceeds configured --max-upload limit".into()));
                }
                on_chunk(&buf[..m])?;
                left -= m as u64;
            }
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else {
        let len = req.content_length.ok_or_else(|| (411, "Content-Length required".into()))?;
        if max_bytes.is_some_and(|lim| len > lim) {
            return Err((413, "upload exceeds configured --max-upload limit".into()));
        }
        let mut left = len;
        while left > 0 {
            let want = (left as usize).min(buf.len());
            let m = reader.read(&mut buf[..want]).await.map_err(|e| (400, e.to_string()))?;
            if m == 0 {
                return Err((400, "client disconnected mid-upload".into()));
            }
            total = total.saturating_add(m as u64);
            on_chunk(&buf[..m])?;
            left -= m as u64;
        }
    }
    Ok(total)
}

enum ResolvedTarget {
    Matched(VfsMatch),
    VirtualRoot,
    ShareLocked { share_path: String },
    NotFound,
}

fn resolve_with_shares(ctx: &ServerCtx, req: &RequestHead, user: &str) -> ResolvedTarget {
    let shr_clean = ctx.cfg.shr_prefix.trim_matches('/');
    if ctx.cfg.enable_shares && !shr_clean.is_empty() {
        let prefix = format!("{shr_clean}/");
        if let Some(rest) = req.vpath.strip_prefix(&prefix) {
            let (skey, tail) = match rest.split_once('/') {
                Some((k, t)) => (k, t),
                None => (rest, ""),
            };
            if let Some(shr) = ctx.state.get_share(skey) {
                let candidate = req
                    .header("pw")
                    .or_else(|| req.query.get("pw").map(String::as_str))
                    .or_else(|| req.cookies.get(&format!("cpshr_{skey}")).map(String::as_str))
                    .unwrap_or("");
                let is_owner = user != "*" && (user == shr.owner || ctx.vfs.volumes.iter().any(|v| v.perms_for(user, &ctx.cfg).admin));
                let pw_ok = shr.pw_hash.is_empty()
                    || is_owner
                    || (!candidate.is_empty() && verify_share_secret(&ctx.state.salt, &shr.key, &shr.pw_hash, candidate));
                if !pw_ok {
                    return ResolvedTarget::ShareLocked {
                        share_path: format!("/{shr_clean}/{skey}/"),
                    };
                }
                let target_vpath = vjoin(&shr.vpath, tail);
                if let Some((vol, base_rem)) = ctx.vfs.match_volume(&target_vpath) {
                    let mut p = shr.parsed_perms();
                    if !ctx.cfg.enable_del || vol.has_flag("nodel") {
                        p.delete = false;
                    }
                    if !ctx.cfg.enable_mv || vol.has_flag("nomv") {
                        p.move_ = false;
                    }
                    let share_files = if shr.files.is_empty() {
                        None
                    } else {
                        Some(shr.files.clone())
                    };
                    if let Some(ref allowed) = share_files {
                        if !tail.is_empty() {
                            let first = tail.split('/').next().unwrap_or("");
                            if !allowed.iter().any(|a| a == first) {
                                return ResolvedTarget::NotFound;
                            }
                        }
                    }
                    return ResolvedTarget::Matched(VfsMatch {
                        volume: vol.clone(),
                        rem: base_rem,
                        perms: p,
                        share_files,
                        share_key: Some(shr.key.clone()),
                        req_vtop: format!("{shr_clean}/{}", shr.key),
                    });
                }
            }
            return ResolvedTarget::NotFound;
        }
    }

    if let Some(m) = ctx.vfs.resolve(&req.vpath, user, &ctx.cfg) {
        return ResolvedTarget::Matched(m);
    }
    if !ctx.vfs.virtual_children(&req.vpath, user, &ctx.cfg).is_empty() || req.vpath.is_empty() {
        return ResolvedTarget::VirtualRoot;
    }
    ResolvedTarget::NotFound
}

fn verify_share_secret(salt: &str, share_key: &str, expected_hash: &str, candidate: &str) -> bool {
    let tok = make_share_cookie_token(salt, share_key, expected_hash);
    if super::auth::ct_eq(candidate.as_bytes(), tok.as_bytes()) {
        return true;
    }
    let hashed = super::auth::hash_password_salted(salt, candidate);
    super::auth::ct_eq(hashed.as_bytes(), expected_hash.as_bytes())
}

fn make_share_cookie_token(salt: &str, share_key: &str, pw_hash: &str) -> String {
    let mut h = Sha512::new();
    h.update(salt.as_bytes());
    h.update(b":shrcookie:");
    h.update(share_key.as_bytes());
    h.update(b":");
    h.update(pw_hash.as_bytes());
    hex::encode(&h.finalize()[..16])
}

pub async fn handle_connection(stream: TcpStream, peer: SocketAddr, ctx: Arc<ServerCtx>) {
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::with_capacity(IO_CHUNK, rh);

    loop {
        let req = match read_request_head(&mut reader, peer).await {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => {
                if e.kind() != io::ErrorKind::UnexpectedEof {
                    let _ = write_response(&mut wh, 400, "text/plain", &[], format!("400 Bad Request: {e}\n").as_bytes(), false, false).await;
                }
                break;
            }
        };

        let user = ctx.auth.authenticate_request(&req.headers, &req.cookies, &req.query);
        if !ctx.cfg.quiet {
            eprintln!("[copyparty] {} {} @{} ({})", req.method, req.raw_target, user, req.peer_ip);
        }

        // Strict path traversal check on raw decoded path before dispatching.
        let decoded_check = percent_decode(&req.path_raw);
        if sanitize_request_vpath(&decoded_check).is_err() {
            let _ = send_error(&mut wh, 400, "invalid path", &req).await;
            break;
        }

        let keep = match dispatch_request(&ctx, &mut reader, &mut wh, &req, &user).await {
            Ok(k) => k && req.keep_alive,
            Err(e) => {
                if !ctx.cfg.quiet {
                    eprintln!("[copyparty] io error ({} {}): {}", req.method, req.raw_target, e);
                }
                false
            }
        };
        if !keep {
            let _ = wh.shutdown().await;
            break;
        }
    }
}

async fn dispatch_request(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    if req.header("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
        writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        writer.flush().await?;
    }

    match req.method.as_str() {
        "GET" | "HEAD" => handle_get_head(ctx, writer, req, user).await,
        "POST" => handle_post(ctx, reader, writer, req, user).await,
        "PUT" => handle_put(ctx, reader, writer, req, user).await,
        "OPTIONS" => handle_options(ctx, writer, req).await,
        "PROPFIND" => handle_propfind(ctx, reader, writer, req, user).await,
        "PROPPATCH" => handle_proppatch(ctx, reader, writer, req, user).await,
        "MKCOL" => handle_mkcol(ctx, writer, req, user).await,
        "COPY" | "MOVE" => handle_cpmv(ctx, writer, req, user).await,
        "DELETE" => handle_delete_method(ctx, writer, req, user).await,
        "LOCK" => handle_lock(ctx, reader, writer, req, user).await,
        "UNLOCK" => handle_unlock(ctx, writer, req, user).await,
        _ => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 405, "method not allowed", req).await?;
            Ok(false)
        }
    }
}

async fn handle_get_head(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    let is_head = req.method == "HEAD";
    let lang = req.lang(&ctx.cfg);

    // 1. Embedded static assets & icons (/.cpr/...)
    if req.vpath == "favicon.ico" {
        write_response(writer, 204, "image/x-icon", &[("Cache-Control", "public, max-age=86400".to_string())], b"", is_head, req.keep_alive).await?;
        return Ok(true);
    }
    if let Some(rest) = req.vpath.strip_prefix(".cpr/") {
        if let Some(ext) = rest.strip_prefix("ico/") {
            let svg = assets::generate_svg_icon(ext);
            write_response(
                writer,
                200,
                "image/svg+xml",
                &[("Cache-Control", "public, max-age=86400".to_string())],
                &svg,
                is_head,
                req.keep_alive,
            )
            .await?;
            return Ok(true);
        }
        let route = rest.strip_prefix("w/").unwrap_or(rest);
        if let Some(asset) = assets::find_asset(route) {
            let etag = format!("\"{}-{}\"", ctx.cache_ts, asset.bytes.len());
            if req.header("if-none-match").is_some_and(|v| v == etag) {
                write_response(writer, 304, asset.mime, &[("ETag", etag)], &[], true, req.keep_alive).await?;
                return Ok(true);
            }
            let (bytes, send_gz) = assets::decode_asset_bytes(asset, req.accepts_gzip());
            let mut hdrs = vec![
                ("ETag", etag),
                ("Cache-Control", "public, max-age=3600".to_string()),
                ("Vary", "Accept-Encoding".to_string()),
            ];
            if send_gz {
                hdrs.push(("Content-Encoding", "gzip".to_string()));
            }
            if req.query.contains_key("dl") {
                let fname = route.rsplit('/').next().unwrap_or("file");
                hdrs.push(("Content-Disposition", format!("attachment; filename=\"{fname}\"")));
            }
            write_response(writer, 200, asset.mime, &hdrs, &bytes, is_head, req.keep_alive).await?;
            return Ok(true);
        }
        send_error(writer, 404, "resource not found", req).await?;
        return Ok(false);
    }

    // 2. Global control routes at root.
    if req.query.get("pw").is_some_and(|v| v == "x") {
        if user != "*" {
            ctx.auth.revoke_user_sessions(user);
        }
        let nonce = gen_nonce();
        let html = assets::render_msg_html("logged out", "ok bye", "<a href=\"/?h\">continue</a>", &nonce, Some("/?h"));
        send_html(
            writer,
            200,
            &html,
            &nonce,
            &[("Set-Cookie", "cppwd=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax".to_string())],
            is_head,
            true,
        )
        .await?;
        return Ok(true);
    }

    if req.vpath.is_empty() && req.query.contains_key("reset") {
        let nonce = gen_nonce();
        let html = assets::render_msg_html("reset", "client settings cleared", "<a href=\"/\">continue</a>", &nonce, Some("/"));
        send_html(
            writer,
            200,
            &html,
            &nonce,
            &[("Set-Cookie", "cppwd=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax".to_string())],
            is_head,
            true,
        )
        .await?;
        return Ok(true);
    }

    if req.vpath.is_empty() && req.query.contains_key("hc") {
        let nonce = gen_nonce();
        let html = assets::render_svcs_html(&ctx.cfg, &nonce, &ctx.cache_ts, req.host(), &lang);
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    if req.vpath.is_empty() && req.query.contains_key("shares") {
        if user == "*" {
            send_error(writer, 401, "login required to view shares", req).await?;
            return Ok(false);
        }
        let is_admin = ctx.vfs.volumes.iter().any(|v| v.perms_for(user, &ctx.cfg).admin);
        let rows = ctx.state.list_shares(if is_admin { None } else { Some(user) });
        let nonce = gen_nonce();
        let html = assets::render_shares_html(&ctx.cfg, &nonce, &ctx.cache_ts, &rows, now_unix(), &lang);
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    if req.vpath.is_empty() && req.query.contains_key("ru") {
        let filter = req.query.get("filter").map(String::as_str).unwrap_or("");
        let allowed: HashSet<String> = ctx
            .vfs
            .volumes
            .iter()
            .filter(|v| v.perms_for(user, &ctx.cfg).read)
            .map(|v| v.vpath.clone())
            .collect();
        let items = ctx.state.recent_uploads(&allowed, filter, 500);
        let ups: Vec<Value> = items
            .into_iter()
            .map(|e| {
                json!({
                    "vp": format!("/{}", percent_encode_path(&e.vpath())),
                    "sz": e.size,
                    "ip": e.ip,
                    "at": e.at,
                    "un": e.user,
                })
            })
            .collect();
        let payload = json!({ "now": now_unix(), "filter": filter, "ups": ups }).to_string();
        if req.query.contains_key("j") {
            write_response(writer, 200, "application/json; charset=utf-8", &[], payload.as_bytes(), is_head, true).await?;
            return Ok(true);
        }
        let nonce = gen_nonce();
        let html = assets::render_rups_html(&ctx.cfg, &nonce, &ctx.cache_ts, &payload, &lang);
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    if req.query.contains_key("h") {
        let nonce = gen_nonce();
        let (ups, dls) = ctx.state.snapshot_transfers();
        let html = assets::render_splash_html(
            &ctx.cfg,
            &nonce,
            &ctx.cache_ts,
            user,
            ctx.auth.has_accounts(),
            &ctx.vfs.readable_mounts(user, &ctx.cfg),
            &ctx.vfs.writable_mounts(user, &ctx.cfg),
            &ctx.vfs.admin_mounts(user, &ctx.cfg),
            &ups,
            &dls,
            ctx.state.get_index_stats(),
            &lang,
            None,
        );
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    // 3. Resolve VFS or share target.
    let resolved = resolve_with_shares(ctx, req, user);
    let m = match resolved {
        ResolvedTarget::ShareLocked { share_path, .. } => {
            let nonce = gen_nonce();
            let html = assets::render_share_unlock_html(&ctx.cfg, &nonce, &ctx.cache_ts, &share_path, None);
            send_html(writer, 401, &html, &nonce, &[], is_head, req.keep_alive).await?;
            return Ok(true);
        }
        ResolvedTarget::NotFound => {
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
        ResolvedTarget::VirtualRoot => {
            if req.query.contains_key("tree") {
                let kids: Vec<String> = ctx
                    .vfs
                    .virtual_children(&req.vpath, user, &ctx.cfg)
                    .into_iter()
                    .map(|(n, _)| percent_encode_component(&n))
                    .collect();
                let body = json!({ "a": kids }).to_string();
                write_response(writer, 200, "application/json; charset=utf-8", &[], body.as_bytes(), is_head, true).await?;
                return Ok(true);
            }
            if req.query.contains_key("ls") {
                return send_virtual_ls(ctx, writer, req, user, is_head).await;
            }
            let children = ctx.vfs.virtual_children(&req.vpath, user, &ctx.cfg);
            if children.is_empty() && !req.vpath.is_empty() {
                send_error(writer, 404, "not found", req).await?;
                return Ok(false);
            }
            if children.is_empty() && req.vpath.is_empty() {
                let nonce = gen_nonce();
                let (ups, dls) = ctx.state.snapshot_transfers();
                let html = assets::render_splash_html(
                    &ctx.cfg,
                    &nonce,
                    &ctx.cache_ts,
                    user,
                    ctx.auth.has_accounts(),
                    &[],
                    &[],
                    &[],
                    &ups,
                    &dls,
                    ctx.state.get_index_stats(),
                    &lang,
                    None,
                );
                send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
                return Ok(true);
            }
            return send_virtual_browser(ctx, writer, req, user, &children, is_head).await;
        }
        ResolvedTarget::Matched(m) => m,
    };

    if req.query.contains_key("scan") {
        if !m.perms.admin {
            send_error(writer, 403, "admin permission required for rescan", req).await?;
            return Ok(false);
        }
        let state = ctx.state.clone();
        let vtop = m.volume.vpath.clone();
        let root = m.volume.real_root.clone();
        let n = tokio::task::spawn_blocking(move || state.scan_volume(&vtop, &root))
            .await
            .unwrap_or(0);
        let nonce = gen_nonce();
        let html = assets::render_msg_html(
            "rescan done",
            &format!("indexed {n} files in /{}/", m.volume.vpath),
            "<a href=\"/?h\">back to control panel</a>",
            &nonce,
            Some("/?h"),
        );
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    if req.query.contains_key("tree") {
        let json_body = build_tree_json(ctx, &req.vpath, user);
        write_response(writer, 200, "application/json; charset=utf-8", &[], json_body.as_bytes(), is_head, true).await?;
        return Ok(true);
    }

    if !m.perms.any_access() {
        let code = if user == "*" { 401 } else { 403 };
        send_error(writer, code, "no access to this path", req).await?;
        return Ok(false);
    }

    let abs_path = match resolve_safe_path(&m.volume.real_root, &m.rem) {
        Ok(p) => p,
        Err(e) => {
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    let Ok(meta) = fs::metadata(&abs_path) else {
        send_error(writer, 404, "not found", req).await?;
        return Ok(false);
    };

    if meta.is_file() {
        if !m.perms.read && !m.perms.get {
            send_error(writer, if user == "*" { 401 } else { 403 }, "read permission denied", req).await?;
            return Ok(false);
        }
        let is_md_view = req.query.contains_key("v") && abs_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
        let is_edit = req.query.contains_key("edit") || req.query.contains_key("edit2");
        if is_edit && !m.perms.write {
            send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required to edit", req).await?;
            return Ok(false);
        }
        if is_md_view || is_edit {
            let max_bytes = ctx.cfg.txt_max_kib * 1024;
            if meta.len() > max_bytes as u64 {
                send_error(writer, 413, "file exceeds --txt-max inline limit", req).await?;
                return Ok(false);
            }
            let text = fs::read_to_string(&abs_path).unwrap_or_else(|_| {
                let bytes = fs::read(&abs_path).unwrap_or_default();
                String::from_utf8_lossy(&bytes).into_owned()
            });
            let lmod_ms = meta_mtime_unix(&meta) * 1000;
            let nonce = gen_nonce();
            let html = assets::render_md_html(
                &ctx.cfg,
                &nonce,
                &ctx.cache_ts,
                &format!("/{}", req.vpath),
                &text,
                is_edit,
                lmod_ms,
                m.perms.write,
            );
            send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
            return Ok(true);
        }
        return stream_file_download(ctx, writer, req, &abs_path, &meta, &m, is_head).await;
    }

    // Directory target
    if !m.perms.read && !m.perms.write {
        send_error(writer, if user == "*" { 401 } else { 403 }, "directory access denied", req).await?;
        return Ok(false);
    }

    if (req.query.contains_key("zip") || req.query.contains_key("tar")) && m.perms.read {
        if !ctx.cfg.enable_zip || m.volume.has_flag("nozip") {
            send_error(writer, 403, "zip/tar download is disabled", req).await?;
            return Ok(false);
        }
        let is_tar = req.query.contains_key("tar");
        let uarg = req
            .query
            .get(if is_tar { "tar" } else { "zip" })
            .map(String::as_str)
            .unwrap_or("");
        let include_dots = m.perms.dot && !req.query.contains_key("nodot");
        let arc_root = req.vpath.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("files");
        return stream_archive_response(writer, &abs_path, arc_root, &[], is_tar, uarg, ctx.cfg.enable_tarcmp, include_dots, m.share_files.as_deref(), is_head).await;
    }

    let ls_param = req.query.get("ls").map(String::as_str);
    let auto_curl_ls = ls_param.is_none() && (req.ua().starts_with("curl/") || req.ua().starts_with("fetch"));
    let is_ls = ls_param.is_some() || auto_curl_ls;
    let is_basic = req.query.contains_key("b");

    let (dirs, files, logues, readmes) = if m.perms.read {
        build_directory_listing(ctx, &m, &abs_path, req, user)
    } else {
        (Vec::new(), Vec::new(), [String::new(), "upload-only folder".to_string()], [String::new(), String::new()])
    };

    if is_ls {
        let fmt = ls_param.unwrap_or("v");
        return send_ls_response(ctx, writer, req, user, &m.perms, fmt, &dirs, &files, &logues, &readmes, is_head).await;
    }

    // Ensure trailing slash for browser directory views so relative links resolve cleanly.
    if !req.trailing_slash && !req.path_raw.ends_with('/') {
        let loc = format!("{}/{}", req.path_raw, raw_query_suffix(&req.raw_target));
        write_response(writer, 301, "text/plain", &[("Location", loc)], b"", is_head, req.keep_alive).await?;
        return Ok(true);
    }

    let rows: Vec<BrowserRow> = dirs
        .iter()
        .chain(files.iter())
        .map(|it| BrowserRow {
            lead: it["lead"].as_str().unwrap_or("-").to_string(),
            href: it["href"].as_str().unwrap_or("").to_string(),
            name: it["name"].as_str().unwrap_or("").to_string(),
            sz: it["sz"].as_u64().unwrap_or(0),
            ext: it["ext"].as_str().unwrap_or("").to_string(),
            dt: it["dt"].as_str().unwrap_or("").to_string(),
            ts: it["ts"].as_u64().unwrap_or(0),
        })
        .collect();

    let srv_info = html_escape(&ctx.cfg.server_name);
    let url_suf = String::new();
    let nonce = gen_nonce();

    if is_basic {
        let html = assets::render_browser2_html(&ctx.cfg, &req.vpath, &srv_info, m.perms.write, &rows, &url_suf);
        send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
        return Ok(true);
    }

    let ls0_json = if ctx.cfg.force_js || req.cookies.get("js").is_some_and(|v| v == "y") {
        let mut ls_dirs = dirs.clone();
        let mut ls_files = files.clone();
        for x in ls_dirs.iter_mut().chain(ls_files.iter_mut()) {
            if let Some(obj) = x.as_object_mut() {
                obj.remove("name");
                obj.remove("dt");
            }
        }
        Some(
            json!({
                "dirs": ls_dirs,
                "files": ls_files,
                "taglist": [],
                "srvinf": srv_info,
                "acct": user,
                "perms": m.perms.to_vec(),
                "cfg": assets::build_js_ls_cfg(&ctx.cfg, ctx.cfg.enable_index),
                "logues": logues,
                "readmes": readmes,
            })
            .to_string(),
        )
    } else {
        None
    };

    let doc = req.query.get("doc").and_then(|doc_name| {
        if !m.perms.read { return None; }
        let safe = sanitize_filename(doc_name).ok()?;
        let p = abs_path.join(safe);
        let md = fs::metadata(&p).ok()?;
        if !md.is_file() || md.len() > (ctx.cfg.txt_max_kib * 1024) as u64 {
            return Some("( size of textfile exceeds serverside limit )".to_string());
        }
        Some(fs::read_to_string(&p).unwrap_or_else(|_| "( textfile not found )".to_string()))
    });

    let html = assets::render_browser_html(
        &ctx.cfg,
        &nonce,
        &ctx.cache_ts,
        &req.vpath,
        user,
        m.perms,
        &lang,
        &url_suf,
        &srv_info,
        &rows,
        ls0_json.as_deref(),
        &logues,
        &readmes,
        doc.as_deref(),
    );
    send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
    Ok(true)
}

fn raw_query_suffix(raw_target: &str) -> String {
    raw_target
        .split_once('?')
        .map(|(_, q)| format!("?{q}"))
        .unwrap_or_default()
}

fn build_directory_listing(
    ctx: &ServerCtx,
    m: &VfsMatch,
    abs_path: &Path,
    req: &RequestHead,
    user: &str,
) -> (Vec<Value>, Vec<Value>, [String; 2], [String; 2]) {
    let show_dots = m.perms.dot && (req.query.contains_key("dots") || req.cookies.get("dots").is_some_and(|v| v == "y") || ctx.cfg.enable_dots);
    let hidden = if !show_dots && abs_path.join(".hidden").is_file() {
        read_dothidden(abs_path)
    } else {
        Default::default()
    };
    let can_zip = ctx.cfg.enable_zip && !m.volume.has_flag("nozip");
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut readmes = [String::new(), String::new()];

    if let Ok(rd) = fs::read_dir(abs_path) {
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".PARTIAL") || name.contains(".PARTIAL-") {
                continue;
            }
            if let Some(ref allowed) = m.share_files {
                if !allowed.iter().any(|a| a == &name) {
                    continue;
                }
            }
            if !show_dots && (is_dotfile(&name) || hidden.contains(&name)) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let ts = meta_mtime_unix(&meta);
            let dt = format_datetime(ts);
            let is_dir = meta.is_dir();
            if is_dir {
                let href = format!("{}/", percent_encode_component(&name));
                let lead = if can_zip {
                    format!("<a href=\"{href}?zip=crc\" rel=\"nofollow\">zip</a>")
                } else {
                    "DIR".to_string()
                };
                let sz = if ctx.cfg.enable_index {
                    let sub_rel = vjoin(&m.rem, &name);
                    ctx.state.dir_summary(&m.volume.vpath, &sub_rel).0
                } else {
                    0
                };
                dirs.push(json!({
                    "lead": lead,
                    "href": href,
                    "name": format!("{name}/"),
                    "sz": sz,
                    "ext": "---",
                    "dt": dt,
                    "ts": ts,
                    "tags": {},
                }));
            } else {
                let lower = name.to_ascii_lowercase();
                if lower == "preamble.md" || lower == "readme.md" {
                    if let Ok(md_txt) = fs::read_to_string(entry.path()) {
                        if md_txt.len() <= ctx.cfg.txt_max_kib * 1024 {
                            if lower == "preamble.md" {
                                readmes[0] = md_txt;
                            } else {
                                readmes[1] = md_txt;
                            }
                        }
                    }
                }
                let ext = name
                    .rsplit_once('.')
                    .map(|(_, e)| {
                        let s: String = e.chars().take(16).collect();
                        s
                    })
                    .unwrap_or_else(|| "%".to_string());
                files.push(json!({
                    "lead": "-",
                    "href": percent_encode_component(&name),
                    "name": name,
                    "sz": meta.len(),
                    "ext": ext,
                    "dt": dt,
                    "ts": ts,
                    "tags": {},
                }));
            }
        }
    }

    // Include child virtual mount points if this directory is above another mount.
    if m.share_key.is_none() {
        for (child, _) in ctx.vfs.virtual_children(&req.vpath, user, &ctx.cfg) {
            let exists = dirs.iter().any(|d| d["name"].as_str() == Some(&format!("{child}/")));
            if !exists {
                let href = format!("{}/", percent_encode_component(&child));
                dirs.push(json!({
                    "lead": "DIR",
                    "href": href,
                    "name": format!("{child}/"),
                    "sz": 0,
                    "ext": "---",
                    "dt": format_datetime(0),
                    "ts": 0,
                    "tags": {},
                }));
            }
        }
    }

    let logues = if dirs.is_empty() && files.is_empty() && readmes[0].is_empty() && readmes[1].is_empty() {
        [String::new(), "this folder is empty".to_string()]
    } else {
        [String::new(), String::new()]
    };
    (dirs, files, logues, readmes)
}

async fn send_ls_response(
    ctx: &ServerCtx,
    writer: &mut OwnedWriteHalf,
    _req: &RequestHead,
    user: &str,
    perms: &Perms,
    fmt: &str,
    dirs: &[Value],
    files: &[Value],
    logues: &[String; 2],
    readmes: &[String; 2],
    is_head: bool,
) -> io::Result<bool> {
    if matches!(fmt, "t" | "txt" | "v") {
        let mut lines = vec![
            format!("# acct: {user}"),
            format!("# perms: {:?}", perms.to_vec()),
            format!("# srvinf: {}", ctx.cfg.server_name),
        ];
        for item in dirs.iter().chain(files.iter()) {
            let dt = item["dt"].as_str().unwrap_or("");
            let sz = item["sz"].as_u64().unwrap_or(0);
            let nm = item["name"].as_str().unwrap_or("");
            if fmt == "v" {
                lines.push(format!("{dt}  {:>6}  {nm}", humansize(sz, true)));
            } else {
                lines.push(format!("{dt}  {sz:>12}  {nm}"));
            }
        }
        let body = format!("{}\n", lines.join("\n"));
        write_response(writer, 200, "text/plain; charset=utf-8", &[], body.as_bytes(), is_head, true).await?;
        return Ok(true);
    }

    let mut clean_dirs = dirs.to_vec();
    let mut clean_files = files.to_vec();
    for x in clean_dirs.iter_mut().chain(clean_files.iter_mut()) {
        if let Some(obj) = x.as_object_mut() {
            obj.remove("name");
            obj.remove("dt");
        }
    }
    let mut obj = json!({
        "dirs": clean_dirs,
        "files": clean_files,
        "taglist": [],
        "srvinf": html_escape(&ctx.cfg.server_name),
        "acct": user,
        "perms": perms.to_vec(),
        "cfg": assets::build_js_ls_cfg(&ctx.cfg, ctx.cfg.enable_index),
        "logues": logues,
        "readmes": readmes,
    });
    if let Some(fnugg) = _req.header("fnugg") {
        obj["fnugg"] = Value::String(fnugg.to_string());
    }
    let body = obj.to_string();
    write_response(writer, 200, "application/json; charset=utf-8", &[], body.as_bytes(), is_head, true).await?;
    Ok(true)
}

async fn send_virtual_ls(
    ctx: &ServerCtx,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    is_head: bool,
) -> io::Result<bool> {
    let children = ctx.vfs.virtual_children(&req.vpath, user, &ctx.cfg);
    let dirs: Vec<Value> = children
        .into_iter()
        .map(|(n, p)| {
            json!({
                "lead": "DIR",
                "href": format!("{}/", percent_encode_component(&n)),
                "name": format!("{n}/"),
                "sz": 0,
                "ext": "---",
                "dt": format_datetime(0),
                "ts": 0,
                "perms": p.to_vec(),
                "tags": {},
            })
        })
        .collect();
    let fmt = req.query.get("ls").map(String::as_str).unwrap_or("j");
    send_ls_response(
        ctx,
        writer,
        req,
        user,
        &Perms::READ_ONLY,
        fmt,
        &dirs,
        &[],
        &[String::new(), String::new()],
        &[String::new(), String::new()],
        is_head,
    )
    .await
}

async fn send_virtual_browser(
    ctx: &ServerCtx,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    children: &[(String, Perms)],
    is_head: bool,
) -> io::Result<bool> {
    let rows: Vec<BrowserRow> = children
        .iter()
        .map(|(n, _)| BrowserRow {
            lead: "DIR".to_string(),
            href: format!("{}/", percent_encode_component(n)),
            name: format!("{n}/"),
            sz: 0,
            ext: "---".to_string(),
            dt: format_datetime(0),
            ts: 0,
        })
        .collect();
    let nonce = gen_nonce();
    let lang = req.lang(&ctx.cfg);
    let html = assets::render_browser_html(
        &ctx.cfg,
        &nonce,
        &ctx.cache_ts,
        &req.vpath,
        user,
        Perms::READ_ONLY,
        &lang,
        "",
        &html_escape(&ctx.cfg.server_name),
        &rows,
        None,
        &[String::new(), String::new()],
        &[String::new(), String::new()],
        None,
    );
    send_html(writer, 200, &html, &nonce, &[], is_head, req.keep_alive).await?;
    Ok(true)
}

fn build_tree_json(ctx: &ServerCtx, vpath: &str, user: &str) -> String {
    fn gen(ctx: &ServerCtx, top: &str, target: &str, user: &str) -> Value {
        let mut map = serde_json::Map::new();
        let excl = if !target.is_empty() {
            let (head, tail) = match target.split_once('/') {
                Some((h, t)) => (h, t),
                None => (target, ""),
            };
            let next_top = vjoin(top, head);
            map.insert(format!("k{}", percent_encode_component(head)), gen(ctx, &next_top, tail, user));
            Some(head)
        } else {
            None
        };
        let mut dirs: Vec<String> = Vec::new();
        if let Some(m) = ctx.vfs.resolve(top, user, &ctx.cfg) {
            if m.perms.read {
                if let Ok(abs) = resolve_safe_path(&m.volume.real_root, &m.rem) {
                    if let Ok(rd) = fs::read_dir(abs) {
                        for e in rd.flatten() {
                            if e.file_type().is_ok_and(|ft| ft.is_dir()) {
                                let name = e.file_name().to_string_lossy().into_owned();
                                if !m.perms.dot && is_dotfile(&name) {
                                    continue;
                                }
                                if excl != Some(name.as_str()) {
                                    dirs.push(percent_encode_component(&name));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (child, _) in ctx.vfs.virtual_children(top, user, &ctx.cfg) {
            if excl != Some(child.as_str()) {
                let enc = percent_encode_component(&child);
                if !dirs.contains(&enc) {
                    dirs.push(enc);
                }
            }
        }
        dirs.sort();
        map.insert("a".to_string(), json!(dirs));
        Value::Object(map)
    }
    gen(ctx, "", vpath, user).to_string()
}

async fn stream_file_download(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    abs_path: &Path,
    meta: &fs::Metadata,
    m: &VfsMatch,
    is_head: bool,
) -> io::Result<bool> {
    let size = meta.len();
    let mtime = meta_mtime_unix(meta);
    let etag = format!("\"{mtime:x}-{size:x}\"");
    let last_mod = format_http_date(mtime);
    if req.header("if-none-match").is_some_and(|v| v == etag) {
        write_response(writer, 304, "text/plain", &[("ETag", etag), ("Last-Modified", last_mod)], &[], true, req.keep_alive).await?;
        return Ok(true);
    }

    let filename = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let mime = if req.query.contains_key("raw") {
        "text/plain; charset=utf-8"
    } else {
        guess_mime(&filename)
    };

    let mut headers = vec![
        ("ETag", etag),
        ("Last-Modified", last_mod),
        ("Accept-Ranges", "bytes".to_string()),
    ];
    if let Some(dl_name) = req.query.get("dl") {
        let name = if dl_name.is_empty() { filename.as_str() } else { dl_name.as_str() };
        let ascii_fallback: String = name.chars().map(|c| if c.is_ascii() && c != '"' { c } else { '_' }).collect();
        let enc = percent_encode_component(name);
        headers.push((
            "Content-Disposition",
            format!("attachment; filename=\"{ascii_fallback}\"; filename*=UTF-8''{enc}"),
        ));
    }

    let (status, start, end) = if let Some(range_hdr) = req.header("range") {
        match parse_single_range(range_hdr, size) {
            Some((s, e)) => {
                headers.push(("Content-Range", format!("bytes {s}-{e}/{size}")));
                (206u16, s, e)
            }
            None => {
                headers.push(("Content-Range", format!("bytes */{size}")));
                write_response(writer, 416, "text/plain", &headers, b"", is_head, req.keep_alive).await?;
                return Ok(true);
            }
        }
    } else if size == 0 {
        write_response(writer, 200, mime, &headers, b"", is_head, req.keep_alive).await?;
        return Ok(true);
    } else {
        (200u16, 0, size - 1)
    };

    let send_len = if size == 0 { 0 } else { end - start + 1 };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: {}\r\n",
        status,
        status_reason(status),
        mime,
        send_len,
        if req.keep_alive { "keep-alive" } else { "close" }
    );
    for (k, v) in &headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes()).await?;
    if is_head || send_len == 0 {
        writer.flush().await?;
        return Ok(true);
    }

    let vdir = format!("/{}/", vsplit(&vjoin(&m.req_vtop, &m.rem)).0).replace("//", "/");
    let tid = ctx.state.begin_transfer(false, &vdir, &filename, send_len);
    let mut file = match tokio::fs::File::open(abs_path).await {
        Ok(f) => f,
        Err(e) => {
            ctx.state.end_transfer(tid);
            return Err(e);
        }
    };
    if start > 0 {
        use tokio::io::AsyncSeekExt;
        file.seek(SeekFrom::Start(start)).await?;
    }
    let mut buf = vec![0u8; IO_CHUNK];
    let mut left = send_len;
    let mut sent = 0u64;
    while left > 0 {
        let want = (left as usize).min(buf.len());
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            break;
        }
        if let Err(e) = writer.write_all(&buf[..n]).await {
            ctx.state.end_transfer(tid);
            return Err(e);
        }
        sent += n as u64;
        left -= n as u64;
        ctx.state.update_transfer(tid, sent);
    }
    ctx.state.end_transfer(tid);
    writer.flush().await?;
    Ok(true)
}

pub fn parse_single_range(hdr: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = hdr.trim().strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: u64 = b.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

#[allow(clippy::too_many_arguments)]
async fn stream_archive_response(
    writer: &mut OwnedWriteHalf,
    base_dir: &Path,
    arc_root: &str,
    selected: &[String],
    is_tar: bool,
    uarg: &str,
    allow_tarcmp: bool,
    include_dots: bool,
    share_files: Option<&[String]>,
    is_head: bool,
) -> io::Result<bool> {
    let use_gz = is_tar && allow_tarcmp && uarg.contains("gz");
    let use_deflate = !is_tar && uarg.contains("defl");
    let (mime, ext) = if is_tar {
        if use_gz { ("application/gzip", "tar.gz") } else { ("application/x-tar", "tar") }
    } else {
        ("application/zip", "zip")
    };
    let clean_name = sanitize_filename(arc_root).unwrap_or_else(|_| "archive".to_string());
    let disp = format!("attachment; filename=\"{clean_name}.{ext}\"");
    write_chunked_header(writer, 200, mime, &[("Content-Disposition", disp)]).await?;
    if is_head {
        finish_chunked(writer).await?;
        return Ok(false);
    }
    let entries = archive::collect_entries(base_dir, if selected.is_empty() { &clean_name } else { "" }, selected, include_dots, share_files);
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
    let task = tokio::task::spawn_blocking(move || {
        struct ChanWriter {
            tx: mpsc::Sender<Vec<u8>>,
            buf: Vec<u8>,
        }
        impl Write for ChanWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.buf.extend_from_slice(data);
                if self.buf.len() >= 32 * 1024 {
                    let chunk = std::mem::take(&mut self.buf);
                    self.tx
                        .blocking_send(chunk)
                        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client closed"))?;
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                if !self.buf.is_empty() {
                    let chunk = std::mem::take(&mut self.buf);
                    self.tx
                        .blocking_send(chunk)
                        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client closed"))?;
                }
                Ok(())
            }
        }
        let mut cw = ChanWriter { tx, buf: Vec::with_capacity(64 * 1024) };
        if is_tar {
            let _ = archive::write_tar_stream(&mut cw, &entries, use_gz);
        } else {
            let _ = archive::write_zip_stream(&mut cw, &entries, use_deflate);
        }
        let _ = cw.flush();
    });

    while let Some(chunk) = rx.recv().await {
        write_chunk(writer, &chunk).await?;
    }
    let _ = task.await;
    finish_chunked(writer).await?;
    Ok(false)
}

async fn handle_post(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    // Share unlock POST does not require prior volume permissions.
    let ctype = req.header("content-type").unwrap_or("").to_ascii_lowercase();
    if ctype.starts_with("multipart/form-data") {
        return handle_post_multipart(ctx, reader, writer, req, user).await;
    }

    if req.query.contains_key("eshare") {
        let _ = drain_request_body(reader, req).await;
        return handle_eshare(ctx, writer, req, user).await;
    }

    if req.query.contains_key("smsg") {
        let _ = drain_request_body(reader, req).await;
        if let Some(msg) = req.query.get("smsg") {
            eprintln!("[copyparty:smsg] @{user}: {msg}");
        }
        write_response(writer, 200, "text/plain; charset=utf-8", &[], b"ok\n", false, true).await?;
        return Ok(true);
    }

    if req.query.contains_key("delete") {
        let _ = drain_request_body(reader, req).await;
        return handle_delete_method(ctx, writer, req, user).await;
    }

    if req.query.contains_key("move") {
        let _ = drain_request_body(reader, req).await;
        let dst = req.query.get("move").map(String::as_str).unwrap_or("");
        return handle_move_or_copy(ctx, writer, req, user, dst, false, true).await;
    }

    if req.query.contains_key("copy") {
        let _ = drain_request_body(reader, req).await;
        let dst = req.query.get("copy").map(String::as_str).unwrap_or("");
        return handle_move_or_copy(ctx, writer, req, user, dst, true, true).await;
    }

    if req.query.contains_key("raw") {
        return handle_raw_upload(ctx, reader, writer, req, user, false).await;
    }

    if ctype.starts_with("application/json") || ctype.starts_with("text/plain") {
        let body_bytes = match read_body_limited(reader, req, MAX_JSON_BODY).await {
            Ok(b) => b,
            Err((code, msg)) => {
                send_error(writer, code, &msg, req).await?;
                return Ok(false);
            }
        };
        let body: Value = match serde_json::from_slice(&body_bytes) {
            Ok(v) => v,
            Err(_) => {
                send_error(writer, 422, "invalid JSON body", req).await?;
                return Ok(false);
            }
        };
        if req.query.contains_key("srch") || body.get("srch").is_some() {
            return handle_search(ctx, writer, req, user, &body).await;
        }
        if req.query.contains_key("share") {
            return handle_create_share(ctx, writer, req, user, &body).await;
        }
        if req.query.contains_key("delete") {
            return handle_delete_json(ctx, writer, req, user, &body).await;
        }
        return handle_up2k_handshake(ctx, writer, req, user, &body).await;
    }

    if ctype.starts_with("application/octet-stream") {
        return handle_up2k_binary(ctx, reader, writer, req, user).await;
    }

    if ctype.starts_with("application/x-www-form-urlencoded") {
        let body_bytes = match read_body_limited(reader, req, 64 * 1024).await {
            Ok(b) => b,
            Err((code, msg)) => {
                send_error(writer, code, &msg, req).await?;
                return Ok(false);
            }
        };
        let form = parse_query(&String::from_utf8_lossy(&body_bytes));
        if let Some(msg) = form.get("msg") {
            eprintln!("[copyparty:msg] @{user}: {msg}");
            let nonce = gen_nonce();
            let html = assets::render_msg_html("message sent", "ok", "<a href=\"./\">back</a>", &nonce, Some("./"));
            send_html(writer, 200, &html, &nonce, &[], false, req.keep_alive).await?;
            return Ok(true);
        }
        write_response(writer, 200, "text/plain", &[], b"ok\n", false, req.keep_alive).await?;
        return Ok(true);
    }

    let _ = drain_request_body(reader, req).await;
    send_error(writer, 405, "unsupported POST content-type", req).await?;
    Ok(false)
}

async fn handle_post_multipart(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    let ctype = req.header("content-type").unwrap_or("");
    let Some(boundary) = extract_boundary(ctype) else {
        let _ = drain_request_body(reader, req).await;
        send_error(writer, 400, "missing multipart boundary", req).await?;
        return Ok(false);
    };

    // Parse multipart stream directly; spool file parts to disk immediately when large.
    let spool_dir = ctx.state.state_dir.join("tmp");
    let _ = fs::create_dir_all(&spool_dir);
    let parsed = match parse_multipart_stream(reader, req, &boundary, &spool_dir, ctx.cfg.max_upload_bytes).await {
        Ok(p) => p,
        Err((code, msg)) => {
            send_error(writer, code, &msg, req).await?;
            return Ok(false);
        }
    };

    let act = parsed
        .fields
        .get("act")
        .map(String::as_str)
        .unwrap_or(if parsed.files.is_empty() { "" } else { "bput" });

    let cleanup = |files: &[SpoolFile]| {
        for f in files {
            let _ = fs::remove_file(&f.temp_path);
        }
    };

    match act {
        "login" => {
            cleanup(&parsed.files);
            let un = parsed.fields.get("uname").map(String::as_str).unwrap_or("");
            let pw = parsed.fields.get("cppwd").map(String::as_str).unwrap_or("");
            let ok_user = if !un.is_empty() {
                ctx.auth.verify_credentials(un, pw).then(|| un.to_string())
            } else {
                ctx.auth.verify_combined_secret(pw)
            };
            let nonce = gen_nonce();
            if let Some(authed) = ok_user {
                let tok = ctx.auth.create_session(&authed);
                let dst = if req.vpath.is_empty() {
                    "/?h".to_string()
                } else {
                    format!("/{}/", req.vpath)
                };
                let html = assets::render_msg_html(
                    "login ok",
                    &format!("welcome, {authed}"),
                    &format!("<a href=\"{}\">continue</a>", html_escape(&dst)),
                    &nonce,
                    Some(&dst),
                );
                let ck = format!("cppwd={tok}; Path=/; HttpOnly; SameSite=Lax");
                send_html(writer, 200, &html, &nonce, &[("Set-Cookie", ck)], false, req.keep_alive).await?;
            } else {
                let html = assets::render_msg_html(
                    "login failed",
                    "wrong username or password",
                    "<a href=\"/?h\">try again</a>",
                    &nonce,
                    None,
                );
                send_html(writer, 401, &html, &nonce, &[], false, req.keep_alive).await?;
            }
            Ok(true)
        }
        "share_login" => {
            cleanup(&parsed.files);
            let shr_clean = ctx.cfg.shr_prefix.trim_matches('/');
            let skey = req
                .vpath
                .strip_prefix(&format!("{shr_clean}/"))
                .and_then(|s| s.split('/').next())
                .unwrap_or("");
            let pw = parsed.fields.get("cppwd").map(String::as_str).unwrap_or("");
            let nonce = gen_nonce();
            if let Some(shr) = ctx.state.get_share(skey) {
                if verify_share_secret(&ctx.state.salt, &shr.key, &shr.pw_hash, pw) {
                    let tok = make_share_cookie_token(&ctx.state.salt, &shr.key, &shr.pw_hash);
                    let dst = format!("/{shr_clean}/{}/", shr.key);
                    let ck = format!("cpshr_{}={tok}; Path=/{shr_clean}/{}/; HttpOnly; SameSite=Lax", shr.key, shr.key);
                    let html = assets::render_msg_html("unlocked", "share unlocked", &format!("<a href=\"{dst}\">continue</a>"), &nonce, Some(&dst));
                    send_html(writer, 200, &html, &nonce, &[("Set-Cookie", ck)], false, req.keep_alive).await?;
                    return Ok(true);
                }
            }
            let html = assets::render_share_unlock_html(&ctx.cfg, &nonce, &ctx.cache_ts, &req.path_raw, Some("wrong password"));
            send_html(writer, 401, &html, &nonce, &[], false, req.keep_alive).await?;
            Ok(true)
        }
        "logout" => {
            cleanup(&parsed.files);
            if user != "*" {
                ctx.auth.revoke_user_sessions(user);
            }
            let nonce = gen_nonce();
            let html = assets::render_msg_html("logout", "ok bye", "<a href=\"/?h\">continue</a>", &nonce, Some("/?h"));
            send_html(
                writer,
                200,
                &html,
                &nonce,
                &[("Set-Cookie", "cppwd=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax".to_string())],
                false,
                true,
            )
            .await?;
            Ok(true)
        }
        "mkdir" => {
            cleanup(&parsed.files);
            let name = parsed.fields.get("name").map(String::as_str).unwrap_or("");
            let m = match resolve_with_shares(ctx, req, user) {
                ResolvedTarget::Matched(m) => m,
                _ => {
                    send_error(writer, 404, "not found", req).await?;
                    return Ok(false);
                }
            };
            if !m.perms.write {
                send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
                return Ok(false);
            }
            let safe = match sanitize_filename(name) {
                Ok(s) => s,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            let rel = vjoin(&m.rem, &safe);
            let dst = match resolve_safe_path(&m.volume.real_root, &rel) {
                Ok(p) => p,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            if let Err(e) = fs::create_dir_all(&dst) {
                send_error(writer, 500, &format!("mkdir failed: {e}"), req).await?;
                return Ok(false);
            }
            let new_vp = format!("/{}/", vjoin(&req.vpath, &safe));
            let nonce = gen_nonce();
            let html = assets::render_msg_html("created", &format!("created {new_vp}"), &format!("<a href=\"{new_vp}\">open folder</a>"), &nonce, Some(&new_vp));
            send_html(writer, 201, &html, &nonce, &[("X-New-Dir", percent_encode_path(&new_vp))], false, req.keep_alive).await?;
            Ok(true)
        }
        "new_md" => {
            cleanup(&parsed.files);
            let raw_name = parsed.fields.get("name").map(String::as_str).unwrap_or("");
            let m = match resolve_with_shares(ctx, req, user) {
                ResolvedTarget::Matched(m) => m,
                _ => {
                    send_error(writer, 404, "not found", req).await?;
                    return Ok(false);
                }
            };
            if !m.perms.write {
                send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
                return Ok(false);
            }
            let mut safe = match sanitize_filename(raw_name) {
                Ok(s) => s,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            if !safe.contains('.') {
                safe.push_str(".md");
            }
            let rel = vjoin(&m.rem, &safe);
            let dst = match resolve_safe_path(&m.volume.real_root, &rel) {
                Ok(p) => p,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            if !dst.exists() {
                if let Err(e) = File::create(&dst) {
                    send_error(writer, 500, &format!("create failed: {e}"), req).await?;
                    return Ok(false);
                }
            }
            let edit_url = format!("/{}?edit", percent_encode_path(&vjoin(&req.vpath, &safe)));
            let nonce = gen_nonce();
            let html = assets::render_msg_html("new file", "created", &format!("<a href=\"{edit_url}\">edit</a>"), &nonce, Some(&edit_url));
            send_html(writer, 201, &html, &nonce, &[], false, req.keep_alive).await?;
            Ok(true)
        }
        "tput" => {
            cleanup(&parsed.files);
            let m = match resolve_with_shares(ctx, req, user) {
                ResolvedTarget::Matched(m) => m,
                _ => {
                    send_error(writer, 404, "not found", req).await?;
                    return Ok(false);
                }
            };
            if !m.perms.write {
                send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
                return Ok(false);
            }
            let dst = match resolve_safe_path(&m.volume.real_root, &m.rem) {
                Ok(p) => p,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            let cli_lastmod: i64 = parsed
                .fields
                .get("lastmod")
                .and_then(|s| s.parse().ok())
                .unwrap_or(-1);
            if let Ok(meta) = fs::metadata(&dst) {
                let srv_ms = (meta_mtime_unix(&meta) * 1000) as i64;
                if cli_lastmod >= 0 && (cli_lastmod - srv_ms).abs() >= 1000 {
                    let resp = json!({ "ok": false, "lastmod": srv_ms, "now": now_unix_ms() }).to_string();
                    write_response(writer, 200, "application/json", &[], resp.as_bytes(), false, req.keep_alive).await?;
                    return Ok(true);
                }
            }
            let content = parsed.fields.get("body").map(String::as_str).unwrap_or("");
            if let Err(e) = super::state::write_atomic(&dst, content.as_bytes()) {
                send_error(writer, 500, &e, req).await?;
                return Ok(false);
            }
            let new_ms = fs::metadata(&dst).map(|md| meta_mtime_unix(&md) * 1000).unwrap_or_else(|_| now_unix_ms());
            let (prel, fname) = vsplit(&m.rem);
            let wark = super::state::up2k_wark_from_metadata(&ctx.state.salt, content.len() as u64, new_ms / 1000, &prel, &fname);
            ctx.state.record_file(&m.volume.vpath, &prel, &fname, content.len() as u64, new_ms / 1000, wark.clone(), wark, &req.peer_ip, user, now_unix());
            ctx.state.persist_index();
            let resp = json!({ "ok": true, "lastmod": new_ms }).to_string();
            write_response(writer, 200, "application/json", &[], resp.as_bytes(), false, req.keep_alive).await?;
            Ok(true)
        }
        "zip" => {
            cleanup(&parsed.files);
            let m = match resolve_with_shares(ctx, req, user) {
                ResolvedTarget::Matched(m) => m,
                _ => {
                    send_error(writer, 404, "not found", req).await?;
                    return Ok(false);
                }
            };
            if !m.perms.read || !ctx.cfg.enable_zip || m.volume.has_flag("nozip") {
                send_error(writer, 403, "zip/tar download not allowed", req).await?;
                return Ok(false);
            }
            let list_raw = parsed.fields.get("files").map(String::as_str).unwrap_or("");
            let selected: Vec<String> = list_raw
                .lines()
                .map(|l| percent_decode(l.trim()))
                .filter(|s| !s.is_empty())
                .collect();
            let is_tar = req.query.contains_key("tar");
            let uarg = req.query.get(if is_tar { "tar" } else { "zip" }).map(String::as_str).unwrap_or("");
            let abs = match resolve_safe_path(&m.volume.real_root, &m.rem) {
                Ok(p) => p,
                Err(e) => {
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            let include_dots = m.perms.dot && !req.query.contains_key("nodot");
            let arc_name = format!("sel-{}", req.vpath.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("files"));
            stream_archive_response(writer, &abs, &arc_name, &selected, is_tar, uarg, ctx.cfg.enable_tarcmp, include_dots, m.share_files.as_deref(), false).await
        }
        "bput" | "uput" => {
            let m = match resolve_with_shares(ctx, req, user) {
                ResolvedTarget::Matched(m) => m,
                _ => {
                    cleanup(&parsed.files);
                    send_error(writer, 404, "not found", req).await?;
                    return Ok(false);
                }
            };
            if !m.perms.write {
                cleanup(&parsed.files);
                send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
                return Ok(false);
            }
            let base_dir = match resolve_safe_path(&m.volume.real_root, &m.rem) {
                Ok(p) => p,
                Err(e) => {
                    cleanup(&parsed.files);
                    send_error(writer, 400, &e, req).await?;
                    return Ok(false);
                }
            };
            let _ = fs::create_dir_all(&base_dir);
            let mut uploaded = Vec::new();
            let mut total_bytes = 0u64;
            for sf in &parsed.files {
                let Ok(safe_name) = sanitize_filename(&sf.filename) else {
                    let _ = fs::remove_file(&sf.temp_path);
                    continue;
                };
                let dst = base_dir.join(&safe_name);
                if dst.exists() && !m.perms.delete {
                    let _ = fs::remove_file(&sf.temp_path);
                    continue;
                }
                if fs::rename(&sf.temp_path, &dst).is_err() {
                    let _ = fs::copy(&sf.temp_path, &dst);
                    let _ = fs::remove_file(&sf.temp_path);
                }
                let now = now_unix();
                let sz = fs::metadata(&dst).map(|md| md.len()).unwrap_or(sf.size);
                let wark = super::state::compute_file_wark(&ctx.state.salt, &dst, sz)
                    .unwrap_or_else(|_| super::state::up2k_wark_from_metadata(&ctx.state.salt, sz, now, &m.rem, &safe_name));
                ctx.state.record_file(&m.volume.vpath, &m.rem, &safe_name, sz, now, wark.clone(), wark, &req.peer_ip, user, now);
                total_bytes += sz;
                let url = format!("http://{}/{}", req.host(), percent_encode_path(&vjoin(&req.vpath, &safe_name)));
                uploaded.push((safe_name, sz, url));
            }
            ctx.state.persist_index();

            let want_url = req.query.get("want").is_some_and(|w| w == "url")
                || req.header("accept").is_some_and(|a| a.eq_ignore_ascii_case("url"));
            let want_json = req.header("accept").is_some_and(|a| a.contains("application/json"));
            if want_url {
                let txt = uploaded.iter().map(|(_, _, u)| u.as_str()).collect::<Vec<_>>().join("\n") + "\n";
                write_response(writer, 201, "text/plain; charset=utf-8", &[], txt.as_bytes(), false, true).await?;
            } else if want_json {
                let files_j: Vec<Value> = uploaded.iter().map(|(n, sz, u)| json!({ "name": n, "sz": sz, "url": u })).collect();
                let body = json!({ "status": "OK", "sz": total_bytes, "files": files_j }).to_string();
                write_response(writer, 201, "application/json; charset=utf-8", &[], body.as_bytes(), false, true).await?;
            } else {
                let nonce = gen_nonce();
                let links = uploaded
                    .iter()
                    .map(|(n, sz, u)| format!("<li><a href=\"{}\">{}</a> ({sz} bytes)</li>", html_escape(u), html_escape(n)))
                    .collect::<String>();
                let back = if req.vpath.is_empty() { "/".to_string() } else { format!("/{}/", percent_encode_path(&req.vpath)) };
                let html = assets::render_msg_html(
                    "upload complete",
                    &format!("uploaded {} file(s), {total_bytes} bytes", uploaded.len()),
                    &format!("<ul>{links}</ul><a href=\"{back}\">back</a>"),
                    &nonce,
                    None,
                );
                send_html(writer, 201, &html, &nonce, &[], false, req.keep_alive).await?;
            }
            Ok(true)
        }
        _ => {
            cleanup(&parsed.files);
            send_error(writer, 422, &format!("unsupported multipart action '{act}'"), req).await?;
            Ok(false)
        }
    }
}

struct SpoolFile {
    filename: String,
    temp_path: PathBuf,
    size: u64,
}

struct ParsedMultipart {
    fields: HashMap<String, String>,
    files: Vec<SpoolFile>,
}

fn extract_boundary(ctype: &str) -> Option<String> {
    for part in ctype.split(';') {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("boundary=").or_else(|| p.strip_prefix("BOUNDARY=")) {
            let b = rest.trim().trim_matches('"');
            if !b.is_empty() {
                return Some(b.to_string());
            }
        }
    }
    None
}

/// Streaming multipart parser (bounded memory for fields, spools files straight to disk).
async fn parse_multipart_stream(
    reader: &mut BufReader<OwnedReadHalf>,
    req: &RequestHead,
    boundary: &str,
    spool_dir: &Path,
    max_upload: Option<u64>,
) -> Result<ParsedMultipart, (u16, String)> {
    // Bound multipart size sensibly; spool to disk file first if huge, or parse from reader.
    let raw_limit = max_upload.unwrap_or(512 * 1024 * 1024);
    let body_temp = spool_dir.join(format!("mp-{}-{:016x}.tmp", std::process::id(), rand::random::<u64>()));
    let mut temp_file = File::create(&body_temp).map_err(|e| (500, e.to_string()))?;
    let stream_res = stream_request_body(reader, req, Some(raw_limit.saturating_add(1024 * 1024)), |chunk| {
        temp_file.write_all(chunk).map_err(|e| (500, e.to_string()))
    })
    .await;
    drop(temp_file);
    if let Err(e) = stream_res {
        let _ = fs::remove_file(&body_temp);
        return Err(e);
    }

    let data = fs::read(&body_temp).map_err(|e| (500, e.to_string()));
    let _ = fs::remove_file(&body_temp);
    let bytes = data?;

    let delim = format!("--{boundary}").into_bytes();
    let mut fields = HashMap::new();
    let mut files = Vec::new();
    let mut pos = 0usize;

    while let Some(rel_start) = find_bytes(&bytes[pos..], &delim) {
        let mut cursor = pos + rel_start + delim.len();
        if bytes.get(cursor..cursor + 2) == Some(b"--") {
            break;
        }
        if bytes.get(cursor..cursor + 2) == Some(b"\r\n") {
            cursor += 2;
        } else if bytes.get(cursor) == Some(&b'\n') {
            cursor += 1;
        }
        let header_end = find_bytes(&bytes[cursor..], b"\r\n\r\n")
            .map(|i| (i, 4))
            .or_else(|| find_bytes(&bytes[cursor..], b"\n\n").map(|i| (i, 2)));
        let Some((hdr_len, sep_len)) = header_end else {
            break;
        };
        let hdr_str = String::from_utf8_lossy(&bytes[cursor..cursor + hdr_len]);
        let content_start = cursor + hdr_len + sep_len;
        let next_delim = find_bytes(&bytes[content_start..], &delim).unwrap_or(bytes.len() - content_start);
        let mut content_end = content_start + next_delim;
        if content_end >= content_start + 2 && &bytes[content_end - 2..content_end] == b"\r\n" {
            content_end -= 2;
        } else if content_end >= content_start + 1 && bytes[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        let content = &bytes[content_start..content_end];

        let mut field_name = String::new();
        let mut filename: Option<String> = None;
        for line in hdr_str.lines() {
            if line.to_ascii_lowercase().starts_with("content-disposition:") {
                if let Some(n) = extract_disp_param(line, "name") {
                    field_name = n;
                }
                filename = extract_disp_param(line, "filename");
            }
        }
        if let Some(fname) = filename {
            if !fname.is_empty() {
                let fp = spool_dir.join(format!("up-{}-{:016x}.part", std::process::id(), rand::random::<u64>()));
                fs::write(&fp, content).map_err(|e| (500, e.to_string()))?;
                files.push(SpoolFile {
                    filename: fname,
                    temp_path: fp,
                    size: content.len() as u64,
                });
            }
        } else if !field_name.is_empty() && content.len() <= 8 * 1024 * 1024 {
            fields.insert(field_name, String::from_utf8_lossy(content).into_owned());
        }
        pos = content_start + next_delim;
    }

    Ok(ParsedMultipart { fields, files })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_disp_param(line: &str, key: &str) -> Option<String> {
    let target = format!("{key}=");
    for part in line.split(';') {
        let p = part.trim();
        if p.len() >= target.len() && p[..target.len()].eq_ignore_ascii_case(&target) {
            let v = p[target.len()..].trim().trim_matches('"');
            return Some(v.to_string());
        }
    }
    None
}

async fn handle_up2k_handshake(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    body: &Value,
) -> io::Result<bool> {
    let m = match resolve_with_shares(ctx, req, user) {
        ResolvedTarget::Matched(m) => m,
        _ => {
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
    };
    if !m.perms.write {
        send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
        return Ok(false);
    }
    let Some(name) = body.get("name").and_then(Value::as_str) else {
        send_error(writer, 400, "missing 'name' field", req).await?;
        return Ok(false);
    };
    let size = body.get("size").and_then(Value::as_u64).unwrap_or(0);
    if ctx.cfg.max_upload_bytes.is_some_and(|lim| size > lim) {
        send_error(writer, 413, "file exceeds --max-upload", req).await?;
        return Ok(false);
    }
    let lmod = body.get("lmod").and_then(Value::as_u64).unwrap_or(0);
    let hashes: Vec<String> = body
        .get("hash")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let replace_mode = body.get("replace").and_then(Value::as_str);
    let allow_overwrite = m.perms.delete && matches!(replace_mode, Some("ow" | "replace" | "yes"));
    let allow_dedup = ctx.cfg.enable_dedup && !m.volume.has_flag("nodedup");

    match ctx.state.up2k_handshake(
        &ctx.vfs,
        &m.volume.vpath,
        &m.volume.real_root,
        &m.rem,
        name,
        size,
        lmod,
        hashes,
        &req.peer_ip,
        user,
        allow_overwrite,
        replace_mode,
        allow_dedup,
    ) {
        Ok((code, mut resp)) => {
            if m.share_key.is_some() {
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert("purl".to_string(), Value::String(format!("/{}/", m.req_vtop)));
                }
            }
            let s = resp.to_string();
            write_response(writer, code, "application/json; charset=utf-8", &[], s.as_bytes(), false, true).await?;
            Ok(true)
        }
        Err((code, msg)) => {
            send_error(writer, code, &msg, req).await?;
            Ok(false)
        }
    }
}

async fn handle_up2k_binary(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    let m = match resolve_with_shares(ctx, req, user) {
        ResolvedTarget::Matched(m) => m,
        _ => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
    };
    if !m.perms.write {
        let _ = drain_request_body(reader, req).await;
        send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
        return Ok(false);
    }
    let Some(wark) = req.header("x-up2k-wark").map(str::to_string) else {
        let _ = drain_request_body(reader, req).await;
        send_error(writer, 400, "missing x-up2k-wark header", req).await?;
        return Ok(false);
    };
    let Some(raw_hashes_hdr) = req.header("x-up2k-hash").map(str::to_string) else {
        let _ = drain_request_body(reader, req).await;
        send_error(writer, 400, "missing x-up2k-hash header", req).await?;
        return Ok(false);
    };
    let raw_chashes: Vec<String> = raw_hashes_hdr.split(',').map(|s| s.trim().to_string()).collect();

    let plan = match ctx.state.up2k_lock_chunks(&m.volume.real_root, &wark, &raw_chashes) {
        Ok(p) => p,
        Err((code, msg)) => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, code, &msg, req).await?;
            return Ok(false);
        }
    };

    let subc_ofs = req.header("x-up2k-subc").and_then(|s| s.parse::<u64>().ok());
    let post_len = req.content_length.unwrap_or(0);
    if let Some(ofs) = subc_ofs {
        if plan.chashes.len() != 1 {
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 400, "subchunk upload requires a single chunk hash", req).await?;
            return Ok(false);
        }
        let chunk_len = plan.chunk_size.min(plan.file_size.saturating_sub(plan.offsets[0][0]));
        let final_subc = match ctx.state.up2k_check_subchunk(&m.volume.real_root, &wark, &plan.chashes[0], ofs, post_len, chunk_len) {
            Ok(is_final) => is_final,
            Err((code, msg)) => {
                let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
                let _ = drain_request_body(reader, req).await;
                send_error(writer, code, &msg, req).await?;
                return Ok(false);
            }
        };
        let mut file = match OpenOptions::new().read(true).write(true).open(&plan.partial_path) {
            Ok(f) => f,
            Err(e) => {
                let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
                send_error(writer, 500, &e.to_string(), req).await?;
                return Ok(false);
            }
        };
        if let Err(e) = file.seek(SeekFrom::Start(plan.offsets[0][0] + ofs)) {
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
            send_error(writer, 500, &e.to_string(), req).await?;
            return Ok(false);
        }
        if let Err((code, msg)) = stream_request_body(reader, req, Some(post_len), |buf| {
            file.write_all(buf).map_err(|e| (500, e.to_string()))
        }).await {
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
            send_error(writer, code, &msg, req).await?;
            return Ok(false);
        }
        drop(file);
        if final_subc {
            // Verify assembled chunk hash before accepting.
            if let Ok(mut vf) = File::open(&plan.partial_path) {
                let mut chunk_buf = vec![0u8; chunk_len as usize];
                if vf.seek(SeekFrom::Start(plan.offsets[0][0])).is_ok() && vf.read_exact(&mut chunk_buf).is_ok() {
                    let got = super::state::up2k_chunk_hash(&chunk_buf);
                    if got != plan.chashes[0] {
                        let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
                        send_error(writer, 400, "subchunk SHA-512 mismatch", req).await?;
                        return Ok(false);
                    }
                }
            }
            let _ = clone_chunk_offsets(&plan.partial_path, &plan.offsets[0], chunk_len);
            if let Err((code, msg)) = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &plan.chashes, &plan.chashes) {
                send_error(writer, code, &msg, req).await?;
                return Ok(false);
            }
        } else {
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
        }
        write_response(writer, 200, "text/plain", &[], b"thank", false, req.keep_alive).await?;
        return Ok(true);
    }

    let max_total = plan.file_size.min(plan.chunk_size.saturating_mul(plan.chashes.len() as u64));
    if post_len > max_total {
        let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
        let _ = drain_request_body(reader, req).await;
        send_error(writer, 400, "chunk payload exceeds expected size", req).await?;
        return Ok(false);
    }

    let tid = ctx.state.begin_transfer(true, &format!("/{}/", m.req_vtop), &plan.final_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), post_len);
    let mut file = match OpenOptions::new().read(true).write(true).open(&plan.partial_path) {
        Ok(f) => f,
        Err(e) => {
            ctx.state.end_transfer(tid);
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &[], &plan.chashes);
            send_error(writer, 500, &e.to_string(), req).await?;
            return Ok(false);
        }
    };

    let mut written = Vec::new();
    let mut received_total = 0u64;
    let mut rx_left = post_len;
    let mut buf = vec![0u8; IO_CHUNK];

    for (chash, offsets) in plan.chashes.iter().zip(plan.offsets.iter()) {
        let expected_len = plan.chunk_size.min(rx_left);
        if let Err(e) = file.seek(SeekFrom::Start(offsets[0])) {
            ctx.state.end_transfer(tid);
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
            send_error(writer, 500, &e.to_string(), req).await?;
            return Ok(false);
        }
        let mut hasher = Sha512::new();
        let mut chunk_left = expected_len;
        while chunk_left > 0 {
            let want = (chunk_left as usize).min(buf.len());
            let n = match reader.read(&mut buf[..want]).await {
                Ok(0) => {
                    ctx.state.end_transfer(tid);
                    let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
                    send_error(writer, 400, "client disconnected mid-chunk", req).await?;
                    return Ok(false);
                }
                Ok(n) => n,
                Err(e) => {
                    ctx.state.end_transfer(tid);
                    let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
                    return Err(e);
                }
            };
            hasher.update(&buf[..n]);
            if let Err(e) = file.write_all(&buf[..n]) {
                ctx.state.end_transfer(tid);
                let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
                send_error(writer, 500, &e.to_string(), req).await?;
                return Ok(false);
            }
            chunk_left -= n as u64;
            rx_left -= n as u64;
            received_total += n as u64;
            ctx.state.update_transfer(tid, received_total);
        }
        let got_hash = super::state::ub64_encode(&hasher.finalize()[..33]);
        if got_hash != *chash {
            ctx.state.end_transfer(tid);
            let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
            send_error(writer, 400, &format!("chunk hash mismatch: expected {chash}, got {got_hash}"), req).await?;
            return Ok(false);
        }
        if offsets.len() > 1 {
            drop(file);
            let _ = clone_chunk_offsets(&plan.partial_path, offsets, expected_len);
            file = match OpenOptions::new().read(true).write(true).open(&plan.partial_path) {
                Ok(f) => f,
                Err(e) => {
                    ctx.state.end_transfer(tid);
                    let _ = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes);
                    send_error(writer, 500, &e.to_string(), req).await?;
                    return Ok(false);
                }
            };
        }
        written.push(chash.clone());
    }
    drop(file);
    ctx.state.end_transfer(tid);

    if let Err((code, msg)) = ctx.state.up2k_release_chunks(&m.volume.real_root, &wark, &written, &plan.chashes) {
        send_error(writer, code, &msg, req).await?;
        return Ok(false);
    }
    write_response(writer, 200, "text/plain", &[], b"thank", false, req.keep_alive).await?;
    Ok(true)
}

async fn handle_search(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    body: &Value,
) -> io::Result<bool> {
    if !ctx.cfg.enable_index {
        send_error(writer, 500, "search index is disabled", req).await?;
        return Ok(false);
    }
    let allowed: HashSet<String> = ctx
        .vfs
        .volumes
        .iter()
        .filter(|v| v.perms_for(user, &ctx.cfg).read)
        .map(|v| v.vpath.clone())
        .collect();
    let (hits, trunc) = if body.get("srch").is_some() {
        let size = body.get("size").and_then(Value::as_u64).unwrap_or(0);
        let hashes: Vec<String> = body
            .get("hash")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        (ctx.state.search_by_hashes(&allowed, size, &hashes), false)
    } else {
        let q = body.get("q").and_then(Value::as_str).unwrap_or("");
        let n = body.get("n").and_then(Value::as_u64).unwrap_or(200) as usize;
        ctx.state.search(&allowed, q, n)
    };
    let resp = json!({ "hits": hits, "tag_order": [], "trunc": trunc }).to_string();
    write_response(writer, 200, "application/json; charset=utf-8", &[], resp.as_bytes(), false, true).await?;
    Ok(true)
}

async fn handle_create_share(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    body: &Value,
) -> io::Result<bool> {
    if !ctx.cfg.enable_shares || user == "*" {
        send_error(writer, if user == "*" { 401 } else { 403 }, "login required to create shares", req).await?;
        return Ok(false);
    }
    let raw_key = body.get("k").and_then(Value::as_str).unwrap_or("");
    let skey = if raw_key.is_empty() {
        random_share_key()
    } else {
        match normalize_share_key(raw_key) {
            Ok(k) => k,
            Err(e) => {
                send_error(writer, 400, &e, req).await?;
                return Ok(false);
            }
        }
    };
    let vps: Vec<String> = body
        .get("vp")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if vps.is_empty() {
        send_error(writer, 400, "missing 'vp' selection", req).await?;
        return Ok(false);
    }
    let (vp, files) = if vps.len() == 1 && vps[0].ends_with('/') {
        (normalize_vpath(&vps[0]), Vec::new())
    } else {
        let mut base = String::new();
        let mut fns = Vec::new();
        for item in &vps {
            let norm = normalize_vpath(item);
            let (d, f) = vsplit(&norm);
            if base.is_empty() {
                base = d;
            } else if base != d {
                send_error(writer, 400, "mismatching base paths in share selection", req).await?;
                return Ok(false);
            }
            if !f.is_empty() {
                fns.push(f);
            }
        }
        (base, fns)
    };
    let Some(m) = ctx.vfs.resolve(&vp, user, &ctx.cfg) else {
        send_error(writer, 404, "share source volume not found", req).await?;
        return Ok(false);
    };
    if !ctx.vfs.can_create_share(&m.volume, user, &ctx.cfg) {
        send_error(writer, 403, "not allowed to create shares on this volume", req).await?;
        return Ok(false);
    }
    let req_perms: Vec<&str> = body
        .get("perms")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut granted = Perms::NONE;
    if req_perms.contains(&"read") && m.perms.read { granted.read = true; }
    if req_perms.contains(&"write") && m.perms.write { granted.write = true; }
    if req_perms.contains(&"get") && m.perms.get { granted.get = true; }
    if req_perms.contains(&"dot") && m.perms.dot { granted.dot = true; }
    if !granted.any_access() {
        send_error(writer, 400, "select at least one valid permission you hold", req).await?;
        return Ok(false);
    }
    let pw = body.get("pw").and_then(Value::as_str).unwrap_or("");
    let exp_mins = body
        .get("exp")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    let now = now_unix();
    let rec = ShareRecord {
        key: skey.clone(),
        pw_hash: ctx.state.hash_share_password(pw),
        vpath: vp,
        perms: granted.to_flag_string(),
        files: files.clone(),
        owner: user.to_string(),
        created_at: now,
        expires_at: if exp_mins == 0 { 0 } else { now.saturating_add(exp_mins.saturating_mul(60)) },
    };
    if let Err(e) = ctx.state.create_share(rec) {
        send_error(writer, 400, &e, req).await?;
        return Ok(false);
    }
    let fn_suf = if files.len() == 1 { percent_encode_component(&files[0]) } else { String::new() };
    let shr = ctx.cfg.shr_prefix.trim_end_matches('/');
    // copyparty frontend reads URL from response[15:] after "created share: ".
    let reply = format!("created share: http://{}{shr}/{skey}/{fn_suf}", req.host());
    write_response(writer, 201, "text/plain; charset=utf-8", &[], reply.as_bytes(), false, true).await?;
    Ok(true)
}

async fn handle_eshare(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    if user == "*" {
        send_error(writer, 401, "login required", req).await?;
        return Ok(false);
    }
    let skey = req.query.get("skey").map(String::as_str).unwrap_or("");
    let act = req.query.get("eshare").map(String::as_str).unwrap_or("");
    let is_admin = ctx.vfs.volumes.iter().any(|v| v.perms_for(user, &ctx.cfg).admin);
    let res = if act == "rm" {
        ctx.state.delete_share(skey, user, is_admin)
    } else if let Some(mins_str) = act.strip_prefix('t') {
        match mins_str.parse::<i64>() {
            Ok(m) => ctx.state.extend_share(skey, m, user, is_admin),
            Err(_) => Err("invalid expiry value".to_string()),
        }
    } else {
        Err("unsupported eshare action".to_string())
    };
    match res {
        Ok(()) => {
            write_response(writer, 200, "text/plain; charset=utf-8", &[], b"ok\n", false, true).await?;
            Ok(true)
        }
        Err(e) => {
            send_error(writer, 400, &e, req).await?;
            Ok(false)
        }
    }
}

async fn handle_put(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    handle_raw_upload(ctx, reader, writer, req, user, true).await
}

async fn handle_raw_upload(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    is_put: bool,
) -> io::Result<bool> {
    let m = match resolve_with_shares(ctx, req, user) {
        ResolvedTarget::Matched(m) => m,
        _ => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
    };
    if !m.perms.write {
        let _ = drain_request_body(reader, req).await;
        send_error(writer, if user == "*" { 401 } else { 403 }, "write permission required", req).await?;
        return Ok(false);
    }
    let (prel, raw_name) = vsplit(&m.rem);
    let safe_name = match sanitize_filename(&raw_name) {
        Ok(s) => s,
        Err(e) => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    let rel = vjoin(&prel, &safe_name);
    let dst = match resolve_safe_path(&m.volume.real_root, &rel) {
        Ok(p) => p,
        Err(e) => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    let existed = dst.exists();
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = dst.with_extension(format!("PARTIAL-{:08x}", rand::random::<u32>()));
    let mut file = match File::create(&tmp) {
        Ok(f) => f,
        Err(e) => {
            let _ = drain_request_body(reader, req).await;
            send_error(writer, 500, &e.to_string(), req).await?;
            return Ok(false);
        }
    };
    let tid = ctx.state.begin_transfer(true, &format!("/{prel}"), &safe_name, req.content_length.unwrap_or(0));
    let mut written_so_far = 0u64;
    let res = stream_request_body(reader, req, ctx.cfg.max_upload_bytes, |chunk| {
        file.write_all(chunk).map_err(|e| (500, e.to_string()))?;
        written_so_far += chunk.len() as u64;
        ctx.state.update_transfer(tid, written_so_far);
        Ok(())
    })
    .await;
    drop(file);
    ctx.state.end_transfer(tid);
    let total = match res {
        Ok(n) => n,
        Err((code, msg)) => {
            let _ = fs::remove_file(&tmp);
            send_error(writer, code, &msg, req).await?;
            return Ok(false);
        }
    };
    if fs::rename(&tmp, &dst).is_err() {
        let _ = fs::remove_file(&dst);
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            send_error(writer, 500, &e.to_string(), req).await?;
            return Ok(false);
        }
    }
    let now = now_unix();
    set_file_mtime(&dst, now);
    let wark = super::state::compute_file_wark(&ctx.state.salt, &dst, total)
        .unwrap_or_else(|_| super::state::up2k_wark_from_metadata(&ctx.state.salt, total, now, &prel, &safe_name));
    ctx.state.record_file(&m.volume.vpath, &prel, &safe_name, total, now, wark.clone(), wark, &req.peer_ip, user, now);
    ctx.state.persist_index();

    let status = if is_put && existed { 204 } else { 201 };
    let body = if status == 204 { String::new() } else { format!("http://{}/{}\n", req.host(), percent_encode_path(&vjoin(&m.req_vtop, &rel))) };
    write_response(writer, status, "text/plain; charset=utf-8", &[], body.as_bytes(), false, true).await?;
    Ok(true)
}

async fn handle_options(ctx: &ServerCtx, writer: &mut OwnedWriteHalf, req: &RequestHead) -> io::Result<bool> {
    let allow = if ctx.cfg.enable_dav {
        "GET, HEAD, POST, PUT, DELETE, OPTIONS, PROPFIND, PROPPATCH, MKCOL, COPY, MOVE, LOCK, UNLOCK"
    } else {
        "GET, HEAD, POST, PUT, DELETE, OPTIONS"
    };
    let mut hdrs = vec![("Allow", allow.to_string())];
    if ctx.cfg.enable_dav {
        hdrs.push(("DAV", "1, 2".to_string()));
        hdrs.push(("MS-Author-Via", "DAV".to_string()));
    }
    write_response(writer, 200, "text/plain", &hdrs, b"", req.method == "HEAD", req.keep_alive).await?;
    Ok(true)
}

async fn handle_propfind(
    ctx: &Arc<ServerCtx>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    let _ = drain_request_body(reader, req).await;
    if !ctx.cfg.enable_dav {
        send_error(writer, 405, "WebDAV is disabled", req).await?;
        return Ok(false);
    }
    let depth = req.header("depth").unwrap_or("1").to_ascii_lowercase();
    if depth == "infinity" && !ctx.cfg.dav_inf {
        let body = b"<?xml version=\"1.0\" encoding=\"utf-8\"?><D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>";
        write_response(writer, 403, "application/xml; charset=utf-8", &[], body, false, true).await?;
        return Ok(true);
    }
    let m = match resolve_with_shares(ctx, req, user) {
        ResolvedTarget::Matched(m) => m,
        ResolvedTarget::VirtualRoot => {
            let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">");
            append_dav_response(&mut xml, "/", "", true, 0, now_unix());
            if depth != "0" {
                for (name, _) in ctx.vfs.virtual_children(&req.vpath, user, &ctx.cfg) {
                    let href = format!("/{}/", percent_encode_path(&vjoin(&req.vpath, &name)));
                    append_dav_response(&mut xml, &href, &name, true, 0, now_unix());
                }
            }
            xml.push_str("</D:multistatus>");
            write_response(writer, 207, "text/xml; charset=utf-8", &[], xml.as_bytes(), false, true).await?;
            return Ok(true);
        }
        ResolvedTarget::ShareLocked { .. } => {
            send_error(writer, 401, "share password required", req).await?;
            return Ok(false);
        }
        ResolvedTarget::NotFound => {
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
    };
    if !m.perms.read && !m.perms.get {
        send_error(writer, 401, "authenticate", req).await?;
        return Ok(false);
    }
    let abs = match resolve_safe_path(&m.volume.real_root, &m.rem) {
        Ok(p) => p,
        Err(e) => {
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    let Ok(root_meta) = fs::metadata(&abs) else {
        send_error(writer, 404, "not found", req).await?;
        return Ok(false);
    };

    let base_vp = vjoin(&m.req_vtop, &m.rem);
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">");
    let root_href = if base_vp.is_empty() {
        "/".to_string()
    } else if root_meta.is_dir() {
        format!("/{}/", percent_encode_path(&base_vp))
    } else {
        format!("/{}", percent_encode_path(&base_vp))
    };
    let disp = base_vp.rsplit('/').next().unwrap_or("");
    append_dav_response(&mut xml, &root_href, disp, root_meta.is_dir(), root_meta.len(), meta_mtime_unix(&root_meta));

    if root_meta.is_dir() && depth != "0" {
        let mut stack = vec![(abs.clone(), base_vp.clone(), 0usize)];
        let max_depth = if depth == "infinity" { 32 } else { 1 };
        while let Some((dir, cur_vp, lv)) = stack.pop() {
            if lv >= max_depth {
                continue;
            }
            if let Ok(rd) = fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !m.perms.dot && is_dotfile(&name) {
                        continue;
                    }
                    let Ok(md) = entry.metadata() else {
                        continue;
                    };
                    let vp = vjoin(&cur_vp, &name);
                    let href = if md.is_dir() {
                        format!("/{}/", percent_encode_path(&vp))
                    } else {
                        format!("/{}", percent_encode_path(&vp))
                    };
                    append_dav_response(&mut xml, &href, &name, md.is_dir(), md.len(), meta_mtime_unix(&md));
                    if md.is_dir() && lv + 1 < max_depth && !md.file_type().is_symlink() {
                        stack.push((entry.path(), vp, lv + 1));
                    }
                }
            }
        }
    }
    xml.push_str("</D:multistatus>");
    write_response(writer, 207, "text/xml; charset=utf-8", &[], xml.as_bytes(), false, true).await?;
    Ok(true)
}

fn append_dav_response(out: &mut String, href: &str, name: &str, is_dir: bool, size: u64, mtime: u64) {
    let rt = if is_dir { "<D:collection/>" } else { "" };
    let extra = if is_dir {
        String::new()
    } else {
        format!(
            "<D:getcontentlength>{size}</D:getcontentlength><D:getcontenttype>{}</D:getcontenttype>",
            xml_escape(guess_mime(name))
        )
    };
    out.push_str(&format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop>\
         <D:displayname>{}</D:displayname>\
         <D:getlastmodified>{}</D:getlastmodified>\
         <D:resourcetype>{rt}</D:resourcetype>\
         {extra}\
         <D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock>\
         </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
        xml_escape(href),
        xml_escape(name),
        format_http_date(mtime),
    ));
}

async fn handle_proppatch(
    ctx: &ServerCtx,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    _user: &str,
) -> io::Result<bool> {
    let _ = drain_request_body(reader, req).await;
    if !ctx.cfg.enable_dav {
        send_error(writer, 405, "WebDAV is disabled", req).await?;
        return Ok(false);
    }
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">\
         <D:response><D:href>{}</D:href><D:propstat><D:prop/><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>",
        xml_escape(&req.path_raw)
    );
    write_response(writer, 207, "text/xml; charset=utf-8", &[], body.as_bytes(), false, true).await?;
    Ok(true)
}

async fn handle_mkcol(ctx: &ServerCtx, writer: &mut OwnedWriteHalf, req: &RequestHead, user: &str) -> io::Result<bool> {
    if !ctx.cfg.enable_dav {
        send_error(writer, 405, "WebDAV is disabled", req).await?;
        return Ok(false);
    }
    let m = match resolve_with_shares(ctx, req, user) {
        ResolvedTarget::Matched(m) => m,
        _ => {
            send_error(writer, 404, "not found", req).await?;
            return Ok(false);
        }
    };
    if !m.perms.write {
        send_error(writer, 401, "authenticate", req).await?;
        return Ok(false);
    }
    let dst = match resolve_safe_path(&m.volume.real_root, &m.rem) {
        Ok(p) => p,
        Err(e) => {
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    if dst.exists() {
        write_response(writer, 405, "text/plain", &[], b"already exists\n", false, req.keep_alive).await?;
        return Ok(true);
    }
    if let Some(parent) = dst.parent() {
        if !parent.is_dir() {
            write_response(writer, 409, "text/plain", &[], b"parent missing\n", false, req.keep_alive).await?;
            return Ok(true);
        }
    }
    match fs::create_dir(&dst) {
        Ok(()) => {
            write_response(writer, 201, "text/plain", &[], b"", false, req.keep_alive).await?;
            Ok(true)
        }
        Err(e) => {
            send_error(writer, 500, &e.to_string(), req).await?;
            Ok(false)
        }
    }
}

async fn handle_cpmv(ctx: &Arc<ServerCtx>, writer: &mut OwnedWriteHalf, req: &RequestHead, user: &str) -> io::Result<bool> {
    if !ctx.cfg.enable_dav {
        send_error(writer, 405, "WebDAV is disabled", req).await?;
        return Ok(false);
    }
    let Some(dst_hdr) = req.header("destination") else {
        send_error(writer, 400, "missing Destination header", req).await?;
        return Ok(false);
    };
    let dst_path = strip_url_origin(dst_hdr);
    let dst_decoded = percent_decode(dst_path);
    let overwrite = !req
        .header("overwrite")
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "f" | "false"));
    let is_copy = req.method == "COPY";
    handle_move_or_copy(ctx, writer, req, user, &dst_decoded, is_copy, overwrite).await
}

fn strip_url_origin(u: &str) -> &str {
    if let Some(pos) = u.find("://") {
        let rest = &u[pos + 3..];
        if let Some(slash) = rest.find('/') {
            return &rest[slash..];
        }
        return "/";
    }
    u
}

async fn handle_move_or_copy(
    ctx: &Arc<ServerCtx>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
    dst_raw: &str,
    is_copy: bool,
    overwrite: bool,
) -> io::Result<bool> {
    if is_copy && !ctx.cfg.enable_cp {
        send_error(writer, 403, "copy disabled", req).await?;
        return Ok(false);
    }
    if !is_copy && !ctx.cfg.enable_mv {
        send_error(writer, 403, "move disabled", req).await?;
        return Ok(false);
    }
    let dst_vp = match sanitize_request_vpath(dst_raw) {
        Ok(p) => p,
        Err(e) => {
            send_error(writer, 400, &e, req).await?;
            return Ok(false);
        }
    };
    let (Some(sm), Some(dm)) = (ctx.vfs.resolve(&req.vpath, user, &ctx.cfg), ctx.vfs.resolve(&dst_vp, user, &ctx.cfg)) else {
        send_error(writer, 404, "source or destination volume not found", req).await?;
        return Ok(false);
    };
    if is_copy {
        if !sm.perms.read || !dm.perms.write {
            send_error(writer, 401, "permission denied for copy", req).await?;
            return Ok(false);
        }
    } else if !sm.perms.move_ || !dm.perms.write {
        send_error(writer, 401, "permission denied for move", req).await?;
        return Ok(false);
    }
    let (Ok(src), Ok(dst)) = (resolve_safe_path(&sm.volume.real_root, &sm.rem), resolve_safe_path(&dm.volume.real_root, &dm.rem)) else {
        send_error(writer, 400, "invalid source or destination path", req).await?;
        return Ok(false);
    };
    if !src.exists() {
        send_error(writer, 404, "source not found", req).await?;
        return Ok(false);
    }
    if dst.exists() {
        if !overwrite {
            send_error(writer, 412, "destination exists", req).await?;
            return Ok(false);
        }
        if !dm.perms.delete {
            send_error(writer, 403, "delete permission required to overwrite", req).await?;
            return Ok(false);
        }
        if dst.is_dir() {
            let _ = fs::remove_dir_all(&dst);
        } else {
            let _ = fs::remove_file(&dst);
        }
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let res = if is_copy {
        copy_recursive(&src, &dst)
    } else {
        move_path(&src, &dst)
    };
    match res {
        Ok(()) => {
            if !is_copy {
                ctx.state.move_indexed_path(&sm.volume.vpath, &sm.rem, &dm.volume.vpath, &dm.rem);
            }
            write_response(writer, 201, "text/plain; charset=utf-8", &[], b"ok\n", false, true).await?;
            Ok(true)
        }
        Err(e) => {
            send_error(writer, 500, &e.to_string(), req).await?;
            Ok(false)
        }
    }
}

fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_file() {
        fs::copy(src, dst)?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn move_path(src: &Path, dst: &Path) -> io::Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursive(src, dst)?;
    if src.is_dir() {
        fs::remove_dir_all(src)
    } else {
        fs::remove_file(src)
    }
}

async fn handle_delete_method(ctx: &Arc<ServerCtx>, writer: &mut OwnedWriteHalf, req: &RequestHead, user: &str) -> io::Result<bool> {
    match delete_single_vpath(ctx, &req.vpath, user) {
        Ok(()) => {
            write_response(writer, 200, "text/plain; charset=utf-8", &[], b"deleted\n", false, true).await?;
            Ok(true)
        }
        Err((code, msg)) => {
            send_error(writer, code, &msg, req).await?;
            Ok(false)
        }
    }
}

async fn handle_delete_json(ctx: &Arc<ServerCtx>, writer: &mut OwnedWriteHalf, req: &RequestHead, user: &str, body: &Value) -> io::Result<bool> {
    let Some(arr) = body.as_array() else {
        send_error(writer, 400, "expected JSON array of paths to delete", req).await?;
        return Ok(false);
    };
    let mut ok_count = 0usize;
    let mut errs = Vec::new();
    for item in arr {
        if let Some(vp) = item.as_str() {
            let decoded = percent_decode(vp);
            match delete_single_vpath(ctx, &normalize_vpath(&decoded), user) {
                Ok(()) => ok_count += 1,
                Err((_, e)) => errs.push(format!("{vp}: {e}")),
            }
        }
    }
    let msg = if errs.is_empty() {
        format!("deleted {ok_count} item(s)\n")
    } else {
        format!("deleted {ok_count}, errors:\n{}\n", errs.join("\n"))
    };
    let status = if errs.is_empty() { 200 } else { 400 };
    write_response(writer, status, "text/plain; charset=utf-8", &[], msg.as_bytes(), false, true).await?;
    Ok(true)
}

fn delete_single_vpath(ctx: &ServerCtx, vpath: &str, user: &str) -> Result<(), (u16, String)> {
    if !ctx.cfg.enable_del {
        return Err((403, "delete is disabled in server config".into()));
    }
    let m = ctx.vfs.resolve(vpath, user, &ctx.cfg).ok_or((404, "not found".into()))?;
    if !m.perms.delete {
        return Err((if user == "*" { 401 } else { 403 }, "delete permission denied".into()));
    }
    if m.rem.is_empty() {
        return Err((403, "refusing to delete volume mount root".into()));
    }
    let abs = resolve_safe_path(&m.volume.real_root, &m.rem).map_err(|e| (400, e))?;
    let meta = fs::symlink_metadata(&abs).map_err(|_| (404, "not found".into()))?;
    let is_dir = meta.is_dir();
    if is_dir {
        fs::remove_dir_all(&abs).map_err(|e| (500, e.to_string()))?;
    } else {
        fs::remove_file(&abs).map_err(|e| (500, e.to_string()))?;
    }
    ctx.state.remove_indexed_path(&m.volume.vpath, &m.rem, is_dir);
    Ok(())
}

async fn handle_lock(
    ctx: &ServerCtx,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    req: &RequestHead,
    user: &str,
) -> io::Result<bool> {
    let _ = drain_request_body(reader, req).await;
    if !ctx.cfg.enable_dav {
        send_error(writer, 405, "WebDAV is disabled", req).await?;
        return Ok(false);
    }
    if !matches!(resolve_with_shares(ctx, req, user), ResolvedTarget::Matched(m) if m.perms.write) {
        send_error(writer, 401, "authenticate", req).await?;
        return Ok(false);
    }
    let token = format!("opaquelocktoken:{}", gen_nonce());
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:prop xmlns:D=\"DAV:\">\
         <D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype>\
         <D:lockscope><D:exclusive/></D:lockscope><D:depth>0</D:depth>\
         <D:timeout>Second-600</D:timeout><D:locktoken><D:href>{token}</D:href></D:locktoken>\
         </D:activelock></D:lockdiscovery></D:prop>"
    );
    write_response(writer, 200, "application/xml; charset=utf-8", &[("Lock-Token", format!("<{token}>"))], xml.as_bytes(), false, true).await?;
    Ok(true)
}

async fn handle_unlock(ctx: &ServerCtx, writer: &mut OwnedWriteHalf, req: &RequestHead, _user: &str) -> io::Result<bool> {
    if !ctx.cfg.enable_dav {
        write_response(writer, 405, "text/plain", &[], b"405 Method Not Allowed: WebDAV is disabled\n", false, false).await?;
        return Ok(false);
    }
    write_response(writer, 204, "text/plain", &[], b"", false, req.keep_alive).await?;
    Ok(true)
}

// Keep unused-import-free when MountedVolume is referenced in tests or helpers.
#[allow(dead_code)]
fn _keep_mounted_volume_type(_: &MountedVolume) {}

//! Built-in TCP/UDP socket (`net`) and HTTP/HTTPS (`http`) host primitives for `qjs`.
//!
//! - `net`: zero-dependency Rust `std::net::{TcpStream, UdpSocket, ToSocketAddrs}`
//! - `http`: dispatched to `net::windows` (`WinHTTP`) or `net::linux` (HTTP/1.1 + `rustls`).

use crate::qjs::{b64_decode, b64_encode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

pub(super) const MAX_NET_BYTES: usize = 16 * 1024 * 1024;

pub fn dns_resolve(host: &str) -> Result<Vec<String>, String> {
    let addrs = (host, 0u16)
        .to_socket_addrs()
        .map_err(|e| format!("dns resolve '{}' failed: {}", host, e))?;
    let mut out = Vec::new();
    for a in addrs {
        let ip = a.ip().to_string();
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    Ok(out)
}

pub(super) fn connect_tcp_with_timeout(host: &str, port: u16, timeout_ms: u64) -> Result<TcpStream, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve '{}:{}' failed: {}", host, port, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no addresses resolved for '{}:{}'", host, port));
    }
    let timeout = Duration::from_millis(timeout_ms.max(50));
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => return Ok(s),
            Err(e) => last_err = Some(e),
        }
    }
    Err(format!(
        "tcp connect '{}:{}' failed: {}",
        host,
        port,
        last_err.map(|e| e.to_string()).unwrap_or_else(|| "unknown error".to_string())
    ))
}

pub fn tcp_ping(host: &str, port: u16, timeout_ms: u64) -> bool {
    connect_tcp_with_timeout(host, port, timeout_ms).is_ok()
}

pub fn tcp_request(
    host: &str,
    port: u16,
    payload_b64: &str,
    timeout_ms: u64,
    max_bytes: usize,
    shutdown_write: bool,
) -> Result<String, String> {
    let payload = b64_decode(payload_b64)?;
    let mut stream = connect_tcp_with_timeout(host, port, timeout_ms)?;
    let timeout = Duration::from_millis(timeout_ms.max(50));
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    if !payload.is_empty() {
        stream
            .write_all(&payload)
            .map_err(|e| format!("tcp write failed: {}", e))?;
        let _ = stream.flush();
    }
    if shutdown_write {
        let _ = stream.shutdown(Shutdown::Write);
    }

    let limit = max_bytes.clamp(1, MAX_NET_BYTES);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while out.len() < limit {
        let to_read = (limit - out.len()).min(buf.len());
        match stream.read(&mut buf[..to_read]) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if !out.is_empty() || !shutdown_write {
                    break;
                }
                return Err(format!("tcp read timed out: {}", e));
            }
            Err(e) => return Err(format!("tcp read failed: {}", e)),
        }
    }
    Ok(b64_encode(&out))
}

pub fn udp_send(
    host: &str,
    port: u16,
    payload_b64: &str,
    timeout_ms: u64,
    wait_reply: bool,
) -> Result<String, String> {
    let payload = b64_decode(payload_b64)?;
    let target = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve '{}:{}' failed: {}", host, port, e))?
        .next()
        .ok_or_else(|| format!("no address for '{}:{}'", host, port))?;

    let bind_addr = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let sock = UdpSocket::bind(bind_addr).map_err(|e| format!("udp bind failed: {}", e))?;
    let timeout = Duration::from_millis(timeout_ms.max(50));
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));

    sock.send_to(&payload, target)
        .map_err(|e| format!("udp send failed: {}", e))?;

    if !wait_reply {
        return Ok(json!({ "sent": payload.len(), "b64": "", "from": "" }).to_string());
    }

    let mut buf = vec![0u8; 65535];
    let (n, from) = sock
        .recv_from(&mut buf)
        .map_err(|e| format!("udp recv failed: {}", e))?;
    buf.truncate(n);
    Ok(json!({
        "sent": payload.len(),
        "b64": b64_encode(&buf),
        "from": from.to_string(),
    })
    .to_string())
}

// ============================================================================
// HTTP / HTTPS Client
// ============================================================================

#[derive(Debug)]
pub(super) struct ParsedUrl {
    pub(super) scheme: String,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) path_and_query: String,
}

pub(super) fn parse_http_url(raw: &str) -> Result<ParsedUrl, String> {
    let s = raw.trim();
    let (scheme, rest) = if let Some(r) = s.strip_prefix("https://") {
        ("https".to_string(), r)
    } else if let Some(r) = s.strip_prefix("http://") {
        ("http".to_string(), r)
    } else if let Some(idx) = s.find("://") {
        return Err(format!("unsupported URL scheme '{}'", &s[..idx]));
    } else {
        return Err(format!("invalid URL (missing http:// or https://): '{}'", s));
    };

    let default_port = if scheme == "https" { 443 } else { 80 };
    let (authority, path_and_query) = match rest.find(|c| c == '/' || c == '?') {
        Some(idx) => {
            let tail = &rest[idx..];
            let pq = if tail.starts_with('?') {
                format!("/{}", tail)
            } else {
                tail.to_string()
            };
            (&rest[..idx], pq)
        }
        None => (rest, "/".to_string()),
    };

    if authority.is_empty() {
        return Err("URL missing host".to_string());
    }

    // Handle IPv6 literal [::1]:8080 or standard host:port
    let (host, port) = if authority.starts_with('[') {
        let close = authority
            .find(']')
            .ok_or_else(|| "invalid IPv6 host in URL".to_string())?;
        let h = authority[1..close].to_string();
        let after = &authority[close + 1..];
        let p = if let Some(p_str) = after.strip_prefix(':') {
            p_str
                .parse::<u16>()
                .map_err(|_| format!("invalid port '{}'", p_str))?
        } else {
            default_port
        };
        (h, p)
    } else if let Some(colon) = authority.rfind(':') {
        let h = authority[..colon].to_string();
        let p_str = &authority[colon + 1..];
        let p = p_str
            .parse::<u16>()
            .map_err(|_| format!("invalid port '{}'", p_str))?;
        (h, p)
    } else {
        (authority.to_string(), default_port)
    };

    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path_and_query,
    })
}

pub fn http_request_json(req_json: &str) -> Result<String, String> {
    let val: Value =
        serde_json::from_str(req_json).map_err(|e| format!("http invalid request json: {}", e))?;
    let url = val
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "http: missing url".to_string())?;
    let method = val
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let timeout_ms = val
        .get("timeoutMs")
        .and_then(|v| v.as_u64())
        .unwrap_or(15_000);
    let insecure = val
        .get("insecure")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let follow_redirects = val
        .get("followRedirects")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let max_bytes = val
        .get("maxBytes")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_NET_BYTES))
        .unwrap_or(MAX_NET_BYTES);

    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(obj) = val.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(vs) = v.as_str() {
                headers.push((k.clone(), vs.to_string()));
            } else {
                headers.push((k.clone(), v.to_string()));
            }
        }
    }

    let body: Vec<u8> = if let Some(b64) = val.get("bodyB64").and_then(|v| v.as_str()) {
        if b64.is_empty() {
            Vec::new()
        } else {
            b64_decode(b64)?
        }
    } else {
        Vec::new()
    };

    let resp = http_request_impl(
        url,
        &method,
        &headers,
        &body,
        timeout_ms,
        insecure,
        follow_redirects,
        max_bytes,
    )?;

    Ok(json!({
        "status": resp.status,
        "statusText": resp.status_text,
        "url": resp.url,
        "headerPairs": resp.header_pairs,
        "ok": (200..300).contains(&resp.status),
        "headers": resp.headers,
        "bodyB64": b64_encode(&resp.body),
    })
    .to_string())
}

pub(super) type ResponseHeaders = (u16, String, Vec<(String, String)>);

pub(super) fn parse_response_headers(raw: &str) -> Result<ResponseHeaders, String> {
    let mut lines = raw.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut fields = status_line.splitn(3, ' ');
    fields.next();
    let status = fields.next().and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("http: invalid status line '{status_line}'"))?;
    let status_text = fields.next().unwrap_or("").to_owned();
    let headers = lines.filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned())).collect();
    Ok((status, status_text, headers))
}

pub(super) struct HttpResp {
    pub(super) status: u16,
    pub(super) status_text: String,
    pub(super) url: String,
    pub(super) header_pairs: Vec<(String, String)>,
    pub(super) headers: HashMap<String, String>,
    pub(super) body: Vec<u8>,
}


#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
use linux::http_request_impl;
#[cfg(windows)]
use windows::http_request_impl;

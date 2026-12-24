//! Linux/Unix HTTP/HTTPS backend via HTTP/1.1 + pure-Rust `rustls` (TLS 1.2/1.3).

use super::{connect_tcp_with_timeout, parse_http_url, parse_response_headers, HttpResp};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

enum UnixHttpStream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for UnixHttpStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for UnixHttpStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

#[derive(Debug)]
struct InsecureServerCertVerifier;

impl rustls::client::danger::ServerCertVerifier for InsecureServerCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn build_rustls_config(insecure: bool) -> Result<std::sync::Arc<rustls::ClientConfig>, String> {
    use std::sync::Arc;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls protocol config failed: {e}"))?;
    let cfg = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(InsecureServerCertVerifier))
            .with_no_client_auth()
    } else {
        let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    Ok(Arc::new(cfg))
}

pub(super) fn http_request_impl(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: &[u8],
    timeout_ms: u64,
    insecure: bool,
    follow_redirects: bool,
    max_bytes: usize,
) -> Result<HttpResp, String> {
    let mut current_url = url.to_string();
    let mut current_method = method.to_string();
    let mut current_body = body.to_vec();

    for _hop in 0..8 {
        let parsed = parse_http_url(&current_url)?;
        let tcp = connect_tcp_with_timeout(&parsed.host, parsed.port, timeout_ms)?;
        let timeout = Duration::from_millis(timeout_ms.max(50));
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));

        let mut stream = if parsed.scheme == "https" {
            let tls_cfg = build_rustls_config(insecure)?;
            let server_name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
                .map_err(|e| format!("https invalid server name '{}': {e}", parsed.host))?;
            let conn = rustls::ClientConnection::new(tls_cfg, server_name)
                .map_err(|e| format!("https tls init failed: {e}"))?;
            UnixHttpStream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
        } else {
            UnixHttpStream::Plain(tcp)
        };

        let is_default_port =
            (parsed.scheme == "http" && parsed.port == 80) || (parsed.scheme == "https" && parsed.port == 443);
        let host_hdr = if is_default_port {
            parsed.host.clone()
        } else {
            format!("{}:{}", parsed.host, parsed.port)
        };
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            current_method, parsed.path_and_query, host_hdr
        );
        let mut has_ua = false;
        let mut has_cl = false;
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("user-agent") {
                has_ua = true;
            }
            if k.eq_ignore_ascii_case("content-length") {
                has_cl = true;
            }
            req.push_str(k);
            req.push_str(": ");
            req.push_str(v);
            req.push_str("\r\n");
        }
        if !has_ua {
            req.push_str(&format!(
                "User-Agent: DropbearPlus-qjs/{}\r\n",
                crate::agent::SERVER_VERSION
            ));
        }
        if !has_cl && !current_body.is_empty() {
            req.push_str(&format!("Content-Length: {}\r\n", current_body.len()));
        }
        req.push_str("\r\n");

        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("http write headers failed: {}", e))?;
        if !current_body.is_empty() {
            stream
                .write_all(&current_body)
                .map_err(|e| format!("http write body failed: {}", e))?;
        }
        let _ = stream.flush();

        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        while raw.len() < max_bytes + 65536 {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => {
                    // Some TLS servers close TCP without close_notify after sending full body.
                    break;
                }
                Err(e) => return Err(format!("http read failed: {}", e)),
            }
        }

        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "http: malformed response (no header separator)".to_string())?;
        let hdr_str = String::from_utf8_lossy(&raw[..sep]);
        let (status, status_text, header_pairs) = parse_response_headers(&hdr_str)?;
        let resp_headers: HashMap<_, _> = header_pairs.iter().cloned().collect();

        let mut resp_body = raw[sep + 4..].to_vec();
        if resp_headers
            .get("transfer-encoding")
            .map(|v| v.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false)
        {
            resp_body = decode_chunked(&resp_body);
        }
        if resp_body.len() > max_bytes {
            resp_body.truncate(max_bytes);
        }

        if follow_redirects && matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp_headers.get("location") {
                current_url = if loc.starts_with("http://") || loc.starts_with("https://") {
                    loc.clone()
                } else if loc.starts_with('/') {
                    format!("{}://{}{}", parsed.scheme, host_hdr, loc)
                } else {
                    format!("{}://{}/{}", parsed.scheme, host_hdr, loc)
                };
                if status == 303 {
                    current_method = "GET".to_string();
                    current_body.clear();
                }
                continue;
            }
        }

        return Ok(HttpResp {
            status,
            status_text,
            url: current_url,
            header_pairs,
            headers: resp_headers,
            body: resp_body,
        });
    }
    Err("http: too many redirects".to_string())
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let Some(rel) = data[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let sz_str = String::from_utf8_lossy(&data[i..i + rel]);
        let sz_hex = sz_str.split(';').next().unwrap_or("").trim();
        let Ok(sz) = usize::from_str_radix(sz_hex, 16) else {
            break;
        };
        i += rel + 2;
        if sz == 0 || i + sz > data.len() {
            break;
        }
        out.extend_from_slice(&data[i..i + sz]);
        i += sz;
        if i + 2 <= data.len() && &data[i..i + 2] == b"\r\n" {
            i += 2;
        }
    }
    out
}

#[cfg(test)]
mod unix_tls_tests {
    use super::*;

    #[test]
    fn test_rustls_configs_build_cleanly() {
        assert!(build_rustls_config(false).is_ok());
        assert!(build_rustls_config(true).is_ok());
    }
}

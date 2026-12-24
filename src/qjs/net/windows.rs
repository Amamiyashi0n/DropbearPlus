//! Windows HTTP/HTTPS backend via native WinHTTP (TLS 1.2/1.3 & system proxy).

use super::{parse_http_url, parse_response_headers, HttpResp};
use std::collections::HashMap;

fn to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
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
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpQueryOption, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
        SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_OPTION_URL, WINHTTP_QUERY_RAW_HEADERS_CRLF,
    };

    let parsed = parse_http_url(url)?;
    let is_https = parsed.scheme == "https";
    let ua_w = to_wide(&format!("DropbearPlus-qjs/{}", crate::agent::SERVER_VERSION));

    unsafe {
        let mut h_session = WinHttpOpen(
            ua_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if h_session.is_null() {
            h_session = WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
        }
        if h_session.is_null() {
            return Err(format!(
                "WinHttpOpen failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        let t_ms = timeout_ms.min(i32::MAX as u64) as i32;
        let _ = WinHttpSetTimeouts(h_session, t_ms, t_ms, t_ms, t_ms);

        let host_w = to_wide(&parsed.host);
        let h_connect = WinHttpConnect(h_session, host_w.as_ptr(), parsed.port, 0);
        if h_connect.is_null() {
            let err = std::io::Error::last_os_error();
            WinHttpCloseHandle(h_session);
            return Err(format!("WinHttpConnect failed: {}", err));
        }

        let verb_w = to_wide(method);
        let path_w = to_wide(&parsed.path_and_query);
        let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
        let h_request = WinHttpOpenRequest(
            h_connect,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if h_request.is_null() {
            let err = std::io::Error::last_os_error();
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err(format!("WinHttpOpenRequest failed: {}", err));
        }

        let result = (|| -> Result<HttpResp, String> {
            if !follow_redirects {
                let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
                let _ = WinHttpSetOption(
                    h_request,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    &policy as *const u32 as *const core::ffi::c_void,
                    std::mem::size_of::<u32>() as u32,
                );
            }

            if is_https && insecure {
                let sec_flags: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                    | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE
                    | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID;
                let _ = WinHttpSetOption(
                    h_request,
                    WINHTTP_OPTION_SECURITY_FLAGS,
                    &sec_flags as *const u32 as *const core::ffi::c_void,
                    std::mem::size_of::<u32>() as u32,
                );
            }

            if !headers.is_empty() {
                let mut hdr_text = String::new();
                for (k, v) in headers {
                    hdr_text.push_str(k);
                    hdr_text.push_str(": ");
                    hdr_text.push_str(v);
                    hdr_text.push_str("\r\n");
                }
                let hdr_w = to_wide(&hdr_text);
                let _ = WinHttpAddRequestHeaders(
                    h_request,
                    hdr_w.as_ptr(),
                    u32::MAX,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }

            let (opt_ptr, opt_len) = if body.is_empty() {
                (std::ptr::null(), 0u32)
            } else {
                (body.as_ptr() as *const core::ffi::c_void, body.len() as u32)
            };

            if WinHttpSendRequest(
                h_request,
                std::ptr::null(),
                0,
                opt_ptr,
                opt_len,
                opt_len,
                0,
            ) == 0
            {
                return Err(format!(
                    "WinHttpSendRequest failed: {}",
                    std::io::Error::last_os_error()
                ));
            }

            if WinHttpReceiveResponse(h_request, std::ptr::null_mut()) == 0 {
                return Err(format!(
                    "WinHttpReceiveResponse failed: {}",
                    std::io::Error::last_os_error()
                ));
            }

            // WinHTTP first reports the required UTF-16 buffer sizes.
            let mut raw_len = 0;
            WinHttpQueryHeaders(h_request, WINHTTP_QUERY_RAW_HEADERS_CRLF, std::ptr::null(),
                std::ptr::null_mut(), &mut raw_len, std::ptr::null_mut());
            let mut wbuf = vec![0u16; (raw_len as usize).div_ceil(2)];
            if WinHttpQueryHeaders(h_request, WINHTTP_QUERY_RAW_HEADERS_CRLF, std::ptr::null(),
                wbuf.as_mut_ptr().cast(), &mut raw_len, std::ptr::null_mut()) == 0
            {
                return Err(format!("WinHttpQueryHeaders: {}", std::io::Error::last_os_error()));
            }
            let raw = String::from_utf16_lossy(&wbuf);
            let (status, status_text, header_pairs) = parse_response_headers(raw.trim_end_matches('\0'))?;
            let resp_headers = header_pairs.iter().cloned().collect();

            let mut url_len = 0;
            WinHttpQueryOption(h_request, WINHTTP_OPTION_URL, std::ptr::null_mut(), &mut url_len);
            let mut address = vec![0u16; (url_len as usize).div_ceil(2)];
            if WinHttpQueryOption(h_request, WINHTTP_OPTION_URL, address.as_mut_ptr().cast(), &mut url_len) == 0 {
                return Err(format!("WinHttpQueryOption(URL): {}", std::io::Error::last_os_error()));
            }
            let final_url = String::from_utf16_lossy(&address).trim_end_matches('\0').to_owned();

            // Read response body
            let mut resp_body = Vec::new();
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_request, &mut avail) == 0 {
                    return Err(format!(
                        "WinHttpQueryDataAvailable failed: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                if avail == 0 {
                    break;
                }
                if resp_body.len() >= max_bytes {
                    break;
                }
                let to_read = (avail as usize).min(max_bytes - resp_body.len()).min(65536);
                let mut chunk = vec![0u8; to_read];
                let mut read_n: u32 = 0;
                if WinHttpReadData(
                    h_request,
                    chunk.as_mut_ptr() as *mut core::ffi::c_void,
                    to_read as u32,
                    &mut read_n,
                ) == 0
                {
                    return Err(format!(
                        "WinHttpReadData failed: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                if read_n == 0 {
                    break;
                }
                resp_body.extend_from_slice(&chunk[..read_n as usize]);
            }

            Ok(HttpResp {
                status,
                status_text,
                url: final_url,
                header_pairs,
                headers: resp_headers,
                body: resp_body,
            })
        })();

        WinHttpCloseHandle(h_request);
        WinHttpCloseHandle(h_connect);
        WinHttpCloseHandle(h_session);
        result
    }
}


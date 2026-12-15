//! Các hàm hỗ trợ HTTP an toàn dùng chung cho cả :3355 và :3344:
//! - CORS `same-origin` mặc định + cho phép `X-Admin-Token`
//! - Chống CSRF cho các request đổi trạng thái (`Sec-Fetch-Site: cross-site` / `Origin` ngoài danh sách)
//! - Header bảo mật (X-Frame-Options, nosniff, Referrer-Policy, COOP, CSP)
//! - Phục vụ file tĩnh an toàn (chặn Path Traversal, null-byte và Symlink trỏ ra ngoài thư mục gốc)

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode},
};
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Chuẩn hóa giá trị `Host` (bỏ cổng, IPv6 bracket, dấu chấm cuối).
fn normalize_host_header(raw: &str) -> String {
    let raw = raw.trim().to_ascii_lowercase();
    let host = if let Some(rest) = raw.strip_prefix('[') {
        match rest.split_once(']') {
            Some((inside, _)) => inside.to_string(),
            None => raw.clone(),
        }
    } else if let Some((name, port)) = raw.rsplit_once(':') {
        if !name.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            name.to_string()
        } else {
            raw.clone()
        }
    } else {
        raw.clone()
    };
    host.trim_end_matches('.').to_string()
}

fn host_matches_configured_origin(host: &str, configured: &str) -> bool {
    if configured == "same-origin" || configured == "*" {
        return false;
    }
    configured.split(',').any(|entry| {
        url::Url::parse(entry.trim())
            .ok()
            .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case(host)))
            .unwrap_or(false)
    })
}

/// Danh sách Host được chấp nhận cho request đổi trạng thái.
/// - IP literal: an toàn với DNS rebinding (trình duyệt không thể tự đặt Origin của IP khác).
/// - `localhost`, loopback, các tên nội bộ đang dùng (`khono.local`, `duyetno.local`).
/// - Bổ sung tên miền triển khai khác qua biến môi trường `ALLOWED_HOSTS` (phân tách bằng dấu phẩy).
/// - Host rỗng (client không phải trình duyệt) được giữ tương thích: không chặn.
fn is_host_allowed(host: &str, configured_cors_origin: &str) -> bool {
    let host = normalize_host_header(host);
    if host.is_empty() {
        return true;
    }
    if host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "khono.local"
        || host == "duyetno.local"
    {
        return true;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    if host_matches_configured_origin(&host, configured_cors_origin) {
        return true;
    }
    std::env::var("ALLOWED_HOSTS")
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
                .any(|h| !h.is_empty() && h == host)
        })
        .unwrap_or(false)
}

pub fn is_origin_allowed(headers: &HeaderMap, cors_origin: &str) -> bool {
    let configured = cors_origin.trim();
    let configured = if configured.is_empty() {
        "same-origin"
    } else {
        configured
    };
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        if !is_host_allowed(host, configured) {
            return false;
        }
    }
    if configured == "*" {
        return true;
    }
    let Some(req_origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let req_host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    if configured == "same-origin" {
        if let Ok(u) = url::Url::parse(req_origin) {
            if let Some(host_str) = u.host_str() {
                let origin_host_port = match u.port() {
                    Some(p) => format!("{}:{}", host_str.to_lowercase(), p),
                    None => host_str.to_lowercase(),
                };
                if !req_host.is_empty() && origin_host_port == req_host {
                    return true;
                }
            }
        }
        return false;
    }

    configured
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .any(|allowed| allowed == req_origin)
}

pub fn is_cross_site_mutation_blocked(
    method: &Method,
    headers: &HeaderMap,
    cors_origin: &str,
) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let configured = cors_origin.trim();
    let configured = if configured.is_empty() {
        "same-origin"
    } else {
        configured
    };
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        if !is_host_allowed(host, configured) {
            return true;
        }
    }
    if configured == "*" {
        return false;
    }
    let sec_fetch = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if sec_fetch == "cross-site" {
        return true;
    }
    if headers.contains_key("origin") && !is_origin_allowed(headers, configured) {
        return true;
    }
    false
}

pub fn apply_security_headers(out: &mut HeaderMap, is_html: bool) {
    out.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    out.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    out.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    out.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    let csp = if is_html {
        "default-src 'self'; script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com https://cdnjs.cloudflare.com; font-src 'self' https://fonts.gstatic.com https://cdnjs.cloudflare.com data:; img-src 'self' data:; connect-src 'self' http://127.0.0.1:* http://localhost:* http://*.local:* http://*.local http://10.*:* http://192.168.*:*; frame-ancestors 'none'; base-uri 'self'; form-action 'self'"
    } else {
        "default-src 'none'; frame-ancestors 'none'"
    };
    if let Ok(v) = HeaderValue::from_str(csp) {
        out.insert(HeaderName::from_static("content-security-policy"), v);
    }
}

pub fn apply_cors_headers(req_headers: &HeaderMap, out: &mut HeaderMap, cors_origin: &str) {
    let configured = cors_origin.trim();
    let configured = if configured.is_empty() {
        "same-origin"
    } else {
        configured
    };
    out.insert(
        HeaderName::from_static("access-control-allow-methods"),
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    out.insert(
        HeaderName::from_static("access-control-allow-headers"),
        HeaderValue::from_static("Content-Type, Authorization, X-Requested-With, X-Admin-Token"),
    );
    out.insert(
        HeaderName::from_static("access-control-max-age"),
        HeaderValue::from_static("86400"),
    );

    if configured == "*" {
        out.insert(
            HeaderName::from_static("access-control-allow-origin"),
            HeaderValue::from_static("*"),
        );
        return;
    }

    out.insert(
        HeaderName::from_static("vary"),
        HeaderValue::from_static("Origin"),
    );
    if let Some(req_origin) = req_headers.get("origin").and_then(|v| v.to_str().ok()) {
        if is_origin_allowed(req_headers, configured) {
            if let Ok(v) = HeaderValue::from_str(req_origin) {
                out.insert(HeaderName::from_static("access-control-allow-origin"), v);
            }
        }
    }
}

pub fn json_response(
    status: StatusCode,
    req_headers: &HeaderMap,
    cors_origin: &str,
    data: &serde_json::Value,
) -> Response<Body> {
    let body = serde_json::to_string(data).unwrap_or_else(|_| "{}".into());
    let mut res = Response::builder()
        .status(status)
        .body(Body::from(body))
        .unwrap();
    let h = res.headers_mut();
    h.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-store"),
    );
    apply_security_headers(h, false);
    apply_cors_headers(req_headers, h, cors_origin);
    res
}

pub fn preflight_response(req_headers: &HeaderMap, cors_origin: &str) -> Response<Body> {
    let mut res = Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .unwrap();
    let h = res.headers_mut();
    apply_security_headers(h, false);
    apply_cors_headers(req_headers, h, cors_origin);
    res
}

/// Giải quyết đường dẫn file tĩnh an toàn bên trong `static_dir`, chặn Path Traversal & Symlink escape.
pub fn resolve_safe_static_path(static_dir: &Path, req_pathname: &str) -> Option<PathBuf> {
    if req_pathname.contains('\0') || req_pathname.contains('\\') {
        return None;
    }
    let decoded = url::form_urlencoded::parse(format!("p={}", req_pathname).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| req_pathname.to_string());
    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }

    let rel = decoded.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };

    let mut clean_rel = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(c) => clean_rel.push(c),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    let canonical_root = std::fs::canonicalize(static_dir).ok()?;
    let candidate = canonical_root.join(clean_rel);
    let canonical_target = std::fs::canonicalize(&candidate).ok()?;
    if !canonical_target.starts_with(&canonical_root) {
        return None;
    }
    if canonical_target.is_dir() {
        let idx = canonical_target.join("index.html");
        let canonical_idx = std::fs::canonicalize(&idx).ok()?;
        if canonical_idx.starts_with(&canonical_root) && canonical_idx.is_file() {
            return Some(canonical_idx);
        }
        return None;
    }
    if canonical_target.is_file() {
        Some(canonical_target)
    } else {
        None
    }
}

pub fn serve_static_asset(static_dir: &Path, req_pathname: &str) -> Option<Response<Body>> {
    let target = resolve_safe_static_path(static_dir, req_pathname)?;
    let bytes = std::fs::read(&target).ok()?;
    let mime = mime_guess::from_path(&target)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let is_html = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("html"))
        .unwrap_or(false);
    let content_type = if mime.starts_with("text/") || mime == "application/javascript" {
        format!("{}; charset=utf-8", mime)
    } else {
        mime
    };
    let mut res = Response::builder()
        .status(StatusCode::OK)
        .body(Body::from(bytes))
        .unwrap();
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        h.insert(HeaderName::from_static("content-type"), v);
    }
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-cache"),
    );
    apply_security_headers(h, is_html);
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csrf_blocks_cross_site_and_unknown_origin() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("khono.local"));
        h.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert!(is_cross_site_mutation_blocked(&Method::POST, &h, "same-origin"));
        assert!(!is_cross_site_mutation_blocked(&Method::GET, &h, "same-origin"));

        let mut h_ok = HeaderMap::new();
        h_ok.insert("host", HeaderValue::from_static("khono.local"));
        h_ok.insert("origin", HeaderValue::from_static("http://khono.local"));
        assert!(!is_cross_site_mutation_blocked(&Method::POST, &h_ok, "same-origin"));

        let mut h_sec = HeaderMap::new();
        h_sec.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(is_cross_site_mutation_blocked(&Method::POST, &h_sec, "same-origin"));
    }

    #[test]
    fn cors_includes_x_admin_token() {
        let req_h = HeaderMap::new();
        let mut out = HeaderMap::new();
        apply_cors_headers(&req_h, &mut out, "same-origin");
        let allow = out
            .get("access-control-allow-headers")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(allow.contains("X-Admin-Token"));
    }

    #[test]
    fn host_allowlist_blocks_dns_rebinding_origin() {
        assert!(is_host_allowed("khono.local", "same-origin"));
        assert!(is_host_allowed("khono.local:3355", "same-origin"));
        assert!(is_host_allowed("10.47.17.61:3355", "same-origin"));
        assert!(is_host_allowed("[::1]:3355", "same-origin"));
        assert!(is_host_allowed("", "same-origin"));
        assert!(!is_host_allowed("evil.example", "same-origin"));
        assert!(!is_host_allowed("evil.example:3355", "same-origin"));

        // DNS rebinding: Origin và Host cùng là domain của kẻ tấn công.
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("evil.example:3355"));
        h.insert("origin", HeaderValue::from_static("http://evil.example:3355"));
        assert!(is_cross_site_mutation_blocked(&Method::POST, &h, "same-origin"));
        assert!(!is_origin_allowed(&h, "same-origin"));

        // Host nội bộ hợp lệ vẫn được phép.
        let mut ok = HeaderMap::new();
        ok.insert("host", HeaderValue::from_static("khono.local:3355"));
        ok.insert("origin", HeaderValue::from_static("http://khono.local:3355"));
        assert!(!is_cross_site_mutation_blocked(&Method::POST, &ok, "same-origin"));
    }
}

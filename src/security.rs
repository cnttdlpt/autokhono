//! Module bảo mật dùng chung cho cả :3355 (khono-dashboard) và :3344 (khono-approve).
//! - Mã hóa mật khẩu AES-256-GCM (khóa SHA-256 từ biến môi trường `KHONO_SECRET_KEY`, tiền tố `enc:v1:`)
//! - Xác thực quản trị `X-Admin-Token` (so sánh hằng thời gian `subtle::ConstantTimeEq`, tương thích ngược khi chưa đặt)
//! - Giới hạn tốc độ đăng nhập (5 lần sai / 5 phút -> khóa 15 phút, giới hạn tối đa 1.000 IP trong RAM)
//! - Lấy IP khách hàng thật qua Reverse Proxy loopback (phần tử phải cùng của `X-Forwarded-For`, chống giả mạo)

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use http::HeaderMap;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const ENC_PREFIX: &str = "enc:v1:";

fn get_secret_key_from(raw: Option<&str>) -> Option<[u8; 32]> {
    let val = match raw {
        Some(s) => s.to_string(),
        None => std::env::var("KHONO_SECRET_KEY").unwrap_or_default(),
    };
    if val.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(val.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    Some(key)
}

pub fn is_secret_key_configured() -> bool {
    !std::env::var("KHONO_SECRET_KEY")
        .unwrap_or_default()
        .is_empty()
}

/// Mã hóa chuỗi nhạy cảm bằng AES-256-GCM (`enc:v1:<base64(iv[12] | tag[16] | ciphertext)>`).
/// Tương thích 100% định dạng với `security.mjs` (Node.js):
/// lưu ý Node `aes-256-gcm` ghép `iv(12) + tag(16) + ciphertext`, còn `aes-gcm` crate trả `ciphertext + tag(16)`.
pub fn encrypt_secret_with_key(plaintext: &str, secret_key: Option<&str>) -> String {
    if plaintext.is_empty() {
        return String::new();
    }
    let Some(key_bytes) = get_secret_key_from(secret_key) else {
        return plaintext.to_string();
    };
    let cipher = Aes256Gcm::new_from_slice(&key_bytes).expect("32-byte key");
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let nonce = Nonce::from_slice(&iv);
    let ct_with_tag = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .expect("AES-256-GCM encryption failed");
    // Tách ciphertext và tag(16) cuối cùng để ghép theo thứ tự Node.js: iv | tag | ciphertext
    let tag_start = ct_with_tag.len().saturating_sub(16);
    let (ct, tag) = ct_with_tag.split_at(tag_start);
    let mut payload = Vec::with_capacity(12 + 16 + ct.len());
    payload.extend_from_slice(&iv);
    payload.extend_from_slice(tag);
    payload.extend_from_slice(ct);
    format!("{}{}", ENC_PREFIX, B64.encode(payload))
}

pub fn encrypt_secret(plaintext: &str) -> String {
    encrypt_secret_with_key(plaintext, None)
}

/// Giải mã chuỗi đã mã hóa (`enc:v1:...`).
/// - Chuỗi không có tiền tố `enc:v1:` -> plaintext cũ, trả về `Some(raw)`.
/// - Chuỗi `enc:v1:` nhưng chưa có khóa -> trả về `Some("")`.
/// - Khóa sai hoặc dữ liệu hỏng -> trả về `None`.
pub fn decrypt_secret_with_key(payload: &str, secret_key: Option<&str>) -> Option<String> {
    if payload.is_empty() {
        return Some(String::new());
    }
    let Some(b64_part) = payload.strip_prefix(ENC_PREFIX) else {
        return Some(payload.to_string());
    };
    let Some(key_bytes) = get_secret_key_from(secret_key) else {
        return Some(String::new());
    };
    let buf = B64.decode(b64_part).ok()?;
    if buf.len() < 28 {
        return None;
    }
    let iv = &buf[0..12];
    let tag = &buf[12..28];
    let ct = &buf[28..];
    // `aes-gcm` crate yêu cầu `ciphertext || tag`
    let mut ct_with_tag = Vec::with_capacity(ct.len() + 16);
    ct_with_tag.extend_from_slice(ct);
    ct_with_tag.extend_from_slice(tag);
    let cipher = Aes256Gcm::new_from_slice(&key_bytes).ok()?;
    let plain = cipher.decrypt(Nonce::from_slice(iv), ct_with_tag.as_ref()).ok()?;
    String::from_utf8(plain).ok()
}

pub fn decrypt_secret(payload: &str) -> Option<String> {
    decrypt_secret_with_key(payload, None)
}

pub fn get_admin_token() -> String {
    std::env::var("ADMIN_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Kiểm tra header `X-Admin-Token` hoặc `Authorization: Bearer <token>` bằng so sánh hằng thời gian.
pub fn is_authorized_admin(headers: &HeaderMap, override_token: Option<&str>) -> bool {
    let token = match override_token {
        Some(t) => t.trim().to_string(),
        None => get_admin_token(),
    };
    if token.is_empty() {
        return true;
    }
    let raw = headers
        .get("x-admin-token")
        .or_else(|| headers.get("authorization"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();

    let bearer = if raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("bearer ") {
        raw[7..].trim()
    } else {
        raw
    };

    let a = bearer.as_bytes();
    let b = token.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

#[derive(Debug, Clone)]
struct AttemptRecord {
    count: u32,
    first_at_ms: i64,
    blocked_until_ms: i64,
    seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitStatus {
    pub allowed: bool,
    pub retry_after_ms: i64,
    pub blocked: bool,
}

pub struct LoginRateLimiter {
    max_attempts: u32,
    window_ms: i64,
    block_ms: i64,
    max_tracked_ips: usize,
    state: Mutex<(u64, HashMap<String, AttemptRecord>)>,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new(5, 5 * 60 * 1000, 15 * 60 * 1000, 1000)
    }
}

impl LoginRateLimiter {
    pub fn new(max_attempts: u32, window_ms: i64, block_ms: i64, max_tracked_ips: usize) -> Self {
        Self {
            max_attempts,
            window_ms,
            block_ms,
            max_tracked_ips: max_tracked_ips.max(1),
            state: Mutex::new((0, HashMap::new())),
        }
    }

    pub fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    pub fn check(&self, ip: &str) -> RateLimitStatus {
        self.check_at(ip, Self::now_ms())
    }

    pub fn check_at(&self, ip: &str, now: i64) -> RateLimitStatus {
        let mut guard = self.state.lock().unwrap();
        let map = &mut guard.1;
        let Some(rec) = map.get_mut(ip) else {
            return RateLimitStatus {
                allowed: true,
                retry_after_ms: 0,
                blocked: false,
            };
        };
        if rec.blocked_until_ms > 0 && now < rec.blocked_until_ms {
            return RateLimitStatus {
                allowed: false,
                retry_after_ms: rec.blocked_until_ms - now,
                blocked: true,
            };
        }
        if now - rec.first_at_ms > self.window_ms {
            map.remove(ip);
            return RateLimitStatus {
                allowed: true,
                retry_after_ms: 0,
                blocked: false,
            };
        }
        if rec.count >= self.max_attempts {
            rec.blocked_until_ms = now + self.block_ms;
            return RateLimitStatus {
                allowed: false,
                retry_after_ms: self.block_ms,
                blocked: true,
            };
        }
        RateLimitStatus {
            allowed: true,
            retry_after_ms: 0,
            blocked: false,
        }
    }

    pub fn record_failure(&self, ip: &str) {
        self.record_failure_at(ip, Self::now_ms());
    }

    pub fn record_failure_at(&self, ip: &str, now: i64) {
        let mut guard = self.state.lock().unwrap();
        let (seq, map) = &mut *guard;
        let needs_reset = match map.get(ip) {
            None => true,
            Some(rec) => now - rec.first_at_ms > self.window_ms,
        };
        if needs_reset {
            if !map.contains_key(ip) && map.len() >= self.max_tracked_ips {
                let win = self.window_ms;
                map.retain(|_, r| {
                    let expired_block = r.blocked_until_ms == 0 || now >= r.blocked_until_ms;
                    !(expired_block && now - r.first_at_ms > win)
                });
                while map.len() >= self.max_tracked_ips {
                    if let Some(oldest_key) = map
                        .iter()
                        .min_by_key(|(_, r)| r.seq)
                        .map(|(k, _)| k.clone())
                    {
                        map.remove(&oldest_key);
                    } else {
                        break;
                    }
                }
            }
            *seq += 1;
            map.insert(
                ip.to_string(),
                AttemptRecord {
                    count: 1,
                    first_at_ms: now,
                    blocked_until_ms: 0,
                    seq: *seq,
                },
            );
        } else if let Some(rec) = map.get_mut(ip) {
            rec.count += 1;
        }
    }

    pub fn record_success(&self, ip: &str) {
        let mut guard = self.state.lock().unwrap();
        guard.1.remove(ip);
    }
}

pub fn is_loopback_str(addr: &str) -> bool {
    matches!(addr, "127.0.0.1" | "::1" | "::ffff:127.0.0.1")
}

/// Lấy IP khách hàng thật; chỉ tin `X-Forwarded-For` (phần tử phải cùng do Reverse Proxy tin cậy gắn thêm)
/// khi kết nối TCP đến từ loopback (`127.0.0.1` / `::1`).
pub fn get_client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    let remote = peer
        .map(|s| s.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    get_client_ip_from_remote(headers, &remote)
}

pub fn get_client_ip_from_remote(headers: &HeaderMap, remote: &str) -> String {
    let remote_trimmed = remote.trim();
    if is_loopback_str(remote_trimmed) {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(last) = xff
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .next_back()
            {
                return last.to_string();
            }
        }
    }
    remote_trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn aes_gcm_roundtrip_and_node_interop() {
        let enc = encrypt_secret_with_key("P@ssw0rd-AD-123", Some("my-very-strong-key"));
        assert!(enc.starts_with("enc:v1:"));
        assert!(!enc.contains("P@ssw0rd"));
        assert_eq!(
            decrypt_secret_with_key(&enc, Some("my-very-strong-key")).as_deref(),
            Some("P@ssw0rd-AD-123")
        );
        // Wrong key returns None
        assert_eq!(decrypt_secret_with_key(&enc, Some("wrong-key")), None);
        // Legacy plaintext passes through
        assert_eq!(
            decrypt_secret_with_key("legacy-plain", Some("my-very-strong-key")).as_deref(),
            Some("legacy-plain")
        );
        // No key returns plaintext on encrypt
        assert_eq!(encrypt_secret_with_key("abc", Some("")), "abc");
    }

    #[test]
    fn admin_token_constant_time_and_bearer() {
        let mut h = HeaderMap::new();
        assert!(is_authorized_admin(&h, Some("")));
        assert!(!is_authorized_admin(&h, Some("secret")));
        h.insert("x-admin-token", HeaderValue::from_static("wrong"));
        assert!(!is_authorized_admin(&h, Some("secret")));
        h.insert("x-admin-token", HeaderValue::from_static("secret"));
        assert!(is_authorized_admin(&h, Some("secret")));

        let mut h2 = HeaderMap::new();
        h2.insert("authorization", HeaderValue::from_static("Bearer secret"));
        assert!(is_authorized_admin(&h2, Some("secret")));
    }

    #[test]
    fn rate_limiter_blocks_and_resets() {
        let lim = LoginRateLimiter::new(3, 300_000, 600_000, 100);
        assert!(lim.check_at("ip1", 0).allowed);
        lim.record_failure_at("ip1", 10);
        lim.record_failure_at("ip1", 20);
        assert!(lim.check_at("ip1", 30).allowed);
        lim.record_failure_at("ip1", 40);
        let st = lim.check_at("ip1", 50);
        assert!(!st.allowed);
        assert!(st.blocked);
        assert!(lim.check_at("ip2", 50).allowed);
        lim.record_success("ip1");
        assert!(lim.check_at("ip1", 60).allowed);
    }

    #[test]
    fn client_ip_respects_loopback_proxy_only() {
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 10.47.17.55"),
        );
        assert_eq!(get_client_ip_from_remote(&h, "127.0.0.1"), "10.47.17.55");
        assert_eq!(get_client_ip_from_remote(&h, "10.47.17.99"), "10.47.17.99");
    }
}

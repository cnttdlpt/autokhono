//! Bộ bảo vệ phiên Kho Nợ & chống chặn Barracuda WAF (`khono-guard.mjs` port sang Rust).
//! - Giải mã `exp` từ JWT `id_token` không tốn request mạng
//! - Hợp nhất `Set-Cookie` an toàn (lọc bỏ CR/LF chống header injection)
//! - Phân biệt phản hồi hết phiên (`401`, `500` bọc `401 Unauthorized`) với trang chặn HTML `403` của WAF / `429` / `502..504`
//! - Single-flight login coalescing + `auth_revision` + `login_cooldown_ms`
//! - Adaptive concurrency (`12 -> 8 -> 4 -> 2 -> 1`) + cooldown (`30s -> 180s`)

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const CONCURRENCY_LADDER: &[usize] = &[1, 2, 4, 8, 12];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Giải mã claim `exp` (ms) từ JWT `id_token`.
pub fn parse_jwt_expiry_ms(token: &str) -> Option<i64> {
    let trimmed = token.trim();
    let raw = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
        trimmed[7..].trim()
    } else {
        trimmed
    };
    let mut parts = raw.split('.');
    let _hdr = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }
    let clean_b64 = payload_b64.trim_end_matches('=');
    let bytes = URL_SAFE_NO_PAD.decode(clean_b64).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let exp = val.get("exp")?.as_f64()?;
    if exp.is_finite() {
        Some((exp * 1000.0) as i64)
    } else {
        None
    }
}

pub fn is_jwt_expiring_soon(token: &str, buffer_ms: i64, current_ms: i64) -> bool {
    match parse_jwt_expiry_ms(token) {
        Some(exp_ms) => exp_ms - current_ms <= buffer_ms,
        None => false,
    }
}

/// Hợp nhất cookie hiện tại với danh sách `Set-Cookie` mới; bỏ qua cookie chứa `\r` hoặc `\n`.
pub fn merge_set_cookies(existing_cookie_header: &str, set_cookies: &[String]) -> String {
    let mut jar: BTreeMap<String, String> = BTreeMap::new();
    for part in existing_cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let name = k.trim();
            let val = v.trim();
            if !name.is_empty()
                && !name.contains('\r')
                && !name.contains('\n')
                && !val.contains('\r')
                && !val.contains('\n')
            {
                jar.insert(name.to_string(), val.to_string());
            }
        }
    }

    for entry in set_cookies {
        let pair = entry.split(';').next().unwrap_or("").trim();
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let name = k.trim();
        let val = v.trim();
        if name.contains('\r') || name.contains('\n') || val.contains('\r') || val.contains('\n') {
            continue;
        }
        let lower_entry = entry.to_lowercase();
        let is_expired = val.is_empty()
            && (lower_entry.contains("max-age=0") || lower_entry.contains("1970"));
        if is_expired {
            jar.remove(name);
        } else if !name.is_empty() {
            jar.insert(name.to_string(), val.to_string());
        }
    }

    jar.into_iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseKind {
    Ok,
    AuthExpired,
    WafBlock { retry_after_ms: Option<i64>, reason: String },
    TransientServerError { reason: String },
    OtherError,
}

#[derive(Debug, Clone)]
pub struct KhonoRawResponse {
    pub status: u16,
    pub content_type: String,
    pub retry_after: Option<String>,
    pub set_cookies: Vec<String>,
    pub raw: String,
    pub json: Option<serde_json::Value>,
}

pub fn classify_khono_response(res: &KhonoRawResponse) -> ResponseKind {
    let ct = res.content_type.to_lowercase();
    let raw_low = res.raw.to_lowercase();
    let looks_html = ct.contains("text/html")
        || raw_low.trim_start().starts_with("<!doctype html")
        || raw_low.trim_start().starts_with("<html");

    if res.status == 429 {
        let ra = res
            .retry_after
            .as_deref()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .map(|sec| (sec.clamp(1, 180)) * 1000);
        return ResponseKind::WafBlock {
            retry_after_ms: ra,
            reason: "HTTP 429 Too Many Requests".into(),
        };
    }

    if res.status == 403 {
        if looks_html
            || raw_low.contains("barracuda")
            || raw_low.contains("access denied")
            || raw_low.contains("captcha")
            || raw_low.contains("blocked")
        {
            return ResponseKind::WafBlock {
                retry_after_ms: None,
                reason: "HTTP 403 HTML/WAF Block".into(),
            };
        }
        return ResponseKind::AuthExpired;
    }

    if res.status == 401 {
        return ResponseKind::AuthExpired;
    }

    if res.status == 500 {
        let detail = res
            .json
            .as_ref()
            .and_then(|v| v.get("detail").or_else(|| v.get("message")).or_else(|| v.get("title")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        if detail.contains("401")
            || detail.contains("unauthorized")
            || raw_low.contains("401 : [unauthorized]")
            || raw_low.contains("token expired")
            || raw_low.contains("full authentication is required")
        {
            return ResponseKind::AuthExpired;
        }
        return ResponseKind::OtherError;
    }

    if matches!(res.status, 502 | 503 | 504) {
        return ResponseKind::TransientServerError {
            reason: format!("HTTP {} Gateway/Upstream", res.status),
        };
    }

    if (200..400).contains(&res.status) {
        if looks_html && (raw_low.contains("barracuda") || raw_low.contains("access denied")) {
            return ResponseKind::WafBlock {
                retry_after_ms: None,
                reason: "HTTP 200 HTML/WAF Block".into(),
            };
        }
        return ResponseKind::Ok;
    }

    ResponseKind::OtherError
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardStatus {
    pub max_concurrency: usize,
    pub concurrency_cap: usize,
    pub in_cooldown: bool,
    pub cooldown_seconds_remaining: i64,
    pub throttle_streak: u32,
    pub last_throttle_reason: Option<String>,
    pub auth_revision: u64,
}

struct GuardInner {
    max_concurrency: usize,
    steps: Vec<usize>,
    step_idx: usize,
    min_cooldown_ms: i64,
    max_cooldown_ms: i64,
    login_cooldown_ms: i64,
    cooldown_until_ms: i64,
    last_throttle_ms: i64,
    throttle_streak: u32,
    consecutive_net_errors: u32,
    last_throttle_reason: Option<String>,
    auth_revision: u64,
    last_login_ok_ms: i64,
    login_in_flight: bool,
}

pub struct KhonoGuard {
    inner: Mutex<GuardInner>,
    login_notify: Notify,
}

impl Default for KhonoGuard {
    fn default() -> Self {
        Self::new(12, 30_000, 180_000, 15_000)
    }
}

impl KhonoGuard {
    pub fn new(
        max_concurrency: usize,
        min_cooldown_ms: i64,
        max_cooldown_ms: i64,
        login_cooldown_ms: i64,
    ) -> Self {
        let max_val = max_concurrency.max(1);
        let mut steps: Vec<usize> = CONCURRENCY_LADDER
            .iter()
            .copied()
            .filter(|&n| n < max_val)
            .collect();
        steps.push(max_val);
        let step_idx = steps.len() - 1;
        Self {
            inner: Mutex::new(GuardInner {
                max_concurrency: max_val,
                steps,
                step_idx,
                min_cooldown_ms,
                max_cooldown_ms,
                login_cooldown_ms,
                cooldown_until_ms: 0,
                last_throttle_ms: 0,
                throttle_streak: 0,
                consecutive_net_errors: 0,
                last_throttle_reason: None,
                auth_revision: 0,
                last_login_ok_ms: 0,
                login_in_flight: false,
            }),
            login_notify: Notify::new(),
        }
    }

    pub fn auth_revision(&self) -> u64 {
        self.inner.lock().unwrap().auth_revision
    }

    pub fn get_cooldown_remaining_ms(&self) -> i64 {
        let now = now_ms();
        let until = self.inner.lock().unwrap().cooldown_until_ms;
        (until - now).max(0)
    }

    pub fn concurrency_cap(&self) -> usize {
        let g = self.inner.lock().unwrap();
        g.steps[g.step_idx]
    }

    pub fn get_status(&self) -> GuardStatus {
        let now = now_ms();
        let g = self.inner.lock().unwrap();
        let rem_ms = (g.cooldown_until_ms - now).max(0);
        GuardStatus {
            max_concurrency: g.max_concurrency,
            concurrency_cap: g.steps[g.step_idx],
            in_cooldown: rem_ms > 0,
            cooldown_seconds_remaining: (rem_ms + 999) / 1000,
            throttle_streak: g.throttle_streak,
            last_throttle_reason: g.last_throttle_reason.clone(),
            auth_revision: g.auth_revision,
        }
    }

    pub fn trigger_throttle(&self, reason: &str, retry_after_ms: Option<i64>) {
        let now = now_ms();
        let mut g = self.inner.lock().unwrap();
        // Chống cộng dồn trong cùng đợt sóng 3 giây
        if now - g.last_throttle_ms < 3_000 {
            if let Some(ra) = retry_after_ms {
                let target = now + ra.min(g.max_cooldown_ms);
                if target > g.cooldown_until_ms {
                    g.cooldown_until_ms = target;
                }
            }
            return;
        }
        g.last_throttle_ms = now;
        g.throttle_streak = g.throttle_streak.saturating_add(1);
        g.last_throttle_reason = Some(reason.to_string());
        if g.step_idx > 0 {
            g.step_idx -= 1;
        }
        let exp_pause = g
            .min_cooldown_ms
            .saturating_mul(1i64 << (g.throttle_streak.saturating_sub(1).min(4)));
        let pause = retry_after_ms
            .unwrap_or(exp_pause)
            .clamp(g.min_cooldown_ms, g.max_cooldown_ms);
        g.cooldown_until_ms = now + pause;
    }

    pub fn note_network_error(&self, reason: &str) {
        let mut g = self.inner.lock().unwrap();
        g.consecutive_net_errors += 1;
        let should_throttle = g.consecutive_net_errors >= 2;
        drop(g);
        if should_throttle {
            self.trigger_throttle(reason, None);
        }
    }

    pub fn note_request_success(&self) {
        let mut g = self.inner.lock().unwrap();
        g.consecutive_net_errors = 0;
    }

    pub fn note_cycle_outcome(&self, ok_count: usize, fail_count: usize, deferred: usize, had_throttle: bool) {
        let mut g = self.inner.lock().unwrap();
        if !had_throttle && fail_count == 0 && deferred == 0 && ok_count > 0 {
            if g.step_idx + 1 < g.steps.len() {
                g.step_idx += 1;
            }
            if g.throttle_streak > 0 {
                g.throttle_streak -= 1;
            }
        }
    }

    /// Gộp nhiều luồng cùng hết phiên thành đúng 1 lệnh đăng nhập (single-flight).
    pub async fn run_single_flight_login<F, Fut>(
        &self,
        force: bool,
        failed_auth_revision: Option<u64>,
        has_session_token: bool,
        do_login: F,
    ) -> Result<(), String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        loop {
            let (should_run, notified) = {
                let mut g = self.inner.lock().unwrap();
                if !force {
                    if let Some(failed_rev) = failed_auth_revision {
                        if g.auth_revision > failed_rev && has_session_token {
                            return Ok(());
                        }
                    }
                    let now = now_ms();
                    if has_session_token
                        && g.last_login_ok_ms > 0
                        && now - g.last_login_ok_ms < g.login_cooldown_ms
                    {
                        return Ok(());
                    }
                }
                if !g.login_in_flight {
                    g.login_in_flight = true;
                    (true, None)
                } else {
                    (false, Some(self.login_notify.notified()))
                }
            };

            if should_run {
                let res = do_login().await;
                {
                    let mut g = self.inner.lock().unwrap();
                    g.login_in_flight = false;
                    if res.is_ok() {
                        g.auth_revision += 1;
                        g.last_login_ok_ms = now_ms();
                    }
                }
                self.login_notify.notify_waiters();
                return res;
            } else if let Some(fut) = notified {
                fut.await;
                // Nếu force (đổi tài khoản thủ công), lặp lại để chạy login của mình sau khi luồng trước xong
                if !force {
                    return Ok(());
                }
            }
        }
    }

    /// Chạy danh sách tác vụ theo độ song song thích nghi, tự dừng nạp thêm khi vào cooldown WAF.
    pub async fn run_with_adaptive_concurrency<T, F, Fut>(
        self: &Arc<Self>,
        items: Vec<T>,
        worker: F,
    ) -> Vec<T>
    where
        T: Send + 'static,
        F: Fn(T) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let cap = self.concurrency_cap().max(1);
        let worker = Arc::new(worker);
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(items)));
        let deferred = Arc::new(Mutex::new(Vec::<T>::new()));

        let mut handles = Vec::with_capacity(cap);
        for _ in 0..cap {
            let guard = Arc::clone(self);
            let q = Arc::clone(&queue);
            let def = Arc::clone(&deferred);
            let wf = Arc::clone(&worker);
            handles.push(tokio::spawn(async move {
                loop {
                    if guard.get_cooldown_remaining_ms() > 0 {
                        let mut qg = q.lock().unwrap();
                        let mut dg = def.lock().unwrap();
                        while let Some(it) = qg.pop_front() {
                            dg.push(it);
                        }
                        break;
                    }
                    let next = q.lock().unwrap().pop_front();
                    let Some(item) = next else {
                        break;
                    };
                    wf(item).await;
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }
        let mut dg = deferred.lock().unwrap();
        std::mem::take(&mut *dg)
    }

    pub async fn sleep_backoff(attempt: usize, base_ms: u64, jitter_ms: u64) {
        let shift = (attempt as u32).min(4);
        let delay = base_ms.saturating_mul(1u64 << shift);
        let jitter = if jitter_ms > 0 {
            rand::random::<u64>() % jitter_ms
        } else {
            0
        };
        tokio::time::sleep(Duration::from_millis(delay + jitter)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt_expiry_parsing() {
        let exp_sec = 2_000_000_000i64;
        let payload = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{}}}"#, exp_sec));
        let tok = format!("eyJhbGciOiJIUzI1NiJ9.{}.sig", payload);
        assert_eq!(parse_jwt_expiry_ms(&tok), Some(exp_sec * 1000));
        assert!(is_jwt_expiring_soon(&tok, 300_000, exp_sec * 1000 - 60_000));
        assert!(!is_jwt_expiring_soon(&tok, 300_000, exp_sec * 1000 - 600_000));
    }

    #[test]
    fn merge_cookies_drops_crlf_and_rotates() {
        let merged = merge_set_cookies(
            "a=1; b=2",
            &[
                "b=22; Path=/; HttpOnly".into(),
                "evil=val\r\nX-Injected: 1; Path=/".into(),
                "c=3; Path=/".into(),
            ],
        );
        assert!(merged.contains("a=1"));
        assert!(merged.contains("b=22"));
        assert!(merged.contains("c=3"));
        assert!(!merged.contains("evil"));
    }

    #[test]
    fn classifier_distinguishes_500_401_and_waf_403() {
        let r_500 = KhonoRawResponse {
            status: 500,
            content_type: "application/json".into(),
            retry_after: None,
            set_cookies: vec![],
            raw: r#"{"detail":"401 : [Unauthorized]"}"#.into(),
            json: Some(serde_json::json!({"detail": "401 : [Unauthorized]"})),
        };
        assert_eq!(classify_khono_response(&r_500), ResponseKind::AuthExpired);

        let r_waf = KhonoRawResponse {
            status: 403,
            content_type: "text/html".into(),
            retry_after: None,
            set_cookies: vec![],
            raw: "<html><body>Barracuda Access Denied</body></html>".into(),
            json: None,
        };
        assert!(matches!(classify_khono_response(&r_waf), ResponseKind::WafBlock { .. }));
    }
}

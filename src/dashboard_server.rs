//! Máy chủ HTTP Axum cho Web Gạch Nợ / Đối Soát Google Sheet (`khono-dashboard`, cổng `:3355`).
//! Giữ nguyên 100% hợp đồng REST API `/api/health`, `/api/dashboard/*` và phục vụ tĩnh `frontend/`.

use crate::cdp_chrome::{check_chrome_google_status, launch_managed_chrome};
use crate::http_helpers::{
    is_cross_site_mutation_blocked, json_response, preflight_response, serve_static_asset,
    DEFAULT_MAX_BODY_BYTES,
};
use crate::security::{get_client_ip, is_authorized_admin, LoginRateLimiter};
use crate::state::{
    bound_rule_list, extract_sheet_id, get_ram_worker_limits, get_worker_slot,
    normalize_google_sheet_url, normalize_state_only_interval_minutes, DashboardJob,
    MAX_DASHBOARD_JOBS,
};
use crate::state_customers::normalize_string_list_from_value;
use crate::sync_service::DashboardContext;
use axum::{
    body::{to_bytes, Body},
    extract::{ConnectInfo, State},
    http::{Method, Request, Response, StatusCode},
    routing::any,
    Router,
};
use chrono::Utc;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

pub struct DashboardHttpState {
    pub ctx: Arc<DashboardContext>,
    pub cors_origin: String,
    pub port: u16,
    pub started_at: Instant,
    pub login_limiter: LoginRateLimiter,
}

pub fn build_dashboard_router(state: Arc<DashboardHttpState>) -> Router {
    Router::new()
        .route("/", any(handle_dashboard_request))
        .route("/{*path}", any(handle_dashboard_request))
        .with_state(state)
}

async fn read_json_body(body: Body) -> Result<serde_json::Value, String> {
    let bytes = to_bytes(body, DEFAULT_MAX_BODY_BYTES)
        .await
        .map_err(|_| "Request body quá lớn hoặc không đọc được.".to_string())?;
    if bytes.is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| "JSON body không hợp lệ.".to_string())
}

async fn handle_dashboard_request(
    State(st): State<Arc<DashboardHttpState>>,
    req: Request<Body>,
) -> Response<Body> {
    let method = req.method().clone();
    let pathname = req.uri().path().to_string();
    let headers = req.headers().clone();
    let cors = st.cors_origin.as_str();
    let peer_addr = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);

    if method == Method::OPTIONS {
        return preflight_response(&headers, cors);
    }

    if is_cross_site_mutation_blocked(&method, &headers, cors) {
        return json_response(
            StatusCode::FORBIDDEN,
            &headers,
            cors,
            &serde_json::json!({ "error": "Từ chối yêu cầu cross-site (CSRF protection)." }),
        );
    }

    if !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let client_ip = get_client_ip(&headers, peer_addr);
        st.ctx
            .log("INFO", format!("[AUDIT] {} {} {}", client_ip, method, pathname));
        if !is_authorized_admin(&headers, None) {
            st.ctx.log(
                "WARN",
                format!("[AUDIT] Từ chối xác thực quản trị từ {} {} {}", client_ip, method, pathname),
            );
            return json_response(
                StatusCode::UNAUTHORIZED,
                &headers,
                cors,
                &serde_json::json!({
                    "error": "Yêu cầu xác thực quản trị (X-Admin-Token). Hãy cấu hình token trong giao diện."
                }),
            );
        }
    }

    // 1. GET /api/health
    if pathname == "/api/health" && method == Method::GET {
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({
                "success": true,
                "status": "ok",
                "service": "khono-gsheet-backend-rs",
                "port": st.port,
                "uptimeSec": st.started_at.elapsed().as_secs()
            }),
        );
    }

    // 2. GET /api/dashboard/state
    if pathname == "/api/dashboard/state" && method == Method::GET {
        let cdp_url = st.ctx.config.lock().unwrap().cdp_url.clone();
        let chrome_status = check_chrome_google_status(&cdp_url).await;
        let payload = {
            let cfg = st.ctx.config.lock().unwrap();
            let rt = st.ctx.runtime.lock().unwrap();
            let sess = st.ctx.khono.session.lock().unwrap();
            let limits = get_ram_worker_limits(cfg.chrome_workers);
            let workers: Vec<_> = rt.active_worker_states.values().cloned().collect();
            let active_ids: Vec<_> = rt.active_sync_job_ids.iter().cloned().collect();
            let logs: Vec<_> = rt.live_logs.iter().take(80).cloned().collect();
            serde_json::json!({
                "success": true,
                "config": {
                    "autoSyncEnabled": cfg.auto_sync_enabled,
                    "intervalSeconds": cfg.interval_seconds,
                    "alwaysUpdate": cfg.always_update,
                    "headless": cfg.headless,
                    "cdpUrl": cfg.cdp_url,
                    "maDviQly": cfg.ma_dvi_qly,
                    "chromeWorkers": limits.requested_workers,
                    "stateOnlyIntervalMinutes": cfg.state_only_interval_minutes,
                    "stateCustomerCodes": cfg.state_customer_codes,
                    "stateExcludedCodes": cfg.state_excluded_codes,
                    "stateKeywords": cfg.state_keywords
                },
                "multiSession": {
                    "requestedWorkers": limits.requested_workers,
                    "effectiveWorkers": limits.effective_workers,
                    "safeMaxByRam": limits.safe_max_by_ram,
                    "totalRamMb": limits.total_ram_mb,
                    "freeRamMb": limits.free_ram_mb,
                    "cpuCount": limits.cpu_count,
                    "workers": workers
                },
                "jobs": cfg.jobs,
                "collectors": rt.cached_collectors,
                "khonoSession": {
                    "connected": sess.connected,
                    "username": sess.username,
                    "account": sess.account,
                    "lastCheckedAt": sess.last_checked_at,
                    "lastError": sess.last_error
                },
                "khonoGuard": st.ctx.khono.guard.get_status(),
                "chromeStatus": chrome_status,
                "isSyncing": rt.is_syncing,
                "currentSyncJobId": rt.current_sync_job_id,
                "activeSyncJobIds": active_ids,
                "lastCycleAt": rt.last_cycle_at,
                "liveLogs": logs
            })
        };
        return json_response(StatusCode::OK, &headers, cors, &payload);
    }

    // 3. POST /api/dashboard/khono-check
    if pathname == "/api/dashboard/khono-check" && method == Method::POST {
        let rem = st.ctx.khono.guard.get_cooldown_remaining_ms();
        if rem > 0 {
            return json_response(
                StatusCode::TOO_MANY_REQUESTS,
                &headers,
                cors,
                &serde_json::json!({
                    "success": false,
                    "error": format!("Kho Nợ đang tạm giãn chống chặn ({}s).", (rem + 999) / 1000)
                }),
            );
        }
        let ok = st.ctx.khono.verify_session(true, false).await;
        if ok {
            let dvi = st.ctx.config.lock().unwrap().ma_dvi_qly.clone();
            let list = st.ctx.khono.fetch_collectors(&dvi).await;
            if !list.is_empty() {
                st.ctx.runtime.lock().unwrap().cached_collectors = list;
            }
        }
        let (sess_json, coll_count) = {
            let sess = st.ctx.khono.session.lock().unwrap();
            let cc = st.ctx.runtime.lock().unwrap().cached_collectors.len();
            (
                serde_json::json!({
                    "connected": sess.connected,
                    "username": sess.username,
                    "account": sess.account,
                    "lastError": sess.last_error
                }),
                cc,
            )
        };
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({
                "success": ok,
                "khonoSession": sess_json,
                "collectorsCount": coll_count
            }),
        );
    }

    // 4. POST /api/dashboard/khono-login
    if pathname == "/api/dashboard/khono-login" && method == Method::POST {
        let ip = get_client_ip(&headers, peer_addr);
        let lim = st.login_limiter.check(&ip);
        if !lim.allowed {
            return json_response(
                StatusCode::TOO_MANY_REQUESTS,
                &headers,
                cors,
                &serde_json::json!({
                    "error": format!("Quá nhiều lần đăng nhập sai. Vui lòng thử lại sau {} giây.", (lim.retry_after_ms + 999) / 1000)
                }),
            );
        }
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };
        let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("");
        let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("");
        match st.ctx.khono.login_single_flight(Some(username), Some(password), true, None).await {
            Ok(acc) => {
                st.login_limiter.record_success(&ip);
                let dvi = st.ctx.config.lock().unwrap().ma_dvi_qly.clone();
                let list = st.ctx.khono.fetch_collectors(&dvi).await;
                let coll_count = list.len();
                if !list.is_empty() {
                    st.ctx.runtime.lock().unwrap().cached_collectors = list;
                }
                return json_response(
                    StatusCode::OK,
                    &headers,
                    cors,
                    &serde_json::json!({
                        "success": true,
                        "account": acc,
                        "collectorsCount": coll_count
                    }),
                );
            }
            Err(err) => {
                st.login_limiter.record_failure(&ip);
                return json_response(StatusCode::UNAUTHORIZED, &headers, cors, &serde_json::json!({ "error": err }));
            }
        }
    }

    // 5. GET /api/dashboard/collectors
    if pathname == "/api/dashboard/collectors" && method == Method::GET {
        let empty = st.ctx.runtime.lock().unwrap().cached_collectors.is_empty();
        let connected = st.ctx.khono.session.lock().unwrap().connected;
        if empty && connected {
            let dvi = st.ctx.config.lock().unwrap().ma_dvi_qly.clone();
            let list = st.ctx.khono.fetch_collectors(&dvi).await;
            if !list.is_empty() {
                st.ctx.runtime.lock().unwrap().cached_collectors = list;
            }
        }
        let collectors = st.ctx.runtime.lock().unwrap().cached_collectors.clone();
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({ "success": true, "collectors": collectors }),
        );
    }

    // 6. POST /api/dashboard/settings
    if pathname == "/api/dashboard/settings" && method == Method::POST {
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };

        let mut cfg = st.ctx.config.lock().unwrap();
        if let Some(v) = body.get("autoSyncEnabled").and_then(|x| x.as_bool()) {
            cfg.auto_sync_enabled = v;
        }
        if let Some(v) = body.get("intervalSeconds").and_then(|x| x.as_f64()) {
            if v.is_finite() {
                cfg.interval_seconds = (v.round() as i64).clamp(15, 86400) as u32;
            }
        }
        if let Some(v) = body.get("alwaysUpdate").and_then(|x| x.as_bool()) {
            cfg.always_update = v;
        }
        if let Some(v) = body.get("headless").and_then(|x| x.as_bool()) {
            cfg.headless = v;
        }
        if let Some(v) = body.get("cdpUrl").and_then(|x| x.as_str()) {
            let Some(valid) = crate::state::validate_cdp_url(v) else {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &headers,
                    cors,
                    &serde_json::json!({
                        "error": "cdpUrl không hợp lệ (chỉ cho phép http://127.0.0.1:<port> hoặc http://localhost:<port>, cổng 1024..65500)."
                    }),
                );
            };
            cfg.cdp_url = valid;
        }
        if let Some(v) = body.get("chromeWorkers").and_then(|x| x.as_f64()) {
            if v.is_finite() {
                cfg.chrome_workers = (v.round() as i64).clamp(0, 6) as u32;
            }
        }
        if let Some(v) = body.get("maDviQly").and_then(|x| x.as_str()) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.ma_dvi_qly = trimmed.to_string();
            }
        }

        let prev_rules = (
            cfg.state_customer_codes.clone(),
            cfg.state_excluded_codes.clone(),
            cfg.state_keywords.clone(),
        );
        if body.get("stateOnlyIntervalMinutes").is_some() {
            cfg.state_only_interval_minutes =
                normalize_state_only_interval_minutes(body.get("stateOnlyIntervalMinutes"));
        }
        if let Some(v) = body.get("stateCustomerCodes") {
            cfg.state_customer_codes = bound_rule_list(normalize_string_list_from_value(v, true));
        }
        if let Some(v) = body.get("stateExcludedCodes") {
            cfg.state_excluded_codes = bound_rule_list(normalize_string_list_from_value(v, true));
        }
        if let Some(v) = body.get("stateKeywords") {
            cfg.state_keywords = bound_rule_list(normalize_string_list_from_value(v, false));
        }
        let next_rules = (
            cfg.state_customer_codes.clone(),
            cfg.state_excluded_codes.clone(),
            cfg.state_keywords.clone(),
        );
        if prev_rules != next_rules {
            for j in &mut cfg.jobs {
                if j.last_status == "STATE_ONLY" {
                    j.last_status = "IDLE".into();
                    j.state_debt_signature = None;
                    j.state_debt_summary = None;
                    j.last_state_check_ms = Some(0);
                }
            }
        }
        let limits = get_ram_worker_limits(cfg.chrome_workers);
        let cfg_clone = cfg.clone();
        drop(cfg);
        st.ctx.persist_config();

        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({
                "success": true,
                "config": cfg_clone,
                "multiSession": limits
            }),
        );
    }

    // 7. POST /api/dashboard/chrome/launch
    if pathname == "/api/dashboard/chrome/launch" && method == Method::POST {
        let body = read_json_body(req.into_body()).await.unwrap_or_default();
        let (cdp_url, headless, fallback_sheet) = {
            let c = st.ctx.config.lock().unwrap();
            (
                c.cdp_url.clone(),
                c.headless,
                c.jobs.first().map(|j| j.sheet_url.clone()).unwrap_or_default(),
            )
        };
        let slot = get_worker_slot(&st.ctx.root_dir, &cdp_url, 0);
        let candidate = body
            .get("sheetUrl")
            .and_then(|v| v.as_str())
            .unwrap_or(&fallback_sheet);
        let url = normalize_google_sheet_url(candidate)
            .unwrap_or_else(|| "https://docs.google.com/spreadsheets/".into());
        if let Err(err) =
            launch_managed_chrome(&slot.cdp_url, &slot.profile_dir, &slot.display, &url, headless)
                .await
        {
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, &headers, cors, &serde_json::json!({ "error": err }));
        }
        let chrome_status = check_chrome_google_status(&slot.cdp_url).await;
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({ "success": true, "chromeStatus": chrome_status }),
        );
    }

    // 8. POST /api/dashboard/jobs
    if pathname == "/api/dashboard/jobs" && method == Method::POST {
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };
        let raw_url = body.get("sheetUrl").and_then(|v| v.as_str()).unwrap_or("");
        let Some(sheet_url) = normalize_google_sheet_url(raw_url) else {
            return json_response(
                StatusCode::BAD_REQUEST,
                &headers,
                cors,
                &serde_json::json!({ "error": "Link Google Sheet không hợp lệ (phải là https://docs.google.com/spreadsheets/d/...)." }),
            );
        };
        let ma_thu_ngan: String = body
            .get("maThuNgan")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .chars()
            .take(64)
            .collect();
        if ma_thu_ngan.is_empty() {
            return json_response(
                StatusCode::BAD_REQUEST,
                &headers,
                cors,
                &serde_json::json!({ "error": "Vui lòng chọn Xã / nhập Mã thu ngân viên." }),
            );
        }
        let collector_name = st
            .ctx
            .runtime
            .lock()
            .unwrap()
            .cached_collectors
            .iter()
            .find(|c| c.user_name == ma_thu_ngan)
            .map(|c| c.ho_ten.clone());
        let name: String = body
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or(collector_name)
            .unwrap_or_else(|| format!("Xã {}", ma_thu_ngan))
            .chars()
            .take(120)
            .collect();

        let upsert = body
            .get("upsertByCollector")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let mut cfg = st.ctx.config.lock().unwrap();
        if upsert {
            if let Some(existing) = cfg.jobs.iter_mut().find(|j| j.ma_thu_ngan == ma_thu_ngan) {
                existing.name = name;
                existing.sheet_url = sheet_url;
                if let Some(sn) = body.get("sheetName").and_then(|v| v.as_str()) {
                    existing.sheet_name = sn.trim().chars().take(120).collect();
                }
                existing.enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                existing.last_status = "IDLE".into();
                existing.last_error = None;
                existing.actual_sheet_name = String::new();
                let updated_job = existing.clone();
                drop(cfg);
                st.ctx.persist_config();
                return json_response(
                    StatusCode::OK,
                    &headers,
                    cors,
                    &serde_json::json!({ "success": true, "job": updated_job, "updated": true }),
                );
            }
        }

        if cfg.jobs.len() >= MAX_DASHBOARD_JOBS {
            return json_response(
                StatusCode::BAD_REQUEST,
                &headers,
                cors,
                &serde_json::json!({ "error": format!("Đã đạt giới hạn tối đa {} xã/sheet theo dõi.", MAX_DASHBOARD_JOBS) }),
            );
        }

        let mut rand_bytes = [0u8; 6];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut rand_bytes);
        let new_job = DashboardJob {
            id: format!("job_{}", hex::encode(rand_bytes)),
            name,
            ma_dvi_qly: body
                .get("maDviQly")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| cfg.ma_dvi_qly.clone()),
            ma_thu_ngan,
            sheet_url,
            sheet_name: body
                .get("sheetName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(120)
                .collect(),
            actual_sheet_name: String::new(),
            enabled: body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
            from_date: body.get("fromDate").and_then(|v| v.as_str()).unwrap_or("").trim().into(),
            to_date: body.get("toDate").and_then(|v| v.as_str()).unwrap_or("").trim().into(),
            created_at: Utc::now().to_rfc3339(),
            last_sync_at: None,
            last_action: None,
            last_status: "IDLE".into(),
            last_error: None,
            guard_message: None,
            stats: None,
            active_worker: None,
            last_zero_check_at: None,
            last_state_check_ms: None,
            state_debt_signature: None,
            state_debt_summary: None,
        };
        cfg.jobs.push(new_job.clone());
        drop(cfg);
        st.ctx.persist_config();
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({ "success": true, "job": new_job }),
        );
    }

    // 9. /api/dashboard/jobs/:id(/sync)
    if let Some(rest) = pathname.strip_prefix("/api/dashboard/jobs/") {
        let (raw_id, is_sync) = match rest.strip_suffix("/sync") {
            Some(id) => (id, true),
            None => (rest, false),
        };
        let job_id = url::form_urlencoded::parse(format!("id={}", raw_id).as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_else(|| raw_id.to_string());

        let exists = st.ctx.config.lock().unwrap().jobs.iter().any(|j| j.id == job_id);
        if !exists {
            return json_response(
                StatusCode::NOT_FOUND,
                &headers,
                cors,
                &serde_json::json!({ "error": "Không tìm thấy xã/sheet này." }),
            );
        }

        if is_sync && method == Method::POST {
            let body = read_json_body(req.into_body()).await.unwrap_or_default();
            let force_blank = body.get("forceRewriteBlank").and_then(|v| v.as_bool()).unwrap_or(false);
            let always = body.get("alwaysUpdate").and_then(|v| v.as_bool()).unwrap_or(true);
            return match st.ctx.execute_single_job_sync(&job_id, force_blank, always).await {
                Ok(result) => {
                    let job = st
                        .ctx
                        .config
                        .lock()
                        .unwrap()
                        .jobs
                        .iter()
                        .find(|j| j.id == job_id)
                        .cloned();
                    json_response(
                        StatusCode::OK,
                        &headers,
                        cors,
                        &serde_json::json!({ "success": true, "result": result, "job": job }),
                    )
                }
                Err(err) => json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &headers,
                    cors,
                    &serde_json::json!({ "error": err }),
                ),
            };
        }

        if !is_sync && method == Method::PUT {
            let body = match read_json_body(req.into_body()).await {
                Ok(v) => v,
                Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
            };
            let mut cfg = st.ctx.config.lock().unwrap();
            let job = cfg.jobs.iter_mut().find(|j| j.id == job_id).unwrap();
            let mut target_changed = false;
            if let Some(v) = body.get("name").and_then(|x| x.as_str()) {
                job.name = v.trim().to_string();
            }
            if let Some(v) = body.get("maThuNgan").and_then(|x| x.as_str()) {
                if v.trim() != job.ma_thu_ngan {
                    job.ma_thu_ngan = v.trim().to_string();
                    target_changed = true;
                }
            }
            if let Some(v) = body.get("sheetUrl").and_then(|x| x.as_str()) {
                let Some(next_url) = normalize_google_sheet_url(v) else {
                    return json_response(
                        StatusCode::BAD_REQUEST,
                        &headers,
                        cors,
                        &serde_json::json!({ "error": "Link Google Sheet không hợp lệ." }),
                    );
                };
                if extract_sheet_id(&next_url).is_none() {
                    return json_response(
                        StatusCode::BAD_REQUEST,
                        &headers,
                        cors,
                        &serde_json::json!({ "error": "Link Google Sheet không hợp lệ." }),
                    );
                }
                if next_url != job.sheet_url {
                    job.sheet_url = next_url;
                    target_changed = true;
                }
            }
            if let Some(v) = body.get("sheetName").and_then(|x| x.as_str()) {
                if v.trim() != job.sheet_name {
                    job.sheet_name = v.trim().to_string();
                    target_changed = true;
                }
            }
            if let Some(v) = body.get("enabled").and_then(|x| x.as_bool()) {
                if v && !job.enabled && (job.last_status == "ZERO_DEBT" || job.last_status == "STATE_ONLY") {
                    job.last_status = "IDLE".into();
                    job.last_state_check_ms = Some(0);
                }
                job.enabled = v;
            }
            if target_changed {
                job.last_status = "IDLE".into();
                job.last_error = None;
                job.actual_sheet_name = String::new();
                job.state_debt_signature = None;
                job.state_debt_summary = None;
                job.last_state_check_ms = Some(0);
            }
            let updated = job.clone();
            drop(cfg);
            st.ctx.persist_config();
            return json_response(
                StatusCode::OK,
                &headers,
                cors,
                &serde_json::json!({ "success": true, "job": updated }),
            );
        }

        if !is_sync && method == Method::DELETE {
            let mut cfg = st.ctx.config.lock().unwrap();
            cfg.jobs.retain(|j| j.id != job_id);
            drop(cfg);
            st.ctx.persist_config();
            return json_response(
                StatusCode::OK,
                &headers,
                cors,
                &serde_json::json!({ "success": true }),
            );
        }
    }

    // 10. POST /api/dashboard/sync-all
    if pathname == "/api/dashboard/sync-all" && method == Method::POST {
        let body = read_json_body(req.into_body()).await.unwrap_or_default();
        let always = body.get("alwaysUpdate").and_then(|v| v.as_bool()).unwrap_or(false);
        let ignore_cd = body.get("ignoreCooldown").and_then(|v| v.as_bool()).unwrap_or(false);
        let summary = st
            .ctx
            .execute_sync_all_enabled(always, !ignore_cd, false)
            .await;
        if summary.get("reason").and_then(|v| v.as_str()) == Some("waf_cooldown") {
            let secs = summary
                .get("cooldownSecondsRemaining")
                .and_then(|v| v.as_i64())
                .unwrap_or(30);
            return json_response(
                StatusCode::TOO_MANY_REQUESTS,
                &headers,
                cors,
                &serde_json::json!({
                    "error": format!("WAF/Kho Nợ đang tạm giãn ({}s nữa tự động chạy lại).", secs)
                }),
            );
        }
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({ "success": true, "summary": summary }),
        );
    }

    if pathname.starts_with("/api/") {
        return json_response(
            StatusCode::NOT_FOUND,
            &headers,
            cors,
            &serde_json::json!({ "error": format!("Không tìm thấy API {}", pathname) }),
        );
    }

    if let Some(resp) = serve_static_asset(&st.ctx.frontend_dir, &pathname) {
        return resp;
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::from("404 Not Found"))
        .unwrap()
}

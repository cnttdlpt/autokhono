//! Bộ kiểm thử tích hợp bảo mật & nghiệp vụ cho `khono-rs`
//! (tương đương các bộ `test-security*`, `test-khono-guard`, `test-backend-api`, `test-chart-stats`).

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use khono_rs::approve_server::{
    build_approve_router, sanitize_download_filename, ApproveState, AutoPilotState, LiveJobProgress,
};
use khono_rs::dashboard_server::{build_dashboard_router, DashboardHttpState};
use khono_rs::khono_client::{KhonoClient, PaidTcthRecord};
use khono_rs::khono_guard::{
    classify_khono_response, is_jwt_expiring_soon, merge_set_cookies, parse_jwt_expiry_ms,
    KhonoGuard, KhonoRawResponse, ResponseKind,
};
use khono_rs::security::{
    decrypt_secret_with_key, encrypt_secret_with_key, get_client_ip_from_remote,
    is_authorized_admin, LoginRateLimiter,
};
use khono_rs::state::{
    extract_sheet_gid, extract_sheet_id, normalize_google_sheet_url, validate_cdp_url,
    DashboardConfig, RuntimeState, SessionState,
};
use khono_rs::state_customers::{
    classify_unpaid_debt_scope, compute_debt_records_signature, is_state_treasury_customer,
    DebtRecord, StateCustomerRules, UnpaidCustomer,
};
use khono_rs::sync_service::{is_state_only_result, is_zero_debt_result, DashboardContext, JobSyncResult};
use khono_rs::xlsx_reconcile::{
    build_compact_update_batches, build_reconcile_plan_for_sheet, build_tcth_fallback_plan,
    detect_stats_block_layout, format_phone_for_sheet, group_and_sort_debt_records,
    plan_book_insertions, sanitize_formula_text, ExistingRowEntry,
};
use once_cell::sync::Lazy;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::Mutex as AsyncMutex;
use tower::ServiceExt;

static ADMIN_ENV_LOCK: Lazy<AsyncMutex<()>> = Lazy::new(|| AsyncMutex::new(()));

fn make_test_dashboard() -> (axum::Router, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("khono-rs-test-{}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("frontend")).unwrap();
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    std::fs::write(dir.join("frontend/index.html"), "<html><body>OK</body></html>").unwrap();
    std::fs::write(dir.join("session.json"), r#"{"password":"secret"}"#).unwrap();

    let guard = Arc::new(KhonoGuard::default());
    let khono = Arc::new(KhonoClient::new(
        guard,
        Arc::new(Mutex::new(SessionState::default())),
        dir.join("session.json"),
    ));
    let ctx = Arc::new(DashboardContext {
        root_dir: dir.clone(),
        config_file: dir.join("gsheet-direct-config.json"),
        backups_dir: dir.join("backups"),
        frontend_dir: dir.join("frontend"),
        khono,
        config: Arc::new(Mutex::new(DashboardConfig::default())),
        runtime: Arc::new(Mutex::new(RuntimeState::default())),
    });
    let st = Arc::new(DashboardHttpState {
        ctx,
        cors_origin: "same-origin".into(),
        port: 3355,
        started_at: Instant::now(),
        login_limiter: LoginRateLimiter::default(),
    });
    (build_dashboard_router(st), dir)
}

#[tokio::test]
async fn sec_path_traversal_csrf_cors_and_headers() {
    let _env_guard = ADMIN_ENV_LOCK.lock().await;
    std::env::remove_var("ADMIN_TOKEN");
    let (app, dir) = make_test_dashboard();

    // 1. Static HTML serves with strict security headers
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers().get("x-frame-options").unwrap(), "DENY");
    assert_eq!(res.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert!(res.headers().contains_key("content-security-policy"));

    // 2. Path traversal cannot read session.json
    let trav = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/../session.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(trav.status(), StatusCode::NOT_FOUND);

    // 3. Cross-site POST blocked with 403
    let csrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/settings")
                .header("host", "khono.local")
                .header("origin", "https://evil.example")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"autoSyncEnabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf.status(), StatusCode::FORBIDDEN);

    // 4. Preflight OPTIONS advertises X-Admin-Token
    let opt = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/dashboard/settings")
                .header("host", "khono.local")
                .header("origin", "http://khono.local")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(opt.status(), StatusCode::NO_CONTENT);
    assert!(opt
        .headers()
        .get("access-control-allow-headers")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("X-Admin-Token"));

    // 5. Same-origin settings & CRUD job validation
    let bad_cdp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/settings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"cdpUrl":"http://169.254.169.254:80"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_cdp.status(), StatusCode::BAD_REQUEST);

    let bad_sheet = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/jobs")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"maThuNgan":"970438022","sheetUrl":"--gpu-launcher=id"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_sheet.status(), StatusCode::BAD_REQUEST);

    let ok_job = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/jobs")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"maThuNgan":"970438022","name":"Xã Nhật Tân","sheetUrl":"https://docs.google.com/spreadsheets/d/14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w/edit#gid=0"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_job.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn approve_server_csrf_and_endpoints() {
    let _env_guard = ADMIN_ENV_LOCK.lock().await;
    std::env::remove_var("ADMIN_TOKEN");
    let dir = std::env::temp_dir().join(format!("khono-ap-test-{}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("public")).unwrap();
    std::fs::write(dir.join("public/index.html"), "<html>Approve</html>").unwrap();

    let guard = Arc::new(KhonoGuard::default());
    let khono = Arc::new(KhonoClient::new(
        guard,
        Arc::new(Mutex::new(SessionState::default())),
        dir.join("session.json"),
    ));
    let st = Arc::new(ApproveState {
        root_dir: dir.clone(),
        public_dir: dir.join("public"),
        history_file: dir.join("approval-history.json"),
        autopilot_file: dir.join("autopilot-config.json"),
        khono,
        cors_origin: "same-origin".into(),
        port: 3344,
        login_limiter: LoginRateLimiter::default(),
        auto_pilot: Mutex::new(AutoPilotState::default()),
        history: Mutex::new(vec![]),
        live_progress: Mutex::new(LiveJobProgress::default()),
        approval_lock: AsyncMutex::new(()),
    });
    let app = build_approve_router(st);

    let status_res = app
        .clone()
        .oneshot(Request::builder().uri("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(status_res.status(), StatusCode::OK);

    let csrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/autopilot")
                .header("sec-fetch-site", "cross-site")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf.status(), StatusCode::FORBIDDEN);

    let ap_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/autopilot")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"enabled":false,"intervalMinutes":20}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ap_ok.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn all_domain_invariants_pass() {
    // 1. Encryption + Admin token + Rate limiter + Client IP
    let enc = encrypt_secret_with_key("TestPass!@#", Some("k1"));
    assert!(enc.starts_with("enc:v1:"));
    assert_eq!(decrypt_secret_with_key(&enc, Some("k1")).as_deref(), Some("TestPass!@#"));
    assert_eq!(decrypt_secret_with_key(&enc, Some("k2")), None);

    let mut hdrs = http::HeaderMap::new();
    hdrs.insert("x-admin-token", http::HeaderValue::from_static("tok123"));
    hdrs.insert("x-forwarded-for", http::HeaderValue::from_static("9.9.9.9, 10.47.17.206"));
    assert!(is_authorized_admin(&hdrs, Some("tok123")));
    assert!(!is_authorized_admin(&hdrs, Some("other")));
    assert_eq!(get_client_ip_from_remote(&hdrs, "127.0.0.1"), "10.47.17.206");
    assert_eq!(get_client_ip_from_remote(&hdrs, "10.47.17.5"), "10.47.17.5");

    // 2. URL & Filename hygiene
    assert!(validate_cdp_url("http://127.0.0.1:9223").is_some());
    assert!(validate_cdp_url("http://127.0.0.1:65530").is_none());
    assert_eq!(
        extract_sheet_id("https://docs.google.com/spreadsheets/d/14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w/edit#gid=42").as_deref(),
        Some("14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w")
    );
    assert_eq!(
        extract_sheet_gid("https://docs.google.com/spreadsheets/d/14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w/edit#gid=42").as_deref(),
        Some("42")
    );
    assert!(normalize_google_sheet_url("https://evil.com/spreadsheets/d/123456789012").is_none());
    assert!(!sanitize_download_filename("report\r\nSet-Cookie: x=1.xlsx").contains('\r'));

    // 3. Formula injection
    assert_eq!(sanitize_formula_text("\n=IMPORTXML(\"x\")"), "'\n=IMPORTXML(\"x\")");
    assert_eq!(format_phone_for_sheet("0912345678"), "'0912345678");

    // 4. State customers & ZERO_DEBT / STATE_ONLY classification
    let rules = StateCustomerRules::default();
    assert!(is_state_treasury_customer("PA23PT1", "UBND xã Trần Cao", &rules));
    assert!(!is_state_treasury_customer("PA23PT2", "Nguyễn Văn Trường", &rules));
    let scope = classify_unpaid_debt_scope(
        &[UnpaidCustomer { ma_kh: "PA23PT1".into(), ten_kh: "UBND xã Trần Cao".into(), amount: 500_000 }],
        &[DebtRecord {
            ma_kh: "PA23PT1".into(), ten_kh: "UBND xã Trần Cao".into(), tong_tien: 500_000.0,
            so_dien_thoai: None, so_dthoai: None, dia_chi: None, dia_chi_su_dung_dien: None,
            ma_so_gcs: Some("S01".into()), ten_tram: None, so_cot: Some("10".into()),
            id_hoa_don: None, ky: None, thang: None, nam: None
        }],
        &rules,
    );
    assert!(scope.only_state_debt);
    assert_eq!(scope.state_unpaid_count, 1);
    assert_eq!(scope.regular_unpaid_count, 0);

    let zero_res = JobSyncResult {
        action: "NO_CHANGE".into(), timestamp: "".into(), sheet_name: "T1".into(),
        total_customers: 10, paid_count: 10, unpaid_count: 0, unpaid_amount: 0,
        khono_total_debts: 0, updated_count: 0, settled_guard: false, guard_message: None,
        only_state_debt: false, state_unpaid_count: 0, regular_unpaid_count: 0,
        state_customer_names: vec![], khono_debt_signature: None,
    };
    assert!(is_zero_debt_result(&zero_res));
    assert!(!is_state_only_result(&zero_res));

    // 5. Reconcile, Book insertions, TCTH fallback, Compact batches & Stats layout
    let header: Vec<String> = vec!["STT", "Mã Sổ GCS", "Mã khách hàng", "Tên khách hàng", "Địa chỉ", "Tổng tiền"]
        .into_iter().map(String::from).collect();
    let rows = vec![
        vec!["BANNER".into()],
        header.clone(),
        vec!["1".into(), "S01".into(), "PA1".into(), "Hộ 1".into(), "A".into(), "100000".into()],
        vec!["2".into(), "S02".into(), "PA2".into(), "Hộ 2".into(), "B".into(), "200000".into()],
    ];
    let plan = build_reconcile_plan_for_sheet(
        &rows,
        &[DebtRecord {
            ma_kh: "PA2".into(), ten_kh: "Hộ 2".into(), tong_tien: 200_000.0,
            so_dien_thoai: None, so_dthoai: None, dia_chi: None, dia_chi_su_dung_dien: None,
            ma_so_gcs: Some("S02".into()), ten_tram: None, so_cot: Some("2".into()),
            id_hoa_don: None, ky: None, thang: None, nam: None
        }],
        "970438022",
        "Nhật Tân",
        Some(&HashSet::new()),
        false,
        &rules,
    );
    assert!(!plan.settled_guard);
    assert_eq!(plan.paid_count, 1);
    assert_eq!(plan.unpaid_count, 1);
    assert_eq!(plan.cell_updates.len(), 1);
    let batches = build_compact_update_batches(&plan.cell_updates, "F");
    assert_eq!(batches.value_batches.len(), 1);
    assert_eq!(batches.value_batches[0].start_cell, "F3");

    let tcth = build_tcth_fallback_plan(
        &rows,
        &[PaidTcthRecord {
            ma_kh: "PA1".into(),
            id_hoa_don: Some(serde_json::json!("HD1")),
            tong_tien: 100_000.0,
            ngay_nop: "15-12-2026 09:00:00".into(),
            huy_duyet: None,
        }],
        None,
        None,
        "970438022",
        "Nhật Tân",
    );
    assert!(tcth.has_updates);
    assert_eq!(tcth.cell_updates.len(), 1);

    let grouped = group_and_sort_debt_records(&[DebtRecord {
        ma_kh: "PA3".into(), ten_kh: "Hộ 3".into(), tong_tien: 50_000.0,
        so_dien_thoai: None, so_dthoai: None, dia_chi: None, dia_chi_su_dung_dien: None,
        ma_so_gcs: Some("S01".into()), ten_tram: None, so_cot: Some("5".into()),
        id_hoa_don: None, ky: None, thang: None, nam: None
    }]);
    let ins = plan_book_insertions(
        &[
            ExistingRowEntry { row1_based: 3, ma_kh: "PA1".into(), ma_so: "S01".into(), so_cot: "1".into() },
            ExistingRowEntry { row1_based: 4, ma_kh: "PA2".into(), ma_so: "S02".into(), so_cot: "1".into() },
        ],
        &grouped,
        &header,
        2,
        25,
    );
    assert_eq!(ins.insert_blocks.len(), 1);
    assert_eq!(ins.insert_blocks[0].anchor_row1_based, 4);

    let layout = detect_stats_block_layout(&rows, 1);
    assert_eq!(layout.stats_col_idx, 14);

    // 6. Guard & cookies
    assert!(parse_jwt_expiry_ms("bad").is_none());
    assert!(!is_jwt_expiring_soon("bad", 1000, 0));
    assert!(!merge_set_cookies("a=1", &["bad=1\r\nX: y".into()]).contains("bad"));
    assert_eq!(
        classify_khono_response(&KhonoRawResponse {
            status: 401, content_type: "application/json".into(), retry_after: None,
            set_cookies: vec![], raw: "{}".into(), json: None
        }),
        ResponseKind::AuthExpired
    );
    assert_eq!(compute_debt_records_signature(&[]), "EMPTY");
}

#[tokio::test]
async fn admin_token_blocks_unauthenticated_mutations_and_allows_get() {
    let _env_guard = ADMIN_ENV_LOCK.lock().await;
    let (app, dir) = make_test_dashboard();
    std::env::set_var("ADMIN_TOKEN", "test-admin-secret-999");

    let no_tok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/settings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"autoSyncEnabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_tok.status(), StatusCode::UNAUTHORIZED);

    let ok_tok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/settings")
                .header("content-type", "application/json")
                .header("x-admin-token", "test-admin-secret-999")
                .body(Body::from(r#"{"autoSyncEnabled":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_tok.status(), StatusCode::OK);

    let ok_bearer = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/settings")
                .header("content-type", "application/json")
                .header("authorization", "Bearer test-admin-secret-999")
                .body(Body::from(r#"{"autoSyncEnabled":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_bearer.status(), StatusCode::OK);

    let get_ok = app
        .clone()
        .oneshot(Request::builder().uri("/api/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(get_ok.status(), StatusCode::OK);

    std::env::remove_var("ADMIN_TOKEN");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn static_resolver_blocks_symlink_escape_and_persists_mode_600() {
    use khono_rs::http_helpers::resolve_safe_static_path;
    use khono_rs::state::{save_dashboard_config, DashboardConfig};
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("khono-sym-test-{}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("frontend")).unwrap();
    let secret_outside = dir.join("outside.txt");
    std::fs::write(&secret_outside, "secret").unwrap();
    let link_inside = dir.join("frontend/leak.txt");
    std::os::unix::fs::symlink(&secret_outside, &link_inside).unwrap();

    assert!(resolve_safe_static_path(&dir.join("frontend"), "/leak.txt").is_none());

    let cfg_path = dir.join("gsheet-direct-config.json");
    save_dashboard_config(&cfg_path, &DashboardConfig::default()).unwrap();
    let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let _ = std::fs::remove_dir_all(dir);
}

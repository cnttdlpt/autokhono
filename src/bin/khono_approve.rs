//! Binary máy chủ Web Duyệt Nợ Tự Động CMIS 4.0 (`khono-approve`, mặc định cổng 3344).

use khono_rs::approve_server::{build_approve_router, ApproveState, AutoPilotState, LiveJobProgress};
use khono_rs::khono_client::KhonoClient;
use khono_rs::khono_guard::KhonoGuard;
use khono_rs::security::LoginRateLimiter;
use khono_rs::state::{load_session_file, SessionState};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;

#[tokio::main]
async fn main() {
    khono_rs::khono_client::install_default_tls_provider();
    let root_dir = std::env::var("KHONO_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3344);
    let host = std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let cors_origin = std::env::var("CORS_ORIGIN").unwrap_or_else(|_| "same-origin".into());
    if std::env::var("ADMIN_TOKEN")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true)
    {
        eprintln!(
            "[SECURITY] ADMIN_TOKEN chưa đặt: các API POST/PUT/DELETE không yêu cầu xác thực quản trị. Chỉ dùng trong mạng nội bộ tin cậy."
        );
    }
    if !khono_rs::security::is_secret_key_configured() {
        eprintln!(
            "[SECURITY] KHONO_SECRET_KEY chưa đặt: mật khẩu phiên sẽ được lưu dạng plaintext trong session.json."
        );
    }

    let session_file = root_dir.join("session.json");
    let public_dir = root_dir.join("public");
    let history_file = root_dir.join("approval-history.json");
    let autopilot_file = root_dir.join("autopilot-config.json");

    let mut session = SessionState::default();
    load_session_file(&session_file, &mut session);
    if session.username.is_empty() {
        if let Ok(u) = std::env::var("KHONO_USER") {
            session.username = u;
        }
    }
    if session.password.is_empty() {
        if let Ok(p) = std::env::var("KHONO_PASS") {
            session.password = p;
        }
    }

    let guard = Arc::new(KhonoGuard::default());
    let khono = Arc::new(KhonoClient::new(
        guard,
        Arc::new(Mutex::new(session)),
        session_file,
    ));

    let state = Arc::new(ApproveState {
        root_dir,
        public_dir,
        history_file,
        autopilot_file,
        khono,
        cors_origin,
        port,
        login_limiter: LoginRateLimiter::default(),
        auto_pilot: Mutex::new(AutoPilotState::default()),
        history: Mutex::new(Vec::new()),
        live_progress: Mutex::new(LiveJobProgress::default()),
        approval_lock: AsyncMutex::new(()),
    });
    state.load_persisted();

    let boot_state = Arc::clone(&state);
    tokio::spawn(async move {
        if boot_state.khono.verify_session(true, true).await {
            println!("[khono-approve-rs] Đã kết nối Kho Nợ thành công lúc khởi động.");
        } else {
            println!("[khono-approve-rs] Chưa kết nối Kho Nợ lúc khởi động.");
        }
    });

    let app = build_approve_router(state);
    let bind_addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .expect("Địa chỉ bind không hợp lệ");
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("Không thể mở cổng lắng nghe");
    println!("[khono-approve-rs] Đang lắng nghe tại http://{}", bind_addr);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("Lỗi máy chủ HTTP");
}

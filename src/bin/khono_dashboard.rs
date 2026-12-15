//! Binary máy chủ Web Gạch Nợ & Đối Soát Google Sheet (`khono-dashboard`, mặc định cổng 3355).

use khono_rs::dashboard_server::{build_dashboard_router, DashboardHttpState};
use khono_rs::khono_client::KhonoClient;
use khono_rs::khono_guard::KhonoGuard;
use khono_rs::security::LoginRateLimiter;
use khono_rs::state::{load_dashboard_config, load_session_file, RuntimeState, SessionState};
use khono_rs::sync_service::DashboardContext;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[tokio::main]
async fn main() {
    khono_rs::khono_client::install_default_tls_provider();
    let root_dir = std::env::var("KHONO_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let port: u16 = std::env::var("DASHBOARD_PORT")
        .or_else(|_| std::env::var("PORT"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3355);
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
    let config_file = root_dir.join("gsheet-direct-config.json");
    let backups_dir = root_dir.join("backups");
    let frontend_dir = root_dir.join("frontend");

    let mut session = SessionState::default();
    load_session_file(&session_file, &mut session);
    let config = load_dashboard_config(&config_file);

    let guard = Arc::new(KhonoGuard::default());
    let session_arc = Arc::new(Mutex::new(session));
    let khono = Arc::new(KhonoClient::new(guard, session_arc, session_file));

    let ctx = Arc::new(DashboardContext {
        root_dir,
        config_file,
        backups_dir,
        frontend_dir,
        khono,
        config: Arc::new(Mutex::new(config)),
        runtime: Arc::new(Mutex::new(RuntimeState::default())),
    });

    // Kiểm tra & nạp danh bạ xã ngay khi khởi động
    let boot_ctx = Arc::clone(&ctx);
    tokio::spawn(async move {
        if boot_ctx.khono.verify_session(true, true).await {
            let dvi = boot_ctx.config.lock().unwrap().ma_dvi_qly.clone();
            let list = boot_ctx.khono.fetch_collectors(&dvi).await;
            let count = list.len();
            if !list.is_empty() {
                boot_ctx.runtime.lock().unwrap().cached_collectors = list;
            }
            boot_ctx.log(
                "INFO",
                format!("Khởi động Rust Dashboard thành công — đã kết nối Kho Nợ ({} thu ngân viên).", count),
            );
        } else {
            boot_ctx.log("WARN", "Chưa kết nối được Kho Nợ lúc khởi động — sẽ thử lại khi đồng bộ hoặc đăng nhập.");
        }
    });

    ctx.spawn_auto_sync_loop();

    let http_state = Arc::new(DashboardHttpState {
        ctx,
        cors_origin,
        port,
        started_at: Instant::now(),
        login_limiter: LoginRateLimiter::default(),
    });

    let app = build_dashboard_router(http_state);
    let bind_addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .expect("Địa chỉ bind không hợp lệ");
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("Không thể mở cổng lắng nghe");
    println!(
        "[khono-dashboard-rs] Đang lắng nghe tại http://{} (frontend: {})",
        bind_addr,
        std::env::current_dir().unwrap_or_default().display()
    );
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("Lỗi máy chủ HTTP");
}

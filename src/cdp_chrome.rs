//! Điều khiển trình duyệt Chromium qua Chrome DevTools Protocol (WebSocket thuần Rust)
//! + Quản lý Xvfb + Tải file `.xlsx` Google Sheets bằng cookie Chrome + Thao tác Google Sheets
//! (dán TSV trực tiếp qua ClipboardEvent, tô màu xanh hàng đã nộp, cố định 2 dòng, chèn theo Sổ GCS,
//! dựng khối thống kê O1:S2 & định dạng số nguyên).

use crate::khono_client::build_strict_https_client;
use crate::state::{normalize_google_sheet_url, validate_cdp_url};
use crate::xlsx_reconcile::{
    build_compact_update_batches, col_index_to_letter, to_tsv, CellUpdate, InsertBlock,
    CLEAR_ROW_FILL_RGB, PAID_ROW_FILL_RGB, STATS_DEBT_HEADER, STATS_HEADER_TITLE, STATS_ROW2_TITLE,
};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;

const ALLOWED_GOOGLE_DOWNLOAD_HOSTS: &[&str] = &[
    "docs.google.com",
    "drive.google.com",
    "googleusercontent.com",
];

fn is_allowed_google_download_host(host: &str) -> bool {
    let low = host.to_lowercase();
    ALLOWED_GOOGLE_DOWNLOAD_HOSTS
        .iter()
        .any(|h| low == *h || low.ends_with(&format!(".{}", h)))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeGoogleStatus {
    pub running: bool,
    pub needs_google_login: bool,
    pub total_tabs: usize,
    #[serde(default)]
    pub active_sheet_tabs: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CdpTarget {
    #[serde(rename = "type", default)]
    target_type: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    web_socket_debugger_url: String,
}

pub fn detect_default_chrome_executable() -> Option<PathBuf> {
    if let Ok(env_exe) = std::env::var("CHROME_EXECUTABLE") {
        let p = PathBuf::from(env_exe.trim());
        if p.exists() {
            return Some(p);
        }
    }
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        ]
    } else {
        &[
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
        ]
    };
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

async fn cdp_http_get_targets(cdp_url: &str, timeout_ms: u64) -> Result<Vec<CdpTarget>, String> {
    crate::khono_client::install_default_tls_provider();
    let safe_cdp = validate_cdp_url(cdp_url).ok_or_else(|| "cdpUrl không hợp lệ".to_string())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("{}/json/list", safe_cdp);
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Không kết nối được Chrome CDP {}: {}", safe_cdp, e))?;
    if !resp.status().is_success() {
        return Err(format!("Chrome CDP trả về HTTP {}", resp.status()));
    }
    resp.json::<Vec<CdpTarget>>()
        .await
        .map_err(|e| format!("Lỗi đọc JSON CDP targets: {}", e))
}

pub async fn check_chrome_google_status(cdp_url: &str) -> ChromeGoogleStatus {
    let Ok(targets) = cdp_http_get_targets(cdp_url, 2000).await else {
        return ChromeGoogleStatus {
            running: false,
            needs_google_login: false,
            total_tabs: 0,
            active_sheet_tabs: 0,
        };
    };
    let pages: Vec<&CdpTarget> = targets
        .iter()
        .filter(|t| t.target_type == "page")
        .collect();
    let needs_login = pages
        .iter()
        .any(|t| t.url.contains("accounts.google.com"));
    let sheet_tabs = pages
        .iter()
        .filter(|t| t.url.contains("docs.google.com/spreadsheets/"))
        .count();
    ChromeGoogleStatus {
        running: true,
        needs_google_login: needs_login,
        total_tabs: pages.len(),
        active_sheet_tabs: sheet_tabs,
    }
}

pub fn ensure_worker_xvfb(display_num: u32) -> String {
    let disp = format!(":{}", display_num);
    if !cfg!(target_os = "linux") {
        return disp;
    }
    let lock_path = PathBuf::from(format!("/tmp/.X{}-lock", display_num));
    let sock_path = PathBuf::from(format!("/tmp/.X11-unix/X{}", display_num));
    if lock_path.exists() && sock_path.exists() {
        if let Ok(pid_str) = fs::read_to_string(&lock_path) {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                if Path::new(&format!("/proc/{}", pid)).exists() {
                    return disp;
                }
            }
        }
    }
    let _ = fs::remove_file(&lock_path);
    let _ = fs::remove_file(&sock_path);
    let _ = Command::new("Xvfb")
        .args([&disp, "-screen", "0", "1440x900x24", "-nolisten", "tcp"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3000) {
        if sock_path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    disp
}

fn cleanup_stale_chrome_locks(profile_dir: &Path) {
    for name in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
        let p = profile_dir.join(name);
        if p.symlink_metadata().is_ok() {
            // Chỉ xóa nếu không thấy tiến trình chrome sống gắn với profile trên Linux
            if cfg!(target_os = "linux") {
                if let Ok(target) = fs::read_link(&p) {
                    if let Some(pid_part) = target.to_string_lossy().rsplit('-').next() {
                        if let Ok(pid) = pid_part.parse::<u32>() {
                            if Path::new(&format!("/proc/{}", pid)).exists() {
                                return;
                            }
                        }
                    }
                }
            }
            let _ = fs::remove_file(&p);
        }
    }
}

pub fn build_chrome_launch_args(
    port: u16,
    profile_dir: &Path,
    sheet_url: &str,
    headless: bool,
) -> Vec<String> {
    let target_url = normalize_google_sheet_url(sheet_url)
        .unwrap_or_else(|| "https://docs.google.com/spreadsheets/".to_string());

    let mut args = vec![
        format!("--remote-debugging-port={}", port),
        "--remote-debugging-address=127.0.0.1".to_string(), // Bảo mật: chỉ lắng nghe loopback
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
    ];
    if headless {
        args.push("--headless=new".into());
        args.push("--window-size=1440,900".into());
    } else {
        args.push("--start-maximized".into());
    }
    if cfg!(target_os = "linux") {
        args.push("--no-sandbox".into());
        args.push("--disable-dev-shm-usage".into());
        args.push("--password-store=basic".into());
    }
    args.push("--".into());
    args.push(target_url);
    args
}

pub async fn launch_managed_chrome(
    cdp_url: &str,
    profile_dir: &Path,
    display: &str,
    sheet_url: &str,
    headless: bool,
) -> Result<(), String> {
    let safe_cdp = validate_cdp_url(cdp_url).ok_or_else(|| "cdpUrl không hợp lệ".to_string())?;
    if cdp_http_get_targets(&safe_cdp, 1500).await.is_ok() {
        return Ok(());
    }
    let port = url::Url::parse(&safe_cdp)
        .ok()
        .and_then(|u| u.port())
        .unwrap_or(9223);
    let exe = detect_default_chrome_executable()
        .ok_or_else(|| "Không tìm thấy trình duyệt Chrome/Chromium trên máy chủ.".to_string())?;
    let _ = fs::create_dir_all(profile_dir);
    cleanup_stale_chrome_locks(profile_dir);

    let args = build_chrome_launch_args(port, profile_dir, sheet_url, headless);

    let mut cmd = Command::new(&exe);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if cfg!(target_os = "linux") && !display.trim().is_empty() {
        cmd.env("DISPLAY", display.trim());
    }
    cmd.spawn()
        .map_err(|e| format!("Không khởi chạy được Chromium ({}): {}", exe.display(), e))?;

    for _ in 0..30 {
        sleep(Duration::from_millis(500)).await;
        if cdp_http_get_targets(&safe_cdp, 1500).await.is_ok() {
            return Ok(());
        }
    }
    Err(format!("Chrome đã chạy nhưng cổng CDP {} không phản hồi sau 15 giây.", safe_cdp))
}

// ===========================================================================
// WebSocket CDP Client thuần Rust
// ===========================================================================

pub struct CdpClient {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next_id: u64,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self, String> {
        let (ws, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| format!("Không kết nối được WebSocket CDP {}: {}", ws_url, e))?;
        Ok(Self { ws, next_id: 1 })
    }

    pub async fn send(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = serde_json::json!({
            "id": id,
            "method": method,
            "params": params
        });
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| format!("Lỗi gửi CDP {}: {}", method, e))?;

        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let next_msg = tokio::time::timeout(remaining, self.ws.next())
                .await
                .map_err(|_| format!("Timeout chờ phản hồi CDP {}", method))?;
            let Some(Ok(msg)) = next_msg else {
                return Err(format!("Kết nối CDP đóng đột ngột khi gọi {}", method));
            };
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("Lỗi CDP {}: {}", method, err));
                        }
                        return Ok(val.get("result").cloned().unwrap_or(serde_json::Value::Null));
                    }
                }
            }
        }
        Err(format!("Timeout phản hồi CDP {}", method))
    }

    pub async fn evaluate(&mut self, expression: &str) -> Result<serde_json::Value, String> {
        let res = self
            .send(
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(format!("JS exception trên Sheet: {}", exc));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    pub async fn click_point(&mut self, x: f64, y: f64) -> Result<(), String> {
        self.send(
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }),
        )
        .await?;
        self.send(
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
        )
        .await?;
        self.send(
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
        )
        .await?;
        Ok(())
    }

    pub async fn press_key(
        &mut self,
        key: &str,
        code: &str,
        key_code: u32,
        modifiers: u32,
        text: Option<&str>,
    ) -> Result<(), String> {
        let mut down = serde_json::json!({
            "type": "keyDown",
            "key": key,
            "code": code,
            "windowsVirtualKeyCode": key_code,
            "nativeVirtualKeyCode": key_code,
            "modifiers": modifiers
        });
        if let Some(t) = text {
            down["text"] = serde_json::Value::String(t.to_string());
        }
        self.send("Input.dispatchKeyEvent", down).await?;
        self.send(
            "Input.dispatchKeyEvent",
            serde_json::json!({
                "type": "keyUp",
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": key_code,
                "nativeVirtualKeyCode": key_code,
                "modifiers": modifiers
            }),
        )
        .await?;
        Ok(())
    }
}

pub async fn get_chrome_cookies_header(cdp_url: &str) -> Result<String, String> {
    let targets = cdp_http_get_targets(cdp_url, 2500).await?;
    let page = targets
        .iter()
        .find(|t| t.target_type == "page" && !t.web_socket_debugger_url.is_empty())
        .ok_or_else(|| "Không tìm thấy tab trang nào trong Chrome CDP.".to_string())?;
    let mut cdp = CdpClient::connect(&page.web_socket_debugger_url).await?;
    let res = cdp
        .send(
            "Network.getCookies",
            serde_json::json!({ "urls": ["https://docs.google.com", "https://drive.google.com"] }),
        )
        .await?;
    let cookies = res
        .get("cookies")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut map: HashMap<String, String> = HashMap::new();
    for c in cookies {
        if let (Some(n), Some(v)) = (
            c.get("name").and_then(|x| x.as_str()),
            c.get("value").and_then(|x| x.as_str()),
        ) {
            if !n.contains('\r') && !n.contains('\n') && !v.contains('\r') && !v.contains('\n') {
                map.insert(n.to_string(), v.to_string());
            }
        }
    }
    Ok(map
        .into_iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("; "))
}

/// Tải trực tiếp file `.xlsx` của Google Sheets kèm cookie từ Chrome (chặn redirect ra ngoài host Google).
pub async fn download_shared_workbook(
    sheet_id: &str,
    cookie_header: &str,
) -> Result<Vec<u8>, String> {
    let mut current_url = format!(
        "https://docs.google.com/spreadsheets/d/{}/export?format=xlsx",
        sheet_id
    );
    let client = build_strict_https_client();
    // Dùng client không tự follow redirect để xác thực từng hop host Google
    let no_redir = reqwest::Client::builder()
        .use_preconfigured_tls({
            let provider = std::sync::Arc::new(rustls_rustcrypto::provider());
            let mut root_store = rustls::RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(root_store)
                .with_no_client_auth()
        })
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap_or(client);

    for _hop in 0..6 {
        let u = url::Url::parse(&current_url)
            .map_err(|e| format!("URL tải Sheet không hợp lệ: {}", e))?;
        if u.scheme() != "https" {
            return Err("Từ chối tải Google Sheet qua giao thức không phải HTTPS.".into());
        }
        let host = u.host_str().unwrap_or("");
        if !is_allowed_google_download_host(host) {
            return Err(format!("Từ chối chuyển hướng tới host lạ: {}", host));
        }

        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36"),
        );
        if !cookie_header.is_empty() {
            if let Ok(v) = HeaderValue::from_str(cookie_header) {
                headers.insert(COOKIE, v);
            }
        }

        let resp = no_redir
            .get(&current_url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("Lỗi tải .xlsx từ Google Sheets: {}", e))?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "Thiếu Location khi redirect Google Sheets".to_string())?;
            if loc.contains("accounts.google.com") {
                return Err("Phiên Google trên Chrome đã hết hạn (cần đăng nhập lại Google).".into());
            }
            current_url = u
                .join(loc)
                .map_err(|e| e.to_string())?
                .to_string();
            continue;
        }
        if status != 200 {
            return Err(format!("Google Sheets trả về HTTP {} khi xuất .xlsx", status));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc dữ liệu .xlsx: {}", e))?;
        if bytes.len() < 4 || &bytes[0..2] != b"PK" {
            return Err("Google Sheets không trả về file .xlsx hợp lệ (có thể chưa đăng nhập Google hoặc chưa có quyền xem).".into());
        }
        return Ok(bytes.to_vec());
    }
    Err("Quá nhiều lượt redirect khi tải Google Sheets .xlsx".into())
}

// ===========================================================================
// Các thao tác giao diện Google Sheets qua CDP
// ===========================================================================

pub async fn open_or_attach_sheet_cdp(
    cdp_url: &str,
    profile_dir: &Path,
    display: &str,
    sheet_url: &str,
    sheet_id: &str,
    headless: bool,
) -> Result<CdpClient, String> {
    launch_managed_chrome(cdp_url, profile_dir, display, sheet_url, headless).await?;
    let targets = cdp_http_get_targets(cdp_url, 2500).await?;

    let target = targets
        .iter()
        .find(|t| t.target_type == "page" && t.url.contains(sheet_id) && !t.web_socket_debugger_url.is_empty())
        .or_else(|| {
            targets
                .iter()
                .find(|t| t.target_type == "page" && !t.web_socket_debugger_url.is_empty())
        })
        .ok_or_else(|| "Không tìm thấy tab trang Chrome khả dụng.".to_string())?;

    let mut cdp = CdpClient::connect(&target.web_socket_debugger_url).await?;
    let _ = cdp.send("Page.enable", serde_json::json!({})).await;
    let _ = cdp.send("Runtime.enable", serde_json::json!({})).await;

    if !target.url.contains(sheet_id) {
        cdp.send("Page.navigate", serde_json::json!({ "url": sheet_url }))
            .await?;
        sleep(Duration::from_millis(1200)).await;
    }

    wait_until_sheet_editor_ready(&mut cdp, sheet_id, 45).await?;
    Ok(cdp)
}

pub async fn wait_until_sheet_editor_ready(
    cdp: &mut CdpClient,
    sheet_id: &str,
    max_wait_sec: u64,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(max_wait_sec);
    while Instant::now() < deadline {
        if let Ok(val) = cdp
            .evaluate(
                "(() => ({ url: location.href, hasNameBox: Boolean(document.querySelector('#t-name-box')), hasGrid: Boolean(document.querySelector('#docs-editor')) }))()",
            )
            .await
        {
            let url = val.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if url.contains("accounts.google.com") {
                return Err("Chrome đang ở màn hình đăng nhập Google — hãy đăng nhập tài khoản Google trước.".into());
            }
            let has_name_box = val.get("hasNameBox").and_then(|v| v.as_bool()).unwrap_or(false);
            let has_grid = val.get("hasGrid").and_then(|v| v.as_bool()).unwrap_or(false);
            if url.contains(sheet_id) && has_name_box && has_grid {
                sleep(Duration::from_millis(450)).await;
                return Ok(());
            }
        }
        sleep(Duration::from_millis(500)).await;
    }
    Err("Hết thời gian chờ Google Sheet mở trình soạn thảo.".into())
}

pub async fn wait_until_sheet_saved(cdp: &mut CdpClient, max_wait_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
    while Instant::now() < deadline {
        if let Ok(val) = cdp
            .evaluate("String(document.querySelector('.docs-title-save-label')?.innerText || '').trim().toLowerCase()")
            .await
        {
            let s = val.as_str().unwrap_or("");
            if s.contains("đã lưu") || s.contains("saved") {
                return;
            }
        }
        sleep(Duration::from_millis(250)).await;
    }
}

pub async fn dismiss_sheet_modal_dialog(cdp: &mut CdpClient) -> bool {
    let Ok(val) = cdp
        .evaluate(
            "(() => { const dlg = document.querySelector('.modal-dialog:not([style*=\"display: none\"])'); if (!dlg) return null; const btn = dlg.querySelector('button[name=\"ok\"], .goog-buttonset-default, button'); if (!btn) return null; const r = btn.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2 } : null; })()",
        )
        .await
    else {
        return false;
    };
    if let (Some(x), Some(y)) = (
        val.get("x").and_then(|v| v.as_f64()),
        val.get("y").and_then(|v| v.as_f64()),
    ) {
        let _ = cdp.click_point(x, y).await;
        sleep(Duration::from_millis(200)).await;
        return true;
    }
    false
}

pub async fn activate_sheet_tab(cdp: &mut CdpClient, target_sheet_name: &str) -> Result<(), String> {
    let wanted = target_sheet_name.trim();
    if wanted.is_empty() {
        return Ok(());
    }
    let expr = format!(
        r#"(() => {{
            const wanted = {}.toLowerCase();
            const tabs = [...document.querySelectorAll('.docs-sheet-tab')];
            const hit = tabs.find((t) => (t.querySelector('.docs-sheet-tab-name')?.innerText || '').trim().toLowerCase() === wanted);
            if (!hit) return null;
            const active = hit.classList.contains('docs-sheet-active-tab');
            hit.scrollIntoView({{ inline: 'center', block: 'nearest' }});
            const r = hit.getBoundingClientRect();
            return {{ active, x: r.left + r.width / 2, y: r.top + r.height / 2 }};
        }})()"#,
        serde_json::to_string(wanted).unwrap()
    );
    for _ in 0..3 {
        if let Ok(val) = cdp.evaluate(&expr).await {
            if val.get("active").and_then(|v| v.as_bool()) == Some(true) {
                return Ok(());
            }
            if let (Some(x), Some(y)) = (
                val.get("x").and_then(|v| v.as_f64()),
                val.get("y").and_then(|v| v.as_f64()),
            ) {
                cdp.click_point(x, y).await?;
                sleep(Duration::from_millis(650)).await;
                return Ok(());
            }
        }
        sleep(Duration::from_millis(350)).await;
    }
    Err(format!("Không chuyển được sang tab '{}' trên Google Sheet.", wanted))
}

pub async fn select_cell_or_range(cdp: &mut CdpClient, address: &str) -> Result<(), String> {
    let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
    sleep(Duration::from_millis(30)).await;

    let box_val = cdp
        .evaluate(
            "(() => { const el = document.querySelector('#t-name-box'); if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()",
        )
        .await?;
    let (Some(x), Some(y)) = (
        box_val.get("x").and_then(|v| v.as_f64()),
        box_val.get("y").and_then(|v| v.as_f64()),
    ) else {
        return Err("Không tìm thấy ô địa chỉ #t-name-box trên Google Sheet.".into());
    };

    cdp.click_point(x, y).await?;
    sleep(Duration::from_millis(35)).await;
    cdp.press_key("a", "KeyA", 65, 2, None).await?;
    sleep(Duration::from_millis(25)).await;
    cdp.send("Input.insertText", serde_json::json!({ "text": address }))
        .await?;
    sleep(Duration::from_millis(30)).await;
    cdp.press_key("Enter", "Enter", 13, 0, Some("\r")).await?;
    sleep(Duration::from_millis(90)).await;
    Ok(())
}

pub async fn goto_cell_and_paste_tsv(
    cdp: &mut CdpClient,
    cell_address: &str,
    tsv_text: &str,
) -> Result<(), String> {
    select_cell_or_range(cdp, cell_address).await?;
    if tsv_text.is_empty() {
        return Ok(());
    }
    let expr = format!(
        r#"(() => {{
            const tsv = {};
            const frame = document.querySelector('iframe.docs-texteventtarget-iframe');
            let win = window;
            let target = null;
            if (frame) {{
                try {{
                    if (frame.contentDocument) {{
                        win = frame.contentWindow;
                        target = frame.contentDocument.querySelector('[contenteditable="true"]')
                            || frame.contentDocument.activeElement
                            || frame.contentDocument.body;
                    }}
                }} catch {{}}
            }}
            if (!target) {{
                target = document.activeElement
                    || document.querySelector('#waffle-rich-text-editor')
                    || document.querySelector('.cell-input');
            }}
            if (!target) return {{ ok: false, reason: 'no_target' }};
            const dt = new win.DataTransfer();
            dt.setData('text/plain', tsv);
            const ev = new win.ClipboardEvent('paste', {{ clipboardData: dt, bubbles: true, cancelable: true }});
            target.dispatchEvent(ev);
            return {{ ok: true }};
        }})()"#,
        serde_json::to_string(tsv_text).unwrap()
    );
    let res = cdp.evaluate(&expr).await?;
    if res.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!("Không dán được dữ liệu tại ô {}.", cell_address));
    }
    let wait_ms = if tsv_text.len() > 50_000 {
        2500
    } else if tsv_text.len() > 15_000 {
        1500
    } else if tsv_text.len() > 500 {
        550
    } else {
        130
    };
    sleep(Duration::from_millis(wait_ms)).await;
    Ok(())
}

pub async fn paste_table_chunked(
    cdp: &mut CdpClient,
    table_rows: &[Vec<String>],
    start_row1_based: usize,
) -> Result<(), String> {
    if table_rows.is_empty() {
        return Ok(());
    }
    if table_rows.len() <= 500 {
        goto_cell_and_paste_tsv(cdp, &format!("A{}", start_row1_based), &to_tsv(table_rows)).await?;
        return Ok(());
    }
    let chunk_size = 450usize;
    let step = chunk_size - 1;
    let mut start = 0usize;
    while start < table_rows.len() {
        let end = (start + chunk_size).min(table_rows.len());
        let chunk = &table_rows[start..end];
        let target_row = start_row1_based + start;
        let addr = format!("A{}", target_row);
        let mut pasted = false;
        for _ in 0..3 {
            goto_cell_and_paste_tsv(cdp, &addr, &to_tsv(chunk)).await?;
            if !dismiss_sheet_modal_dialog(cdp).await {
                pasted = true;
                break;
            }
            sleep(Duration::from_millis(700)).await;
        }
        if !pasted {
            return Err(format!("Không dán được cụm dữ liệu tại {}.", addr));
        }
        sleep(Duration::from_millis(if target_row >= 800 { 700 } else { 400 })).await;
        start += step;
    }
    Ok(())
}

pub async fn apply_row_fill_color(
    cdp: &mut CdpClient,
    range_address: &str,
    target_rgb: &str,
) -> bool {
    if select_cell_or_range(cdp, range_address).await.is_err() {
        return false;
    }
    let Ok(btn) = cdp
        .evaluate("(() => { const el = document.querySelector('#t-cell-color'); if (!el) return null; const r = el.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2 } : null; })()")
        .await
    else {
        return false;
    };
    let (Some(bx), Some(by)) = (
        btn.get("x").and_then(|v| v.as_f64()),
        btn.get("y").and_then(|v| v.as_f64()),
    ) else {
        return false;
    };
    if cdp.click_point(bx, by).await.is_err() {
        return false;
    }

    let want_reset = target_rgb.is_empty() || target_rgb == CLEAR_ROW_FILL_RGB;
    let expr = format!(
        r#"(() => {{
            if ({}) {{
                const el = document.querySelector('.goog-menuitem.colormenuitems-no-color')
                    || [...document.querySelectorAll('.goog-menuitem')].find((e) => {{
                        const r = e.getBoundingClientRect();
                        if (r.width <= 0) return false;
                        const t = (e.innerText || '').trim().toLowerCase();
                        return t === 'đặt lại' || t === 'reset';
                    }});
                if (el) {{
                    const r = el.getBoundingClientRect();
                    if (r.width > 0) return {{ x: r.left + r.width/2, y: r.top + r.height/2 }};
                }}
            }}
            const wanted = {};
            for (const cell of document.querySelectorAll('.docs-material-colorpalette-cell')) {{
                const r = cell.getBoundingClientRect();
                if (r.width <= 0) continue;
                const inner = cell.querySelector('.docs-material-colorpalette-colorswatch') || cell;
                if (getComputedStyle(inner).backgroundColor === wanted) {{
                    return {{ x: r.left + r.width/2, y: r.top + r.height/2 }};
                }}
            }}
            return null;
        }})()"#,
        want_reset,
        serde_json::to_string(target_rgb).unwrap()
    );

    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        sleep(Duration::from_millis(65)).await;
        if let Ok(pt) = cdp.evaluate(&expr).await {
            if let (Some(px), Some(py)) = (
                pt.get("x").and_then(|v| v.as_f64()),
                pt.get("y").and_then(|v| v.as_f64()),
            ) {
                let _ = cdp.click_point(px, py).await;
                sleep(Duration::from_millis(120)).await;
                return true;
            }
        }
    }
    let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
    false
}

pub async fn apply_integer_thousands_format(cdp: &mut CdpClient, range_address: &str) -> bool {
    if select_cell_or_range(cdp, range_address).await.is_err() {
        return false;
    }
    let Ok(btn) = cdp
        .evaluate("(() => { const el = document.querySelector('#t-num-fmt-other'); if (!el) return null; const r = el.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2 } : null; })()")
        .await
    else {
        return false;
    };
    let (Some(bx), Some(by)) = (
        btn.get("x").and_then(|v| v.as_f64()),
        btn.get("y").and_then(|v| v.as_f64()),
    ) else {
        return false;
    };
    let _ = cdp.click_point(bx, by).await;
    sleep(Duration::from_millis(260)).await;

    let Ok(item) = cdp
        .evaluate("(() => { for (const el of document.querySelectorAll('.goog-menuitem')) { const r = el.getBoundingClientRect(); if (r.width <= 0) continue; const txt = (el.innerText || '').replace(/\\s+/g, ' ').trim(); if (txt.includes('1.000,12') || txt.includes('1,000.12')) return { x: r.left + r.width/2, y: r.top + r.height/2 }; } return null; })()")
        .await
    else {
        let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
        return false;
    };
    let (Some(ix), Some(iy)) = (
        item.get("x").and_then(|v| v.as_f64()),
        item.get("y").and_then(|v| v.as_f64()),
    ) else {
        let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
        return false;
    };
    let _ = cdp.click_point(ix, iy).await;
    sleep(Duration::from_millis(480)).await;

    for _ in 0..2 {
        if let Ok(dec) = cdp
            .evaluate("(() => { const el = document.querySelector('#t-num-fmt-decimal-decrease'); if (!el) return null; const r = el.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2, disabled: el.getAttribute('aria-disabled') === 'true' } : null; })()")
            .await
        {
            if dec.get("disabled").and_then(|v| v.as_bool()) != Some(true) {
                if let (Some(dx), Some(dy)) = (
                    dec.get("x").and_then(|v| v.as_f64()),
                    dec.get("y").and_then(|v| v.as_f64()),
                ) {
                    let _ = cdp.click_point(dx, dy).await;
                    sleep(Duration::from_millis(180)).await;
                }
            }
        }
    }
    true
}

pub async fn insert_sheet_rows_above(
    cdp: &mut CdpClient,
    anchor_row1_based: usize,
    count: usize,
    current_max_sheet_row: usize,
) -> Result<usize, String> {
    let mut remaining = count;
    let mut max_row = current_max_sheet_row.max(anchor_row1_based);
    while remaining > 0 {
        let max_sel = (max_row.saturating_sub(anchor_row1_based) + 1).max(1);
        let step = remaining.min(max_sel).min(200);
        let range_addr = if step == 1 {
            format!("A{}", anchor_row1_based)
        } else {
            format!("A{}:A{}", anchor_row1_based, anchor_row1_based + step - 1)
        };
        select_cell_or_range(cdp, &range_addr).await?;
        sleep(Duration::from_millis(120)).await;

        let ins = cdp
            .evaluate("(() => { const el = document.querySelector('#docs-insert-menu'); if (!el) return null; const r = el.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2 } : null; })()")
            .await?;
        let (Some(ix), Some(iy)) = (
            ins.get("x").and_then(|v| v.as_f64()),
            ins.get("y").and_then(|v| v.as_f64()),
        ) else {
            return Err("Không tìm thấy menu Chèn (#docs-insert-menu).".into());
        };
        cdp.click_point(ix, iy).await?;
        sleep(Duration::from_millis(220)).await;

        let rows_pt = cdp
            .evaluate("(() => { const el = [...document.querySelectorAll('.goog-menuitem')].find((e) => { const r = e.getBoundingClientRect(); if (r.width <= 0) return false; const f = (e.innerText || '').split('\\n')[0].trim(); return /^(hàng|rows?)$/i.test(f); }); if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()")
            .await?;
        let (Some(rx), Some(ry)) = (
            rows_pt.get("x").and_then(|v| v.as_f64()),
            rows_pt.get("y").and_then(|v| v.as_f64()),
        ) else {
            let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
            return Err(format!("Không mở được mục Chèn -> Hàng tại dòng {}.", anchor_row1_based));
        };
        cdp.send(
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mouseMoved", "x": rx, "y": ry }),
        )
        .await?;
        sleep(Duration::from_millis(240)).await;

        let above_pt = cdp
            .evaluate("(() => { const el = [...document.querySelectorAll('.goog-menuitem')].find((e) => { const r = e.getBoundingClientRect(); if (r.width <= 0 || e.getAttribute('aria-disabled') === 'true') return false; const txt = (e.innerText || '').replace(/\\s+/g, ' ').trim(); return /^(chèn\\s+\\d+\\s+hàng\\s+(lên\\s+trên|ở\\s+trên)|insert\\s+\\d+\\s+rows?\\s+above)$/i.test(txt); }); if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()")
            .await?;
        let (Some(ax), Some(ay)) = (
            above_pt.get("x").and_then(|v| v.as_f64()),
            above_pt.get("y").and_then(|v| v.as_f64()),
        ) else {
            let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
            return Err(format!("Không tìm thấy tùy chọn Chèn {} hàng lên trên.", step));
        };
        cdp.click_point(ax, ay).await?;
        sleep(Duration::from_millis(if step > 20 { 900 } else { 450 })).await;
        dismiss_sheet_modal_dialog(cdp).await;
        remaining -= step;
        max_row += step;
    }
    Ok(max_row)
}

pub async fn ensure_frozen_header_rows(cdp: &mut CdpClient, row_count: usize) {
    let min_top_px = (19 + row_count * 16) as f64;
    let check = cdp
        .evaluate("(() => { const h = document.querySelector('.freezebar-horizontal-handle'); if (!h) return 0; const m = String(h.getAttribute('style') || '').match(/(?:^|;)\\s*top:\\s*([\\d.]+)px/i); return m ? Number(m[1]) : 0; })()")
        .await
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if check >= min_top_px {
        return;
    }
    let _ = select_cell_or_range(cdp, &format!("A{}", row_count)).await;
    sleep(Duration::from_millis(120)).await;
    if let Ok(vb) = cdp
        .evaluate("(() => { const el = document.querySelector('#docs-view-menu'); if (!el) return null; const r = el.getBoundingClientRect(); return r.width > 0 ? { x: r.left + r.width/2, y: r.top + r.height/2 } : null; })()")
        .await
    {
        if let (Some(vx), Some(vy)) = (vb.get("x").and_then(|v| v.as_f64()), vb.get("y").and_then(|v| v.as_f64())) {
            let _ = cdp.click_point(vx, vy).await;
            sleep(Duration::from_millis(200)).await;
            if let Ok(fp) = cdp
                .evaluate("(() => { const el = [...document.querySelectorAll('.goog-menuitem')].find((e) => { const r = e.getBoundingClientRect(); if (r.width <= 0) return false; const f = (e.innerText || '').split('\\n')[0].trim(); return /^(cố định|freeze)/i.test(f); }); if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()")
                .await
            {
                if let (Some(fx), Some(fy)) = (fp.get("x").and_then(|v| v.as_f64()), fp.get("y").and_then(|v| v.as_f64())) {
                    let _ = cdp.send("Input.dispatchMouseEvent", serde_json::json!({ "type": "mouseMoved", "x": fx, "y": fy })).await;
                    sleep(Duration::from_millis(220)).await;
                    let opt_expr = format!(
                        "(() => {{ const re = new RegExp('^(?:{0}\\\\s*(?:hàng|rows?)|tối\\\\s*đa\\\\s*hàng\\\\s*{0}|up\\\\s*to\\\\s*row\\\\s*{0})$', 'i'); const el = [...document.querySelectorAll('.goog-menuitem')].find((e) => {{ const r = e.getBoundingClientRect(); if (r.width <= 0 || e.getAttribute('aria-disabled') === 'true') return false; return re.test((e.innerText || '').replace(/\\s+/g, ' ').trim()); }}); if (!el) return null; const r = el.getBoundingClientRect(); return {{ x: r.left + r.width/2, y: r.top + r.height/2 }}; }})()",
                        row_count
                    );
                    if let Ok(op) = cdp.evaluate(&opt_expr).await {
                        if let (Some(ox), Some(oy)) = (op.get("x").and_then(|v| v.as_f64()), op.get("y").and_then(|v| v.as_f64())) {
                            let _ = cdp.click_point(ox, oy).await;
                            sleep(Duration::from_millis(300)).await;
                            return;
                        }
                    }
                }
            }
            let _ = cdp.press_key("Escape", "Escape", 27, 0, None).await;
        }
    }
}

pub async fn ensure_sheet_summary_stats_block(
    cdp: &mut CdpClient,
    total_col_letter: &str,
    stats_col_idx: usize,
    has_stats_block: bool,
    clear_to_col_idx: usize,
    needs_debt_format: bool,
) -> Result<(), String> {
    let is_vi = cdp
        .evaluate("String(document.documentElement.lang || '').toLowerCase().startsWith('vi')")
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let sep = if is_vi { ";" } else { "," };
    let label_col = col_index_to_letter(stats_col_idx);
    let debt_col = col_index_to_letter(stats_col_idx + 4);

    if !has_stats_block {
        let extra = clear_to_col_idx.saturating_sub(stats_col_idx + 4);
        let pad = "\t".repeat(extra);
        let stats_tsv = format!(
            "{}\tĐã đóng\tCòn nợ\t\t{}{}\r\n{}\t=COUNTIF(INDIRECT(\"{}3:{}\"){}0)\t=COUNTIF(INDIRECT(\"{}3:{}\"){}\">0\")\t\t=SUMIF(INDIRECT(\"{}3:{}\"){}\">0\"){}",
            STATS_HEADER_TITLE,
            STATS_DEBT_HEADER,
            pad,
            STATS_ROW2_TITLE,
            total_col_letter,
            total_col_letter,
            sep,
            total_col_letter,
            total_col_letter,
            sep,
            total_col_letter,
            total_col_letter,
            sep,
            pad
        );
        goto_cell_and_paste_tsv(cdp, &format!("{}1", label_col), &stats_tsv).await?;
        sleep(Duration::from_millis(600)).await;
    }

    if !has_stats_block || needs_debt_format {
        let _ = apply_integer_thousands_format(cdp, &format!("{}2", debt_col)).await;
    }
    Ok(())
}

pub async fn apply_compact_cell_updates(
    cdp: &mut CdpClient,
    updates: &[CellUpdate],
    fallback_total_col: &str,
) -> Result<(), String> {
    let batches = build_compact_update_batches(updates, fallback_total_col);
    for vb in &batches.value_batches {
        goto_cell_and_paste_tsv(cdp, &vb.start_cell, &vb.tsv).await?;
    }
    for cb in &batches.color_batches {
        let _ = apply_row_fill_color(cdp, &cb.range_address, &cb.target_rgb).await;
    }
    Ok(())
}

pub async fn apply_book_insertions(
    cdp: &mut CdpClient,
    insert_blocks: &[InsertBlock],
    tail_rows: &[Vec<String>],
    append_start_row1: usize,
    mut max_sheet_row: usize,
) -> Result<(), String> {
    let mut inserted_total = 0usize;
    for blk in insert_blocks {
        if blk.rows.is_empty() {
            continue;
        }
        max_sheet_row =
            insert_sheet_rows_above(cdp, blk.anchor_row1_based, blk.rows.len(), max_sheet_row)
                .await?;
        paste_table_chunked(cdp, &blk.rows, blk.anchor_row1_based).await?;
        inserted_total += blk.rows.len();
    }
    if !tail_rows.is_empty() {
        paste_table_chunked(cdp, tail_rows, append_start_row1 + inserted_total).await?;
    }
    let _ = (PAID_ROW_FILL_RGB, max_sheet_row);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_download_host_allowlist_blocks_ssrf() {
        assert!(is_allowed_google_download_host("docs.google.com"));
        assert!(is_allowed_google_download_host("drive.google.com"));
        assert!(is_allowed_google_download_host("doc-04-8s-sheets.googleusercontent.com"));
        assert!(!is_allowed_google_download_host("docs.google.com.evil.example"));
        assert!(!is_allowed_google_download_host("169.254.169.254"));
        assert!(!is_allowed_google_download_host("127.0.0.1"));
    }

    #[test]
    fn chrome_launch_args_enforce_loopback_and_sanitize_url() {
        let args = build_chrome_launch_args(
            9223,
            Path::new("/tmp/chrome-prof"),
            "--gpu-launcher=id",
            true,
        );
        assert!(args.contains(&"--remote-debugging-port=9223".to_string()));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_string()));
        assert!(args.contains(&"--headless=new".to_string()));
        let sep_idx = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[sep_idx + 1], "https://docs.google.com/spreadsheets/");
    }

    #[tokio::test]
    async fn check_chrome_status_rejects_invalid_cdp_url_safely() {
        let st = check_chrome_google_status("http://169.254.169.254:80").await;
        assert!(!st.running);
        assert_eq!(st.total_tabs, 0);
    }
}

# GHI CHÚ THAY ĐỔI & HƯỚNG DẪN LÀM VIỆC (`khono-rs-source`)

**Thư mục nguồn chính thức:** `C:\Users\NamNV.dpt\Desktop\khono-rs-source`  
**Máy chủ triển khai:** Debian `10.47.17.61` (`/home/nguyennam/khono-rs`, dữ liệu chạy tại `/home/nguyennam/khono-auto-approve`)  
**Địa chỉ truy cập nội bộ:**
- Web Gạch Nợ / Đối Soát Google Sheet (`:3355`): `http://khono.local` (`khono-dashboard.service`)
- Web Duyệt Nợ Tự Động CMIS 4.0 (`:3344`): `http://duyetno.local` (`khono-approve.service`)

---

## 1. Những gì ĐÃ THÊM MỚI (Chuyển đổi hoàn toàn sang Rust)

| Tệp / Mô-đun | Vai trò & Tính năng mới |
| :--- | :--- |
| `Cargo.toml`, `.cargo/config.toml` | Dự án Rust thuần (`axum`, `tokio`, `reqwest` + `rustls-rustcrypto`, `tokio-tungstenite`, `aes-gcm`, `calamine`, `zip`, `subtle`), không phụ thuộc OpenSSL/C, biên dịch ra 2 file thực thi độc lập tối ưu (`khono-dashboard` **7.3 MB**, `khono-approve` **4.6 MB**). |
| `src/security.rs` | Mã hóa mật khẩu **AES-256-GCM** (`enc:v1:`, đọc/ghi tương thích 100% với `session.json` của bản Node.js cũ); xác thực quản trị `X-Admin-Token` so sánh hằng thời gian (`subtle::ConstantTimeEq`); bộ chống brute-force đăng nhập (5 lần sai / 5 phút → khóa 15 phút, giới hạn tối đa 1.000 IP trong RAM); đọc đúng IP LAN thật qua Apache Reverse Proxy (`X-Forwarded-For` phần tử phải cùng khi kết nối từ loopback `127.0.0.1`). |
| `src/khono_guard.rs` | Giải mã hạn JWT `exp` trên RAM; hợp nhất cookie tự động có lọc ký tự CR/LF chống header injection; phân biệt `HTTP 500` bọc `401 Unauthorized` với trang chặn `HTTP 403` HTML của Barracuda WAF; khóa gộp đăng nhập `Single-Flight`; tự giảm luồng thích nghi (`12 → 8 → 4 → 2 → 1`) và cooldown `30s → 180s`. |
| `src/state_customers.rs` | Nhận diện nhóm **Khách hàng Nhà nước / Giải ngân qua Kho bạc** (`STATE_ONLY`) theo từ khóa, mã bổ sung và mã loại trừ; tính chữ ký nợ SHA-256 ổn định để tự đánh thức ngay khi phát sinh biến động. |
| `src/http_helpers.rs` | Chính sách CORS `same-origin` mặc định (cho phép `X-Admin-Token`), chặn CSRF (`403`) cho `POST`/`PUT`/`DELETE` cross-site, gắn đủ header bảo mật (`X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy`, `COOP`, `CSP`), phục vụ file tĩnh có chuẩn hóa đường dẫn thực (`canonicalize`) chặn Path Traversal & Symlink. |
| `src/state.rs` | Quản lý cấu hình `gsheet-direct-config.json` & `session.json` (ghi nguyên tử `.tmp` + `rename`, phân quyền `chmod 600`), kiểm duyệt nghiêm `validate_cdp_url` (chặn SSRF/tràn cổng) và `normalize_google_sheet_url` (chặn flag/scheme injection), tự tính giới hạn phiên Chrome theo RAM Linux (`/proc/meminfo`). |
| `src/khono_client.rs` | Client HTTPS thuần Rust tới `https://khono.npc.com.vn` luôn bật xác thực chứng chỉ số TLS chặt chẽ (`webpki-roots`), tải danh bạ xã, công nợ lùi 12 tháng (UTC+7) và hóa đơn đã nộp qua NH/TCTG. |
| `src/xlsx_reconcile.rs` | Đọc file `.xlsx` và phân tích trực tiếp XML biểu đồ + màu nền ô; chống Formula/CSV Injection (`/^\s*[=+\-@]/`); gom nhóm & sắp xếp theo Mã Sổ GCS / Số Cột; chèn dòng mới đúng nhóm sổ (`plan_book_insertions`); khóa chống gạch nhầm sau quyết toán (`SETTLED_GUARD` + đối soát bù `RECONCILED_SETTLED_TCTH` kèm `backups/`); bố cục khối thống kê `O1:S2` tránh đè ghi chú; gom dải ô liên tiếp dán TSV. |
| `src/cdp_chrome.rs` | Client Chrome DevTools Protocol qua WebSocket thuần Rust; ép Chromium chỉ mở cổng debug trên loopback (`--remote-debugging-address=127.0.0.1`); quản lý `Xvfb`; tải `.xlsx` chặn redirect ra ngoài host Google; dán TSV trực tiếp qua `ClipboardEvent`, tô màu xanh hàng đã nộp, cố định 2 dòng đầu, chèn dòng và dựng bảng thống kê `O1:S2` + định dạng số nguyên. |
| `src/sync_service.rs` | Bộ điều phối đồng bộ **2 pha**: Pha 1 gọi API song song + tính delta trên RAM + tự dừng xã nợ = 0 (`ZERO_DEBT`, tự bật lại khi có nợ mới) + giãn chu kỳ xã chỉ còn KH Kho bạc (`STATE_ONLY`); Pha 2 chạy Pool 1..6 phiên Chromium với khóa theo tab và ghi nhớ tab quen. |
| `src/dashboard_server.rs` & `src/bin/khono_dashboard.rs` | Máy chủ HTTP Axum cổng `:3355` giữ nguyên 100% hợp đồng REST API `/api/health`, `/api/dashboard/*` và phục vụ giao diện gọn mới tại `frontend/`. |
| `src/approve_server.rs` & `src/bin/khono_approve.rs` | Máy chủ HTTP Axum cổng `:3344` phục vụ `public/`: quét lô Ngân hàng/TCTG, xem hóa đơn chi tiết, gửi duyệt CMIS 4.0 theo gói 250 hóa đơn (`/data/cmisapi/checkHoaDon`), Auto-Pilot và lịch sử duyệt `approval-history.json`. |
| `tests/security_and_api.rs` | Bộ kiểm thử tích hợp bảo mật & nghiệp vụ Rust (**19/19 pass** gồm unit + integration test). |

---

## 2. Những gì ĐÃ SỬA & CẢI TIẾN so với bản Node.js trước đó

1. **Vá triệt để các lỗi & điểm hở bảo mật từ đợt rà quét:**
   - Sửa lỗi TDZ biến `pathname` trước khi ghi log `[AUDIT]` trên nhánh `:3344` (vốn làm lỗi `POST`/`PUT`/`DELETE` ở bản JS cũ).
   - Bổ sung `X-Admin-Token` vào header `Access-Control-Allow-Headers` của CORS preflight.
   - Sửa thứ tự gộp `headers` trong `frontend/js/api.js` để không bị ghi đè mất `X-Admin-Token`.
   - Vá lỗ hổng bypass Formula Injection có ký tự xuống dòng/khoảng trắng đầu dòng (`/^\s*[=+\-@]/`).
   - Lọc CR/LF trong `Set-Cookie` và tên file tải xuống; gắn mã toàn vẹn SRI `sha384` khớp 100% cho CDN trên `public/index.html`.
   - Gỡ bỏ hoàn toàn `KHONO_TLS_INSECURE` và tài khoản mặc định hardcode `npc\SaoVT`.
2. **Bật mã hóa mật khẩu `KHONO_SECRET_KEY` chạy ngầm trên Debian `10.47.17.61`:**
   - Khóa lưu riêng tại `/home/nguyennam/.config/khono-secrets.env` (`chmod 600`), mật khẩu trong `session.json` đã mã hóa dạng `enc:v1:...` (người dùng trên LAN không phải nhập thêm mã gì; `ADMIN_TOKEN` để sẵn dạng comment, cần khóa quyền bấm nút thì chỉ việc bỏ dấu `#`).
3. **Khởi tạo `rustls` crypto provider mặc định (`install_default_tls_provider`):**
   - Khắc phục lỗi panic `No provider set` khi gọi HTTP cục bộ tới Chrome CDP (`127.0.0.1:9223`).
4. **Giảm ~8 lần bộ nhớ RAM cho phần Backend trên Debian:**
   - `khono-dashboard`: còn **~10.4 MB RAM** (thay vì ~90 MB ở Node.js).
   - `khono-approve`: còn **~10.0 MB RAM** (thay vì ~80 MB ở Node.js).
   - Toàn bộ bản Node.js cũ vẫn giữ nguyên dự phòng tại `/home/nguyennam/khono-auto-approve` và `~/.config/systemd/user/*.nodejs-bak`.
5. **Làm gọn UX/UI & tên miền nội bộ:**
   - Gắn IP tĩnh `10.47.17.61/24` trên Debian, cài Apache2 Reverse Proxy cổng `80` + mDNS để truy cập bằng `http://khono.local` và `http://duyetno.local`.
   - Thiết kế lại giao diện `frontend/` gọn gàng, sạch sẽ.

---

## 3. Lệnh kiểm thử & triển khai trên Debian `10.47.17.61`

```bash
# Chạy toàn bộ kiểm thử Rust (trên Debian)
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd ~/khono-rs
cargo test

# Biên dịch lại bản tối ưu release sau khi chỉnh sửa code
cargo build --release

# Khởi động lại 2 dịch vụ
systemctl --user restart khono-dashboard.service khono-approve.service
systemctl --user status khono-dashboard.service khono-approve.service
```

> **Ghi chú quy trình:** Từ ngày **15/12/2026**, mọi chỉnh sửa mã nguồn Web Gạch Nợ & Duyệt Nợ đều thực hiện trực tiếp từ thư mục này (`C:\Users\NamNV.dpt\Desktop\khono-rs-source`) rồi đồng bộ lên `/home/nguyennam/khono-rs` trên Debian để biên dịch và kiểm thử.

---

## 4. Cập nhật ngày 15/12/2026 (Xử lý các đề xuất từ `GHI-CHU-KIEM-THU.md`)

- **Cố định linker `cc` & cài `clippy`/`rustfmt` trên Debian `10.47.17.61`:**
  - Ghi `~/.cargo/config.toml` trỏ `linker = "/home/nguyennam/.local/bin/cc"` và bổ sung `$HOME/.local/bin` vào `~/.cargo/env`, `~/.bashrc`, `~/.profile` để chạy trực tiếp `source ~/.cargo/env && cargo test --release --locked` không còn lỗi `linker cc not found`.
  - Cài thêm `clippy` (`0.1.100`) và `rustfmt` (user-space, không cần `sudo`).
- **Siết quyền tệp dữ liệu `0600`:**
  - Cập nhật `src/state.rs`, `src/approve_server.rs`, `src/xlsx_reconcile.rs` tự động đặt quyền `0600` khi ghi `session.json`, `gsheet-direct-config.json`, `approval-history.json`, `autopilot-config.json` và các file trong `backups/`; đồng thời đã `chmod 600` toàn bộ các tệp đang chạy trên Debian.
- **Mở rộng bộ kiểm thử lên 30/30 pass (`25 unit + 5 integration`):**
  - Bổ sung test cho `src/khono_client.rs`, `src/cdp_chrome.rs` (allowlist tải Google Sheets + cờ `--remote-debugging-address=127.0.0.1` + chống flag injection), `src/sync_service.rs` (chuyển trạng thái `ZERO_DEBT`, `STATE_ONLY`, `SETTLED_GUARD`, WAF cooldown) và `tests/security_and_api.rs` (`X-Admin-Token` 401/200/Bearer, chặn symlink escape, kiểm chứng quyền `0600`).
  - Đã kiểm chứng trên Debian: `cargo test --locked` (**30/30 pass**), `cargo test --release --locked` (**30/30 pass**), `cargo clippy --all-targets --locked` (0 lỗi), `cargo build --release --locked` (thành công).

# GHI CHÚ KIỂM THỬ TOÀN BỘ MÃ NGUỒN (`khono-rs-source`)

**Ngày kiểm thử:** 15/12/2026, khoảng 14:00 (giờ Việt Nam)  
**Phạm vi:** toàn bộ `src/`, `tests/`, `frontend/`, `public/`, `scripts-debian/`, `Cargo.toml`, `.cargo/config.toml`  
**Môi trường kiểm thử:** thư mục Windows này đối chiếu với Debian `10.47.17.61` (`/home/nguyennam/khono-rs`, dữ liệu chạy tại `/home/nguyennam/khono-auto-approve`); Rust `rustc 1.100.1` / `cargo 1.100.1`; 2 dịch vụ đang `active (running)`.  
**Trạng thái:** Đã kiểm thử mã nguồn, type-check release, frontend/public và runtime read-only. **Không sửa mã nguồn, không khởi động lại dịch vụ.**

---

## 1. Tóm tắt nhanh

| Kết quả | Nội dung |
| :--- | :--- |
| ✅ Pass | `cargo test --locked`: **19/19 test pass** (16 unit + 3 integration), 0 fail, 0 ignored |
| ✅ Pass | `cargo check --release --all-targets --locked`: thành công |
| ✅ Pass | JS 7/7 hợp lệ; tài nguyên tĩnh đủ; SRI CDN 2/2 khớp; script shell hợp lệ |
| ✅ Pass | Runtime: 2 service active; API/static trả 200; path traversal 404; CSRF 403; proxy nội bộ 200 |
| ⚠️ Cần xử lý | **Server Debian thiếu linker `cc`/`gcc`** → chưa build lại/link lại được; `cargo test --release` lỗi `linker cc not found` |
| ⚠️ Cần xử lý | Chưa cài `clippy`/`rustfmt`; độ phủ test còn thiếu vài module; `X-Admin-Token` chưa bật trên Debian |

> **Lưu ý quan trọng:** bộ 19/19 test và `cargo build --release` hiện dùng **artifact đã build sẵn** trong `target/` (lần chạy mất 0,11s / 0,08s). Nếu sửa mã nguồn và cần build lại, bắt buộc phải cài linker C trước.

---

## 2. Kết quả kiểm thử mã nguồn

| Hạng mục | Cách kiểm thử | Kết quả |
| :--- | :--- | :--- |
| Đối chiếu mã nguồn local ↔ Debian | So SHA-256 `Cargo.toml`, `.cargo/config.toml`, 14 tệp `src/**` và `tests/security_and_api.rs` | ✅ 17/17 trùng khớp |
| Bộ test Rust (debug profile) | `cargo test --locked` trên Debian (dùng binary test đã build sẵn) | ✅ **19/19 pass** (16 unit test + 3 integration test), 0 fail, 0 ignored; doc-test 0 |
| Type-check toàn bộ target (release) | `cargo check --release --all-targets --locked` | ✅ Thành công, không lỗi |
| Build release | `cargo build --release --locked` | ⚠️ Cargo báo `Finished` (artifact đã up-to-date) nên không link lại; còn cảnh báo `linker stderr: ignoring deprecated linker optimization setting "1"` (không ảnh hưởng chức năng) |
| Chạy test ở release profile | `cargo test --release --locked` | ⚠️ Không chạy được: `error: linker cc not found` |
| Type-check toàn bộ target (debug) | `cargo check --all-targets --locked` | ⚠️ Không chạy được cùng nguyên nhân (build script `mime_guess` cần linker) |
| Cú pháp JavaScript | `node --check` cho 7 tệp `frontend/config.js`, `frontend/js/*.js`, `public/app.js`, `public/xlsx.full.min.js` | ✅ 7/7 hợp lệ |
| Tham chiếu tài nguyên tĩnh | Kiểm tra toàn bộ `href`/`src` trong `frontend/index.html` và `public/index.html` | ✅ Không thiếu tệp cục bộ |
| Mã toàn vẹn SRI (CDN) | Tải lại Font Awesome 6.5.1 và XLSX 0.18.5 từ CDN, tính SHA-384 | ✅ 2/2 khớp chính xác với thuộc tính `integrity` |
| Script shell triển khai | `bash -n scripts-debian/generate-secrets.sh` | ✅ Hợp lệ cú pháp |
| Mẫu cấu hình Nginx | `scripts-debian/nginx-https.conf.example` | ⏭️ Chưa kiểm chứng được: server không cài `nginx` (đang dùng Apache2 reverse proxy) |
| Đối chiếu bản deploy | So SHA-256 11 tệp `frontend/**` và `public/**` với `/home/nguyennam/khono-auto-approve` | ✅ 11/11 trùng khớp |

**Lệnh đã chạy trên Debian:**

```bash
cd ~/khono-rs
source ~/.cargo/env
cargo test --locked
cargo check --release --all-targets --locked
cargo build --release --locked
cargo test --release --locked
```

---

## 3. Kiểm thử runtime 2 dịch vụ (chỉ đọc, không tạo side effect)

| Kiểm thử | Kết quả |
| :--- | :--- |
| `systemctl --user is-active` | ✅ `khono-dashboard.service` và `khono-approve.service` đều `active` |
| `GET :3355/api/health` | ✅ 200, `status: "ok"`, `service: "khono-gsheet-backend-rs"` |
| `GET :3355/api/dashboard/state` | ✅ 200 (~23,9 KB): 22 job, 76 thu ngân viên, phiên Kho Nợ đang kết nối |
| `GET :3355/` và `/js/main.js` | ✅ 200, đúng `content-type`; đủ header `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy`, `COOP`, `CSP` |
| `GET :3355/../session.json` (`--path-as-is`) | ✅ 404 (chặn path traversal) |
| `OPTIONS :3355/api/dashboard/settings` (same-origin) | ✅ 204 |
| `POST :3355/api/dashboard/settings` (cross-site) | ✅ 403 (chặn CSRF) |
| `GET :3344/api/status` | ✅ 200, Kho Nợ connected, user `npc\SaoVT`, `dayN 15-12-2026`, `dayNMinus1 14-12-2026`, Auto-Pilot đang tắt |
| `GET :3344/api/job-progress` | ✅ 200 |
| `GET :3344/api/history` | ✅ 200, 500 bản ghi |
| `GET :3344/` và `/app.js` | ✅ 200, đủ header bảo mật như trên |
| `GET :3344/../session.json` | ✅ 404 |
| `POST :3344/api/autopilot` (cross-site) | ✅ 403 |
| `GET :3344/api/khong-ton-tai` | ✅ 404 |
| Reverse proxy nội bộ | ✅ `http://khono.local/` 200 (18.050 B, khớp `frontend/index.html`), `/api/health` 200; `http://duyetno.local/` 200 (70.392 B, khớp `public/index.html`), `/api/status` 200 |
| Truy cập trực tiếp IP | ✅ `10.47.17.61:3355/api/health` 200, `10.47.17.61:3344/api/status` 200 |
| Journal 24 giờ gần nhất | ✅ Không có dòng `error`/`panic`/`warn`/`fail`/`denied` |
| RSS tiến trình | `khono-dashboard` ~11 MiB, `khono-approve` ~14 MiB; `MemoryCurrent` systemd: ~21,6 MB (nhóm `xvfb-run` + dashboard) và ~8,4 MB |
| Bảo mật tệp cấu hình | ✅ `~/.config/khono-secrets.env` và `session.json` đều quyền `600`; mật khẩu phiên lưu dạng `enc:v1:` |
| Cổng CDP Chrome | Không có listener `922x` tại thời điểm test (Chrome chưa chạy) |

---

## 4. Điểm cần lưu ý / tồn tại

1. **Thiếu linker C trên Debian (`cc`/`gcc`):** không thể rebuild hoặc link test binary mới. Bộ 19/19 test vẫn pass vì dùng binary test đã build sẵn trong `target/`. Cần cài `build-essential` trước khi sửa mã và build lại; nếu không, lệnh `cargo build --release` trong `GHI-CHU-THAY-DOI.md` (mục 3) sẽ thất bại ngay khi mã nguồn thực sự thay đổi.
2. **Độ phủ test còn hạn chế:** chưa có test tự động riêng cho `khono_client.rs`, `cdp_chrome.rs`, phần điều phối chính của `sync_service.rs` (chỉ có 2 hàm phân loại được test gián tiếp), và chưa có test end-to-end luồng Chrome/Google Sheet. Nên bổ sung nếu cần kiểm thử "toàn bộ" theo nghĩa đầy đủ.
3. **Chưa cài `clippy`/`rustfmt`** trên server nên không chạy được `cargo clippy` và `cargo fmt --check`.
4. **Lớp xác thực `X-Admin-Token` đang tắt trên Debian:** trong `~/.config/khono-secrets.env` dòng `# ADMIN_TOKEN` vẫn bị comment, nên hiện chỉ còn bảo vệ CSRF cho các request đổi trạng thái. Đã xác nhận logic này hoạt động qua unit test; muốn bật thì bỏ dấu `#` theo hướng dẫn.
5. **Quyền tệp dữ liệu:** `gsheet-direct-config.json`, `approval-history.json`, `autopilot-config.json` đang `664` (nhóm/người khác đọc được). Không chứa mật khẩu nhưng có thể siết về `600` nếu muốn.
6. **Số liệu RAM:** ghi nhận thực tế RSS ~11 MiB (dashboard) / ~14 MiB (approve), vẫn thấp hơn nhiều so với bản Node.js dù chênh nhẹ so với con số ước tính ở `GHI-CHU-THAY-DOI.md` mục 2 (ý 4).

---

## 5. Đề nghị phản hồi / xử lý tiếp (gửi Gemini)

1. Xác nhận nguyên nhân môi trường Debian thiếu `cc` và thống nhất phương án cài `build-essential` (hoặc dùng toolchain khác) để `cargo build --release` / `cargo test --release` chạy được khi build lại.
2. Thống nhất bổ sung test cho các phần còn thiếu: `khono_client.rs`, `cdp_chrome.rs`, điều phối `sync_service.rs`, và luồng end-to-end Chrome/Google Sheet.
3. Có nên bật `ADMIN_TOKEN` trên Debian để kích hoạt xác thực quản trị cho các request đổi trạng thái hay tiếp tục để tắt như hiện tại?
4. Có cần siết quyền các tệp `gsheet-direct-config.json`, `approval-history.json`, `autopilot-config.json` từ `664` xuống `600` không?
5. Có cần bổ sung bộ kiểm chứng cho `scripts-debian/nginx-https.conf.example` khi chuyển từ Apache sang Nginx không?

---

**Ghi chú:** File `GHI-CHU-THAY-DOI.md` (ghi chú thay đổi & hướng dẫn chung) đã được giữ nguyên, không chứa nội dung kiểm thử này.

//! Máy chủ HTTP Axum cho Web Duyệt Nợ Tự Động CMIS 4.0 (`khono-approve`, cổng `:3344`).
//! Tương thích 100% API với `public/index.html` & `public/app.js`, đọc/ghi cùng schema
//! `session.json`, `approval-history.json`, `autopilot-config.json`.

use crate::http_helpers::{
    is_cross_site_mutation_blocked, json_response, preflight_response, serve_static_asset,
    DEFAULT_MAX_BODY_BYTES,
};
use crate::khono_client::{urlencoding_simple, KhonoClient};
use crate::security::{get_client_ip, is_authorized_admin, LoginRateLimiter};
use crate::state::format_vn_datetime_now;
use axum::{
    body::{to_bytes, Body},
    extract::{ConnectInfo, State},
    http::{Method, Request, Response, StatusCode},
    routing::any,
    Router,
};
use chrono::{Datelike, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoPilotState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_ap_interval")]
    pub interval_minutes: u32,
    #[serde(default = "default_ap_scope")]
    pub scope: String,
    #[serde(default = "default_ap_date_scope")]
    pub date_scope: String,
    #[serde(default = "default_true")]
    pub only_exact_amount: bool,
    #[serde(default)]
    pub last_run_at: Option<String>,
    #[serde(default)]
    pub last_run_summary: Option<String>,
    #[serde(default)]
    pub total_auto_approved_invoices: usize,
    #[serde(default)]
    pub total_auto_approved_amount: i64,
}

fn default_ap_interval() -> u32 {
    15
}
fn default_ap_scope() -> String {
    "ALL".into()
}
fn default_ap_date_scope() -> String {
    "N_AND_N1".into()
}
fn default_true() -> bool {
    true
}

impl Default for AutoPilotState {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 15,
            scope: "ALL".into(),
            date_scope: "N_AND_N1".into(),
            only_exact_amount: true,
            last_run_at: None,
            last_run_summary: None,
            total_auto_approved_invoices: 0,
            total_auto_approved_amount: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveJobProgress {
    pub active: bool,
    pub current_batch_name: String,
    pub current_batch_date: String,
    pub current_chunk_index: usize,
    pub total_chunks_in_batch: usize,
    pub approved_in_current_batch: usize,
    pub total_invoices_in_current_batch: usize,
    pub updated_at: Option<String>,
}

pub struct ApproveState {
    pub root_dir: PathBuf,
    pub public_dir: PathBuf,
    pub history_file: PathBuf,
    pub autopilot_file: PathBuf,
    pub khono: Arc<KhonoClient>,
    pub cors_origin: String,
    pub port: u16,
    pub login_limiter: LoginRateLimiter,
    pub auto_pilot: Mutex<AutoPilotState>,
    pub history: Mutex<Vec<serde_json::Value>>,
    pub live_progress: Mutex<LiveJobProgress>,
    pub approval_lock: AsyncMutex<()>,
}

impl ApproveState {
    pub fn load_persisted(&self) {
        if let Ok(raw) = fs::read_to_string(&self.history_file) {
            if let Ok(mut list) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                list.truncate(500);
                *self.history.lock().unwrap() = list;
            }
        }
        if let Ok(raw) = fs::read_to_string(&self.autopilot_file) {
            if let Ok(mut cfg) = serde_json::from_str::<AutoPilotState>(&raw) {
                cfg.interval_minutes = cfg.interval_minutes.clamp(1, 240);
                *self.auto_pilot.lock().unwrap() = cfg;
            }
        }
    }

    pub fn save_autopilot(&self) {
        let cfg = self.auto_pilot.lock().unwrap().clone();
        let tmp = self.autopilot_file.with_extension("json.tmp");
        if let Ok(txt) = serde_json::to_string_pretty(&cfg) {
            if fs::write(&tmp, txt).is_ok() {
                crate::state::set_mode_600(&tmp);
                let _ = fs::rename(&tmp, &self.autopilot_file);
                crate::state::set_mode_600(&self.autopilot_file);
            }
        }
    }

    pub fn push_history(&self, entry: serde_json::Value) {
        let mut h = self.history.lock().unwrap();
        h.insert(0, entry);
        h.truncate(500);
        let tmp = self.history_file.with_extension("json.tmp");
        if let Ok(txt) = serde_json::to_string_pretty(&*h) {
            if fs::write(&tmp, txt).is_ok() {
                crate::state::set_mode_600(&tmp);
                let _ = fs::rename(&tmp, &self.history_file);
                crate::state::set_mode_600(&self.history_file);
            }
        }
    }
}

pub fn build_approve_router(state: Arc<ApproveState>) -> Router {
    Router::new()
        .route("/", any(handle_approve_request))
        .route("/{*path}", any(handle_approve_request))
        .with_state(state)
}

fn get_day_n_and_n1() -> ((String, u32, i32), (String, u32, i32)) {
    let vn = Utc::now() + ChronoDuration::hours(7);
    let yest = vn - ChronoDuration::days(1);
    (
        (
            format!("{:02}-{:02}-{}", vn.day(), vn.month(), vn.year()),
            vn.month(),
            vn.year(),
        ),
        (
            format!("{:02}-{:02}-{}", yest.day(), yest.month(), yest.year()),
            yest.month(),
            yest.year(),
        ),
    )
}

fn extract_date_only(raw: &str) -> String {
    let first = raw.trim().split_whitespace().next().unwrap_or("");
    let parts: Vec<&str> = first.split('-').collect();
    if parts.len() == 3 {
        format!(
            "{:0>2}-{:0>2}-{}",
            parts[0], parts[1], parts[2]
        )
    } else {
        first.to_string()
    }
}

fn num_i64(val: Option<&serde_json::Value>) -> i64 {
    match val {
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).round() as i64),
        Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0).round() as i64,
        _ => 0,
    }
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

async fn fetch_thu_ho_batches(
    st: &ApproveState,
    thang: u32,
    nam: i32,
    is_duyet: u32,
    include_prev: bool,
) -> Result<serde_json::Value, String> {
    let dvi = {
        let s = st.khono.session.lock().unwrap();
        s.account
            .as_ref()
            .map(|a| a.ma_dvi_qly.clone())
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| "PA23PT".into())
    };
    let ((day_n_str, _, _), (day_n1_str, n1_m, n1_y)) = get_day_n_and_n1();
    let mut periods = vec![(thang, nam)];
    if include_prev && (n1_m != thang || n1_y != nam) {
        periods.push((n1_m, n1_y));
    }

    let mut raw_bank_p = Vec::new();
    let mut raw_tctg_p = Vec::new();
    let mut raw_bank_a = Vec::new();
    let mut raw_tctg_a = Vec::new();

    for (pm, py) in periods {
        let u_dvi = urlencoding_simple(&dvi);
        let p_bp = format!("/data/cnol/countBank?maDviQly={}&nam={}&isDuyet=0&thang={}", u_dvi, py, pm);
        let p_tp = format!("/data/cnol/countTctg?maDviQly={}&nam={}&isDuyet=0&thang={}", u_dvi, py, pm);
        let p_ba = format!("/data/cnol/countBank?maDviQly={}&nam={}&isDuyet=1&thang={}", u_dvi, py, pm);
        let p_ta = format!("/data/cnol/countTctg?maDviQly={}&nam={}&isDuyet=1&thang={}", u_dvi, py, pm);

        let (r_bp, r_tp, r_ba, r_ta) = tokio::join!(
            st.khono.call_with_auth("GET", &p_bp, None, None),
            st.khono.call_with_auth("GET", &p_tp, None, None),
            st.khono.call_with_auth("GET", &p_ba, None, None),
            st.khono.call_with_auth("GET", &p_ta, None, None),
        );
        if let Ok(r) = r_bp {
            if let Some(arr) = r.json.and_then(|v| v.as_array().cloned()) {
                raw_bank_p.extend(arr);
            }
        }
        if let Ok(r) = r_tp {
            if let Some(arr) = r.json.and_then(|v| v.as_array().cloned()) {
                raw_tctg_p.extend(arr);
            }
        }
        if let Ok(r) = r_ba {
            if let Some(arr) = r.json.and_then(|v| v.as_array().cloned()) {
                raw_bank_a.extend(arr);
            }
        }
        if let Ok(r) = r_ta {
            if let Some(arr) = r.json.and_then(|v| v.as_array().cloned()) {
                raw_tctg_a.extend(arr);
            }
        }
    }

    let mut pending_map: HashMap<String, serde_json::Value> = HashMap::new();
    let mut approved_map: HashMap<String, serde_json::Value> = HashMap::new();
    for (cat, list) in [("BANK", &raw_bank_p), ("TCTG", &raw_tctg_p)] {
        for it in list {
            let bid = it.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
            let d = extract_date_only(it.get("ngayChamNo").and_then(|v| v.as_str()).unwrap_or(""));
            pending_map.insert(format!("{}_{}_{}", cat, bid, d), it.clone());
        }
    }
    for (cat, list) in [("BANK", &raw_bank_a), ("TCTG", &raw_tctg_a)] {
        for it in list {
            let bid = it.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
            let d = extract_date_only(it.get("ngayChamNo").and_then(|v| v.as_str()).unwrap_or(""));
            approved_map.insert(format!("{}_{}_{}", cat, bid, d), it.clone());
        }
    }

    let normalize = |item: &serde_json::Value, cat: &str, idx: usize| -> serde_json::Value {
        let bid = item.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
        let date_raw = item.get("ngayChamNo").and_then(|v| v.as_str()).unwrap_or("");
        let date_only = extract_date_only(date_raw);
        let cross_key = format!("{}_{}_{}", cat, bid, date_only);
        let p_it = pending_map.get(&cross_key);
        let a_it = approved_map.get(&cross_key);
        let is_bank = cat == "BANK";
        let tong_tien_nhan = num_i64(item.get("tongTienNhan"));
        let tong_tien_no = num_i64(item.get("tongTienNo"));
        let is_day_n = date_only == day_n_str;
        let is_day_n1 = date_only == day_n1_str;
        let so_kh_ton = p_it.map(|x| num_i64(x.get("tongSoKh"))).unwrap_or(0);
        let tien_no_ton = p_it.map(|x| num_i64(x.get("tongTienNo"))).unwrap_or(0);
        let so_kh_da_duyet = a_it.map(|x| num_i64(x.get("tongSoKh"))).unwrap_or(0);
        let tien_no_da_duyet = a_it.map(|x| num_i64(x.get("tongTienNo"))).unwrap_or(0);
        let tong_ps = so_kh_ton + so_kh_da_duyet;
        let ty_le = if tong_ps > 0 {
            ((so_kh_da_duyet as f64 / tong_ps as f64) * 100.0).round() as i64
        } else {
            0
        };
        serde_json::json!({
            "batchKey": format!("{}_{}_{}_{}", cat, bid, date_only, idx),
            "crossKey": cross_key,
            "category": cat,
            "categoryLabel": if is_bank { "Ngân hàng" } else { "Tổ chức trung gian" },
            "isDviThuHoParam": if is_bank { 0 } else { 1 },
            "loaiToChuc": if is_bank { "NH" } else { "TG" },
            "maDviqly": item.get("maDviqly").and_then(|v| v.as_str()).unwrap_or(&dvi),
            "bankId": bid,
            "tenNganHang": item.get("tenNganHang").and_then(|v| v.as_str()).unwrap_or(bid),
            "ngayChamNoRaw": date_raw,
            "ngayChamNo": date_only,
            "isDayN": is_day_n,
            "isDayNMinus1": is_day_n1,
            "isDayNOrNMinus1": is_day_n || is_day_n1,
            "dayTag": if is_day_n { "NGÀY N (HÔM NAY)" } else if is_day_n1 { "NGÀY N-1 (HÔM QUA)" } else { "" },
            "tongSoKh": num_i64(item.get("tongSoKh")),
            "tongTienNhan": tong_tien_nhan,
            "tongTienNo": tong_tien_no,
            "tienPsinh": num_i64(item.get("tienPsinh")),
            "thuePsinh": num_i64(item.get("thuePsinh")),
            "isAmountMatched": tong_tien_nhan == tong_tien_no,
            "chenhLech": tong_tien_nhan - tong_tien_no,
            "soKhTon": so_kh_ton,
            "tienNoTon": tien_no_ton,
            "soKhDaDuyet": so_kh_da_duyet,
            "tienNoDaDuyet": tien_no_da_duyet,
            "tongSoKhPhatSinh": tong_ps,
            "tongTienNoPhatSinh": tien_no_ton + tien_no_da_duyet,
            "tyLeHoanThanh": ty_le,
            "isPartiallyApproved": so_kh_da_duyet > 0 && so_kh_ton > 0
        })
    };

    let (raw_banks, raw_tctgs) = if is_duyet == 1 {
        (&raw_bank_a, &raw_tctg_a)
    } else {
        (&raw_bank_p, &raw_tctg_p)
    };
    let bank_batches: Vec<serde_json::Value> = raw_banks
        .iter()
        .enumerate()
        .map(|(i, it)| normalize(it, "BANK", i))
        .collect();
    let tctg_batches: Vec<serde_json::Value> = raw_tctgs
        .iter()
        .enumerate()
        .map(|(i, it)| normalize(it, "TCTG", i))
        .collect();
    let mut all_batches = Vec::with_capacity(bank_batches.len() + tctg_batches.len());
    all_batches.extend(bank_batches.clone());
    all_batches.extend(tctg_batches.clone());

    let sum_field = |list: &[serde_json::Value], k: &str| -> i64 {
        list.iter().map(|b| num_i64(b.get(k))).sum()
    };

    let all_pending_norm: Vec<serde_json::Value> = raw_bank_p
        .iter()
        .enumerate()
        .map(|(i, it)| normalize(it, "BANK", i))
        .chain(
            raw_tctg_p
                .iter()
                .enumerate()
                .map(|(i, it)| normalize(it, "TCTG", i)),
        )
        .collect();
    let all_approved_norm: Vec<serde_json::Value> = raw_bank_a
        .iter()
        .enumerate()
        .map(|(i, it)| normalize(it, "BANK", i))
        .chain(
            raw_tctg_a
                .iter()
                .enumerate()
                .map(|(i, it)| normalize(it, "TCTG", i)),
        )
        .collect();

    let n_n1: Vec<serde_json::Value> = all_batches
        .iter()
        .filter(|b| b.get("isDayNOrNMinus1").and_then(|v| v.as_bool()) == Some(true))
        .cloned()
        .collect();
    let pend_n_n1: Vec<serde_json::Value> = all_pending_norm
        .iter()
        .filter(|b| b.get("isDayNOrNMinus1").and_then(|v| v.as_bool()) == Some(true))
        .cloned()
        .collect();
    let pend_old: Vec<serde_json::Value> = all_pending_norm
        .iter()
        .filter(|b| b.get("isDayNOrNMinus1").and_then(|v| v.as_bool()) != Some(true))
        .cloned()
        .collect();
    let partial: Vec<serde_json::Value> = all_pending_norm
        .iter()
        .filter(|b| b.get("isPartiallyApproved").and_then(|v| v.as_bool()) == Some(true))
        .cloned()
        .collect();

    Ok(serde_json::json!({
        "summary": {
            "maDviQly": dvi,
            "thang": thang,
            "nam": nam,
            "isDuyet": is_duyet,
            "dayNStr": day_n_str,
            "dayNMinus1Str": day_n1_str,
            "nAndN1BatchCount": n_n1.len(),
            "nAndN1CustomerCount": sum_field(&n_n1, "tongSoKh"),
            "nAndN1TotalAmount": sum_field(&n_n1, "tongTienNo"),
            "bankBatchCount": bank_batches.len(),
            "bankCustomerCount": sum_field(&bank_batches, "tongSoKh"),
            "bankTotalAmount": sum_field(&bank_batches, "tongTienNo"),
            "tctgBatchCount": tctg_batches.len(),
            "tctgCustomerCount": sum_field(&tctg_batches, "tongSoKh"),
            "tctgTotalAmount": sum_field(&tctg_batches, "tongTienNo"),
            "totalBatchCount": all_batches.len(),
            "totalCustomerCount": sum_field(&all_batches, "tongSoKh"),
            "totalAmount": sum_field(&all_batches, "tongTienNo"),
            "tonAllMonthBatchCount": all_pending_norm.len(),
            "tonAllMonthCustomerCount": sum_field(&all_pending_norm, "tongSoKh"),
            "tonAllMonthTotalAmount": sum_field(&all_pending_norm, "tongTienNo"),
            "tonNAndN1BatchCount": pend_n_n1.len(),
            "tonNAndN1CustomerCount": sum_field(&pend_n_n1, "tongSoKh"),
            "tonNAndN1TotalAmount": sum_field(&pend_n_n1, "tongTienNo"),
            "tonOlderDaysBatchCount": pend_old.len(),
            "tonOlderDaysCustomerCount": sum_field(&pend_old, "tongSoKh"),
            "tonOlderDaysTotalAmount": sum_field(&pend_old, "tongTienNo"),
            "partiallyApprovedBatchCount": partial.len(),
            "partiallyApprovedCustomerCount": sum_field(&partial, "soKhTon"),
            "daDuyetAllMonthBatchCount": all_approved_norm.len(),
            "daDuyetAllMonthCustomerCount": sum_field(&all_approved_norm, "tongSoKh"),
            "daDuyetAllMonthTotalAmount": sum_field(&all_approved_norm, "tongTienNo")
        },
        "bankBatches": bank_batches,
        "tctgBatches": tctg_batches,
        "allBatches": all_batches
    }))
}

async fn fetch_batch_invoices(
    st: &ApproveState,
    ma_dvi_qly: &str,
    date_only: &str,
    gio: &str,
    bank_id: &str,
    is_dvi_thu_ho: u32,
    inv_type: u32,
) -> Result<Vec<serde_json::Value>, String> {
    let full_date = format!("{} {}", extract_date_only(date_only), if gio.is_empty() { "00:00:00" } else { gio });
    let size = if is_dvi_thu_ho == 0 { 999999 } else { 99999 };
    let query = format!(
        "/data/cnol/getHoaDonBank?maDviQly={}&date={}&bankId={}&isDviThuHo={}&type={}&page=1&size={}",
        urlencoding_simple(ma_dvi_qly),
        urlencoding_simple(&full_date),
        urlencoding_simple(bank_id),
        is_dvi_thu_ho,
        inv_type,
        size
    );
    let res = st.khono.call_with_auth("GET", &query, None, None).await?;
    if res.status != 200 {
        return Err(format!("Lỗi lấy danh sách hóa đơn (HTTP {})", res.status));
    }
    let list = res.json.and_then(|v| v.as_array().cloned()).unwrap_or_default();
    Ok(list
        .into_iter()
        .map(|mut inv| {
            let tt = num_i64(inv.get("tongTien"));
            let tn = num_i64(inv.get("tienNop"));
            let bid_match = inv.get("bankId").and_then(|v| v.as_str()).unwrap_or("") == bank_id;
            let matched = tt == tn && bid_match;
            if let Some(obj) = inv.as_object_mut() {
                obj.insert("_isAmountMatched".into(), serde_json::Value::Bool(tt == tn));
                obj.insert("_isBankIdMatched".into(), serde_json::Value::Bool(bid_match));
                obj.insert("_isEligibleForAutoApprove".into(), serde_json::Value::Bool(matched));
            }
            inv
        })
        .collect())
}

fn invoice_id_of(value: &serde_json::Value) -> Option<String> {
    value.get("idHoaDon").and_then(|v| match v {
        serde_json::Value::String(s) => {
            let s = s.trim();
            if s.is_empty() { None } else { Some(s.to_string()) }
        }
        serde_json::Value::Null => None,
        other => {
            let s = other.to_string();
            if s.is_empty() { None } else { Some(s) }
        }
    })
}

/// Đối chiếu danh sách hóa đơn do trình duyệt gửi lên với dữ liệu Kho Nợ hiện tại.
/// Chỉ giữ lại hóa đơn có `idHoaDon` tồn tại trong lô/ngày/ngân hàng tương ứng và thay thế
/// nội dung bằng bản ghi phía máy chủ, tránh việc client tự sửa `tienNop`/`tongTien`/`bankId`.
async fn verify_submitted_invoices(
    st: &ApproveState,
    submitted: &[serde_json::Value],
    bank_id: &str,
    category: &str,
    date_only: &str,
) -> Result<(Vec<serde_json::Value>, usize), String> {
    if bank_id.trim().is_empty() {
        return Err("Thiếu bankId để đối chiếu hóa đơn với Kho Nợ.".into());
    }
    if category != "BANK" && category != "TCTG" {
        return Err("Phân mục hóa đơn không hợp lệ (chỉ nhận BANK hoặc TCTG).".into());
    }
    if date_only.trim().is_empty() {
        return Err("Thiếu ngày chấm nợ để đối chiếu hóa đơn với Kho Nợ.".into());
    }
    let dvi = {
        let s = st.khono.session.lock().unwrap();
        s.account
            .as_ref()
            .map(|a| a.ma_dvi_qly.clone())
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| "PA23PT".into())
    };
    let server_invoices = fetch_batch_invoices(
        st,
        &dvi,
        date_only,
        "00:00:00",
        bank_id,
        if category == "TCTG" { 1 } else { 0 },
        0,
    )
    .await?;

    let mut by_id: HashMap<String, serde_json::Value> = HashMap::new();
    for inv in server_invoices {
        if let Some(id) = invoice_id_of(&inv) {
            by_id.insert(id, inv);
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut verified = Vec::new();
    let mut rejected = 0usize;
    for inv in submitted {
        let Some(id) = invoice_id_of(inv) else {
            rejected += 1;
            continue;
        };
        if !seen.insert(id.clone()) {
            rejected += 1;
            continue;
        }
        match by_id.get(&id) {
            Some(server_inv) => verified.push(server_inv.clone()),
            None => rejected += 1,
        }
    }
    Ok((verified, rejected))
}

async fn approve_invoices_on_cmis(
    st: &ApproveState,
    invoices: Vec<serde_json::Value>,
    bank_id: &str,
    category: &str,
    ten_ngan_hang: &str,
    ngay_cham_no: &str,
    only_exact_amount: bool,
    trigger_source: &str,
) -> serde_json::Value {
    let loai_to_chuc = if category == "TCTG" { "TG" } else { "NH" };
    let mut eligible = Vec::new();
    let mut skipped = Vec::new();

    for raw in &invoices {
        let tt = num_i64(raw.get("tongTien"));
        let tn = num_i64(raw.get("tienNop"));
        let bid = raw.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
        if !bank_id.is_empty() && bid != bank_id {
            skipped.push(serde_json::json!({
                "idHoaDon": raw.get("idHoaDon"),
                "maKh": raw.get("maKh"),
                "reason": format!("Mã đối tác ({}) không khớp lô ({})", bid, bank_id)
            }));
            continue;
        }
        if only_exact_amount && tt != tn {
            skipped.push(serde_json::json!({
                "idHoaDon": raw.get("idHoaDon"),
                "maKh": raw.get("maKh"),
                "reason": format!("Chênh lệch tiền: {} != {}", tt, tn)
            }));
            continue;
        }
        let mut clean = raw.clone();
        if let Some(obj) = clean.as_object_mut() {
            obj.remove("_isAmountMatched");
            obj.remove("_isBankIdMatched");
            obj.remove("_isEligibleForAutoApprove");
            obj.insert("loaiToChuc".into(), serde_json::Value::String(loai_to_chuc.into()));
        }
        eligible.push(clean);
    }

    if eligible.is_empty() {
        return serde_json::json!({
            "success": false,
            "totalInput": invoices.len(),
            "eligibleCount": 0,
            "skippedMismatchCount": skipped.len(),
            "approvedCount": 0,
            "errorCount": 0,
            "approvedAmount": 0,
            "cmisErrors": [],
            "message": "Không có hóa đơn nào đủ điều kiện hợp lệ để gửi duyệt."
        });
    }

    let chunks: Vec<&[serde_json::Value]> = eligible.chunks(250).collect();
    let cmis_token = st.khono.session.lock().unwrap().cmis_token.clone();
    let extra = vec![("cmis-token".to_string(), cmis_token)];
    let mut total_approved = 0usize;
    let mut total_amount = 0i64;
    let mut cmis_errors = Vec::new();

    {
        let mut lp = st.live_progress.lock().unwrap();
        lp.active = true;
        lp.current_batch_name = if ten_ngan_hang.is_empty() { bank_id.into() } else { ten_ngan_hang.into() };
        lp.current_batch_date = ngay_cham_no.into();
        lp.current_chunk_index = 0;
        lp.total_chunks_in_batch = chunks.len();
        lp.approved_in_current_batch = 0;
        lp.total_invoices_in_current_batch = eligible.len();
        lp.updated_at = Some(format_vn_datetime_now());
    }

    for (c_idx, chunk) in chunks.iter().enumerate() {
        {
            let mut lp = st.live_progress.lock().unwrap();
            lp.current_chunk_index = c_idx + 1;
            lp.updated_at = Some(format_vn_datetime_now());
        }
        let payload = serde_json::Value::Array(chunk.to_vec());
        match st
            .khono
            .call_with_auth("POST", "/data/cmisapi/checkHoaDon", Some(&extra), Some(&payload))
            .await
        {
            Ok(res) if res.status == 200 => {
                let json = res.json.unwrap_or_default();
                let rc = json.get("resultCode").and_then(|v| v.as_str()).unwrap_or("");
                let rmsg = json.get("resultMessage").and_then(|v| v.as_str()).unwrap_or("");
                if rc == "099" {
                    cmis_errors.push(serde_json::json!({
                        "idHoaDon": format!("GOI_{}", c_idx + 1),
                        "err": if rmsg.is_empty() { "CMIS trả về mã lỗi 099" } else { rmsg }
                    }));
                } else if rc == "000" {
                    let mut err_map: HashMap<String, String> = HashMap::new();
                    if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(rmsg) {
                        for item in arr {
                            let id = item
                                .get("idHoaDon")
                                .map(|v| match v {
                                    serde_json::Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .unwrap_or_default();
                            if !id.is_empty() {
                                let em = item
                                    .get("err")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Lỗi CMIS không xác định");
                                err_map.insert(id, em.to_string());
                            }
                        }
                    }
                    for inv in *chunk {
                        let id = inv
                            .get("idHoaDon")
                            .map(|v| match v {
                                serde_json::Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        if let Some(err_txt) = err_map.get(&id) {
                            cmis_errors.push(serde_json::json!({
                                "idHoaDon": id,
                                "maKh": inv.get("maKh"),
                                "err": err_txt
                            }));
                        } else {
                            total_approved += 1;
                            total_amount += num_i64(inv.get("tongTien"));
                        }
                    }
                    st.live_progress.lock().unwrap().approved_in_current_batch = total_approved;
                }
            }
            Ok(res) => {
                cmis_errors.push(serde_json::json!({
                    "idHoaDon": format!("GOI_{}", c_idx + 1),
                    "err": format!("HTTP {} khi gọi /data/cmisapi/checkHoaDon", res.status)
                }));
            }
            Err(e) => {
                cmis_errors.push(serde_json::json!({
                    "idHoaDon": format!("GOI_{}", c_idx + 1),
                    "err": e
                }));
            }
        }
    }

    st.live_progress.lock().unwrap().active = false;

    let result = serde_json::json!({
        "success": total_approved > 0 && cmis_errors.is_empty(),
        "partialSuccess": total_approved > 0 && !cmis_errors.is_empty(),
        "totalInput": invoices.len(),
        "eligibleCount": eligible.len(),
        "skippedMismatchCount": skipped.len(),
        "approvedCount": total_approved,
        "errorCount": cmis_errors.len(),
        "approvedAmount": total_amount,
        "cmisErrors": cmis_errors.into_iter().take(50).collect::<Vec<_>>(),
        "timestamp": format_vn_datetime_now(),
        "bankId": bank_id,
        "tenNganHang": ten_ngan_hang,
        "ngayChamNo": ngay_cham_no,
        "category": category,
        "triggerSource": trigger_source
    });
    st.push_history(result.clone());
    result
}

async fn handle_approve_request(
    State(st): State<Arc<ApproveState>>,
    req: Request<Body>,
) -> Response<Body> {
    let method = req.method().clone();
    let pathname = req.uri().path().to_string();
    let query_str = req.uri().query().unwrap_or("").to_string();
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
        println!("[AUDIT] {} {} {}", client_ip, method, pathname);
        if !is_authorized_admin(&headers, None) {
            eprintln!("[AUDIT] Từ chối xác thực quản trị từ {} {} {}", client_ip, method, pathname);
            return json_response(
                StatusCode::UNAUTHORIZED,
                &headers,
                cors,
                &serde_json::json!({ "error": "Yêu cầu xác thực quản trị (X-Admin-Token)." }),
            );
        }
    }

    let qmap: HashMap<String, String> = url::form_urlencoded::parse(query_str.as_bytes())
        .into_owned()
        .collect();

    // 1. GET /api/status
    if pathname == "/api/status" && method == Method::GET {
        let needs_login = {
            let s = st.khono.session.lock().unwrap();
            !s.connected && !s.username.is_empty() && !s.password.is_empty()
        };
        if needs_login {
            let _ = st.khono.login_single_flight(None, None, false, None).await;
        }
        let ((day_n, _, _), (day_n1, _, _)) = get_day_n_and_n1();
        let sess = st.khono.session.lock().unwrap().clone();
        let ap = st.auto_pilot.lock().unwrap().clone();
        let prog = st.live_progress.lock().unwrap().clone();
        return json_response(
            StatusCode::OK,
            &headers,
            cors,
            &serde_json::json!({
                "connected": sess.connected,
                "username": sess.username,
                "account": sess.account,
                "lastLoginAt": sess.last_login_at,
                "lastError": sess.last_error,
                "lanIp": "10.47.17.61",
                "port": st.port,
                "dayN": day_n,
                "dayNMinus1": day_n1,
                "autoPilot": ap,
                "liveJobProgress": prog
            }),
        );
    }

    // 2. GET /api/job-progress
    if pathname == "/api/job-progress" && method == Method::GET {
        let prog = st.live_progress.lock().unwrap().clone();
        return json_response(StatusCode::OK, &headers, cors, &serde_json::to_value(prog).unwrap_or_default());
    }

    // 3. POST /api/login
    if pathname == "/api/login" && method == Method::POST {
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
        let u = body.get("username").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        let p = body.get("password").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        match st.khono.login_single_flight(u, p, true, None).await {
            Ok(acc) => {
                st.login_limiter.record_success(&ip);
                let uname = st.khono.session.lock().unwrap().username.clone();
                return json_response(
                    StatusCode::OK,
                    &headers,
                    cors,
                    &serde_json::json!({ "success": true, "username": uname, "account": acc }),
                );
            }
            Err(err) => {
                st.login_limiter.record_failure(&ip);
                return json_response(StatusCode::UNAUTHORIZED, &headers, cors, &serde_json::json!({ "error": err }));
            }
        }
    }

    // 4. GET /api/batches
    if pathname == "/api/batches" && method == Method::GET {
        let vn = Utc::now() + ChronoDuration::hours(7);
        let thang = qmap.get("thang").and_then(|s| s.parse().ok()).unwrap_or(vn.month());
        let nam = qmap.get("nam").and_then(|s| s.parse().ok()).unwrap_or(vn.year());
        let is_duyet = qmap.get("isDuyet").and_then(|s| s.parse().ok()).unwrap_or(0);
        let include_prev = qmap.get("includePrev").map(|s| s == "1").unwrap_or(false);
        return match fetch_thu_ho_batches(&st, thang, nam, is_duyet, include_prev).await {
            Ok(data) => json_response(StatusCode::OK, &headers, cors, &data),
            Err(e) => json_response(StatusCode::INTERNAL_SERVER_ERROR, &headers, cors, &serde_json::json!({ "error": e })),
        };
    }

    // 5. GET /api/invoices
    if pathname == "/api/invoices" && method == Method::GET {
        let date = qmap.get("date").map(|s| s.as_str()).unwrap_or("");
        let bank_id = qmap.get("bankId").map(|s| s.as_str()).unwrap_or("");
        if date.is_empty() || bank_id.is_empty() {
            return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": "Thiếu tham số date hoặc bankId" }));
        }
        let dvi = qmap
            .get("maDviQly")
            .cloned()
            .unwrap_or_else(|| "PA23PT".into());
        let gio = qmap.get("gio").map(|s| s.as_str()).unwrap_or("00:00:00");
        let cat = qmap.get("category").map(|s| s.as_str()).unwrap_or("BANK");
        let inv_type = qmap.get("type").and_then(|s| s.parse().ok()).unwrap_or(0);
        let is_thu_ho = if cat == "TCTG" { 1 } else { 0 };
        return match fetch_batch_invoices(&st, &dvi, date, gio, bank_id, is_thu_ho, inv_type).await {
            Ok(list) => json_response(StatusCode::OK, &headers, cors, &serde_json::json!(list)),
            Err(e) => json_response(StatusCode::INTERNAL_SERVER_ERROR, &headers, cors, &serde_json::json!({ "error": e })),
        };
    }

    // 6. POST /api/approve-invoices
    if pathname == "/api/approve-invoices" && method == Method::POST {
        let _guard = st.approval_lock.lock().await;
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };
        let invoices = body
            .get("invoices")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let bank_id = body.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
        let cat = body.get("category").and_then(|v| v.as_str()).unwrap_or("BANK");
        let ten_nh = body.get("tenNganHang").and_then(|v| v.as_str()).unwrap_or("");
        let ngay = body.get("ngayChamNo").and_then(|v| v.as_str()).unwrap_or("");
        let exact = body.get("onlyExactAmount").and_then(|v| v.as_bool()).unwrap_or(true);
        let original_total = invoices.len();
        let (verified, rejected) =
            match verify_submitted_invoices(&st, &invoices, bank_id, cat, ngay).await {
                Ok(v) => v,
                Err(e) => {
                    return json_response(
                        StatusCode::BAD_GATEWAY,
                        &headers,
                        cors,
                        &serde_json::json!({ "error": e }),
                    );
                }
            };
        if verified.is_empty() {
            return json_response(
                StatusCode::BAD_REQUEST,
                &headers,
                cors,
                &serde_json::json!({
                    "error": "Không có hóa đơn nào khớp với dữ liệu Kho Nợ hiện tại. Vui lòng tải lại danh sách trước khi duyệt.",
                    "totalInput": original_total,
                    "skippedUnverifiedCount": rejected
                }),
            );
        }
        let mut res =
            approve_invoices_on_cmis(&st, verified, bank_id, cat, ten_nh, ngay, exact, "MANUAL")
                .await;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("totalInput".into(), serde_json::json!(original_total));
            obj.insert(
                "skippedUnverifiedCount".into(),
                serde_json::json!(rejected),
            );
        }
        return json_response(StatusCode::OK, &headers, cors, &res);
    }

    // 7. POST /api/approve-batches
    if pathname == "/api/approve-batches" && method == Method::POST {
        let _guard = st.approval_lock.lock().await;
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };
        let batches = body
            .get("batches")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let exact = body.get("onlyExactAmount").and_then(|v| v.as_bool()).unwrap_or(true);
        let mut results = Vec::new();
        for b in batches {
            let dvi = b.get("maDviqly").and_then(|v| v.as_str()).unwrap_or("PA23PT");
            let date = b.get("ngayChamNo").and_then(|v| v.as_str()).unwrap_or("");
            let bid = b.get("bankId").and_then(|v| v.as_str()).unwrap_or("");
            let cat = b.get("category").and_then(|v| v.as_str()).unwrap_or("BANK");
            let ten_nh = b.get("tenNganHang").and_then(|v| v.as_str()).unwrap_or(bid);
            let is_thu_ho = if cat == "TCTG" { 1 } else { 0 };
            if let Ok(invs) = fetch_batch_invoices(&st, dvi, date, "00:00:00", bid, is_thu_ho, 0).await {
                let r = approve_invoices_on_cmis(&st, invs, bid, cat, ten_nh, date, exact, "BATCH_AUTO").await;
                results.push(r);
            }
        }
        return json_response(StatusCode::OK, &headers, cors, &serde_json::json!({ "success": true, "results": results }));
    }

    // 8. POST /api/autopilot
    if pathname == "/api/autopilot" && method == Method::POST {
        let body = match read_json_body(req.into_body()).await {
            Ok(v) => v,
            Err(e) => return json_response(StatusCode::BAD_REQUEST, &headers, cors, &serde_json::json!({ "error": e })),
        };
        {
            let mut ap = st.auto_pilot.lock().unwrap();
            if let Some(v) = body.get("enabled").and_then(|x| x.as_bool()) {
                ap.enabled = v;
            }
            if let Some(v) = body.get("intervalMinutes").and_then(|x| x.as_u64()) {
                ap.interval_minutes = (v as u32).clamp(1, 240);
            }
            if let Some(v) = body.get("scope").and_then(|x| x.as_str()) {
                ap.scope = v.to_string();
            }
            if let Some(v) = body.get("dateScope").and_then(|x| x.as_str()) {
                ap.date_scope = v.to_string();
            }
            if let Some(v) = body.get("onlyExactAmount").and_then(|x| x.as_bool()) {
                ap.only_exact_amount = v;
            }
        }
        st.save_autopilot();
        let ap = st.auto_pilot.lock().unwrap().clone();
        return json_response(StatusCode::OK, &headers, cors, &serde_json::json!({ "success": true, "autoPilot": ap }));
    }

    // 9. GET /api/history
    if pathname == "/api/history" && method == Method::GET {
        let hist = st.history.lock().unwrap().clone();
        return json_response(StatusCode::OK, &headers, cors, &serde_json::json!(hist));
    }

    // 10. GET /api/gach-no/collectors & /api/gach-no/debt-list
    if pathname == "/api/gach-no/collectors" && method == Method::GET {
        let dvi = qmap.get("maDviQly").map(|s| s.as_str()).unwrap_or("PA23PT");
        let list = st.khono.fetch_collectors(dvi).await;
        return json_response(StatusCode::OK, &headers, cors, &serde_json::json!({ "success": true, "collectors": list }));
    }
    if pathname == "/api/gach-no/debt-list" && method == Method::GET {
        let dvi = qmap.get("maDviQly").map(|s| s.as_str()).unwrap_or("PA23PT");
        let tn = qmap.get("maThuNgan").map(|s| s.as_str()).unwrap_or("970438022");
        let fd = qmap.get("fromDate").map(|s| s.as_str());
        let td = qmap.get("toDate").map(|s| s.as_str());
        return match st.khono.fetch_debt_list(dvi, tn, fd, td).await {
            Ok(data) => json_response(StatusCode::OK, &headers, cors, &serde_json::to_value(data).unwrap_or_default()),
            Err(e) => json_response(StatusCode::INTERNAL_SERVER_ERROR, &headers, cors, &serde_json::json!({ "error": e })),
        };
    }

    if pathname.starts_with("/api/") {
        return json_response(
            StatusCode::NOT_FOUND,
            &headers,
            cors,
            &serde_json::json!({ "error": format!("Không tìm thấy API {}", pathname) }),
        );
    }

    if let Some(resp) = serve_static_asset(&st.public_dir, &pathname) {
        return resp;
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::from("404 Not Found"))
        .unwrap()
}

pub fn sanitize_download_filename(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '/' | '\\' | '"' | '\0'))
        .collect();
    if clean.is_empty() {
        "export.xlsx".into()
    } else {
        clean
    }
}

pub fn validate_excel_export_path(public_exports_dir: &Path, filename: &str) -> Option<PathBuf> {
    if !filename.to_lowercase().ends_with(".xlsx") {
        return None;
    }
    crate::http_helpers::resolve_safe_static_path(public_exports_dir, filename)
}

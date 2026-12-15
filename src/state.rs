//! Quản lý trạng thái, cấu hình, phiên đăng nhập và giới hạn RAM worker (`backend/state.mjs` port sang Rust).
//! Tương thích 100% schema JSON với `session.json` và `gsheet-direct-config.json` hiện đang chạy trên Debian!

use crate::security::{decrypt_secret, encrypt_secret};
use crate::state_customers::{normalize_string_list, StateCustomerRules};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_DASHBOARD_JOBS: usize = 100;
const MAX_STATE_RULE_ITEMS: usize = 500;
const MAX_STATE_RULE_LEN: usize = 120;
pub const KHONO_HOST: &str = "khono.npc.com.vn";

/// Chỉ cho phép `cdpUrl` trỏ về loopback (`127.0.0.1` / `localhost`) với cổng hợp lệ `1024..=65500`.
pub fn validate_cdp_url(raw_url: &str) -> Option<String> {
    let s = raw_url.trim();
    if s.is_empty() {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    if u.scheme() != "http" {
        return None;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    if host != "127.0.0.1" && host != "localhost" {
        return None;
    }
    let port = u.port()?;
    if !(1024..=65500).contains(&port) {
        return None;
    }
    Some(format!("http://{}:{}", host, port))
}

/// Chỉ cho phép link Google Sheets HTTPS hợp lệ (`https://docs.google.com/spreadsheets/d/<id>`).
pub fn normalize_google_sheet_url(raw_url: &str) -> Option<String> {
    let s = raw_url.trim();
    if s.is_empty() || s.len() > 2048 || s.starts_with('-') {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    if u.host_str()?.to_lowercase() != "docs.google.com" {
        return None;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let path = u.path();
    let rest = path.strip_prefix("/spreadsheets/d/")?;
    let id = rest.split('/').next().unwrap_or("");
    if id.len() < 10
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(u.to_string())
}

pub fn extract_sheet_id(raw_url: &str) -> Option<String> {
    let normalized = normalize_google_sheet_url(raw_url)?;
    let u = url::Url::parse(&normalized).ok()?;
    let rest = u.path().strip_prefix("/spreadsheets/d/")?;
    let id = rest.split('/').next()?;
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

pub fn extract_sheet_gid(raw_url: &str) -> Option<String> {
    let u = url::Url::parse(raw_url.trim()).ok()?;
    if let Some(frag) = u.fragment() {
        for part in frag.split('&') {
            if let Some(val) = part.strip_prefix("gid=") {
                if val.chars().all(|c| c.is_ascii_digit()) && !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    for (k, v) in u.query_pairs() {
        if k == "gid" && v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

pub fn normalize_state_only_interval_minutes(val: Option<&serde_json::Value>) -> u32 {
    let Some(v) = val else {
        return 30;
    };
    if v.is_null() {
        return 30;
    }
    if let Some(n) = v.as_f64() {
        if !n.is_finite() {
            return 30;
        }
        if n <= 0.0 {
            return 0;
        }
        return (n.round() as i64).clamp(5, 1440) as u32;
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return 30;
        }
        if trimmed == "0" {
            return 0;
        }
        if let Ok(n) = trimmed.parse::<f64>() {
            if !n.is_finite() {
                return 30;
            }
            if n <= 0.0 {
                return 0;
            }
            return (n.round() as i64).clamp(5, 1440) as u32;
        }
    }
    30
}

pub fn bound_rule_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.chars().take(MAX_STATE_RULE_LEN).collect::<String>().trim().to_string())
        .filter(|s| !s.is_empty())
        .take(MAX_STATE_RULE_ITEMS)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    #[serde(default)]
    pub user_id: Option<serde_json::Value>,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub ho_ten: String,
    #[serde(default)]
    pub ma_dvi_qly: String,
    #[serde(default)]
    pub role_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub username: String,
    pub password: String,
    pub cookie_header: String,
    pub id_token: String,
    pub cmis_token: String,
    pub account: Option<AccountInfo>,
    pub connected: bool,
    pub last_checked_at: Option<String>,
    pub last_login_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collector {
    pub user_name: String,
    pub ho_ten: String,
    #[serde(default)]
    pub ma_dviqly: String,
    #[serde(default)]
    pub is_nhat_tan: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStats {
    #[serde(default)]
    pub total_customers: usize,
    #[serde(default)]
    pub paid_count: usize,
    #[serde(default)]
    pub unpaid_count: usize,
    #[serde(default)]
    pub unpaid_amount: i64,
    #[serde(default)]
    pub khono_total_debts: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateDebtSummary {
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardJob {
    pub id: String,
    pub name: String,
    #[serde(default = "default_dvi")]
    pub ma_dvi_qly: String,
    pub ma_thu_ngan: String,
    pub sheet_url: String,
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub actual_sheet_name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub from_date: String,
    #[serde(default)]
    pub to_date: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_sync_at: Option<String>,
    #[serde(default)]
    pub last_action: Option<String>,
    #[serde(default = "default_idle")]
    pub last_status: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub guard_message: Option<String>,
    #[serde(default)]
    pub stats: Option<JobStats>,
    #[serde(default)]
    pub active_worker: Option<usize>,
    #[serde(default)]
    pub last_zero_check_at: Option<String>,
    #[serde(default)]
    pub last_state_check_ms: Option<i64>,
    #[serde(default)]
    pub state_debt_signature: Option<String>,
    #[serde(default)]
    pub state_debt_summary: Option<StateDebtSummary>,
}

fn default_dvi() -> String {
    "PA23PT".into()
}
fn default_true() -> bool {
    true
}
fn default_idle() -> String {
    "IDLE".into()
}
fn default_interval() -> u32 {
    60
}
fn default_cdp() -> String {
    "http://127.0.0.1:9223".into()
}
fn default_state_wait() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardConfig {
    #[serde(default)]
    pub auto_sync_enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_seconds: u32,
    #[serde(default)]
    pub always_update: bool,
    #[serde(default)]
    pub headless: bool,
    #[serde(default = "default_cdp")]
    pub cdp_url: String,
    #[serde(default = "default_dvi")]
    pub ma_dvi_qly: String,
    #[serde(default)]
    pub chrome_workers: u32,
    #[serde(default = "default_state_wait")]
    pub state_only_interval_minutes: u32,
    #[serde(default)]
    pub state_customer_codes: Vec<String>,
    #[serde(default)]
    pub state_excluded_codes: Vec<String>,
    #[serde(default)]
    pub state_keywords: Vec<String>,
    #[serde(default)]
    pub jobs: Vec<DashboardJob>,
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            auto_sync_enabled: false,
            interval_seconds: 60,
            always_update: false,
            headless: false,
            cdp_url: default_cdp(),
            ma_dvi_qly: default_dvi(),
            chrome_workers: 0,
            state_only_interval_minutes: 30,
            state_customer_codes: vec![],
            state_excluded_codes: vec![],
            state_keywords: vec![],
            jobs: vec![],
        }
    }
}

impl DashboardConfig {
    pub fn state_rules(&self) -> StateCustomerRules {
        StateCustomerRules {
            state_customer_codes: self.state_customer_codes.clone(),
            state_excluded_codes: self.state_excluded_codes.clone(),
            state_keywords: self.state_keywords.clone(),
        }
    }

    pub fn normalize_in_place(&mut self) {
        self.cdp_url = validate_cdp_url(&self.cdp_url).unwrap_or_else(default_cdp);
        self.interval_seconds = self.interval_seconds.clamp(15, 86400);
        self.chrome_workers = self.chrome_workers.min(6);
        self.state_only_interval_minutes = if self.state_only_interval_minutes == 0 {
            0
        } else {
            self.state_only_interval_minutes.clamp(5, 1440)
        };
        self.state_customer_codes =
            bound_rule_list(normalize_string_list(&self.state_customer_codes, true));
        self.state_excluded_codes =
            bound_rule_list(normalize_string_list(&self.state_excluded_codes, true));
        self.state_keywords =
            bound_rule_list(normalize_string_list(&self.state_keywords, false));
        for j in &mut self.jobs {
            j.active_worker = None;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerState {
    pub worker_index: usize,
    pub worker_label: usize,
    pub cdp_port: u16,
    pub display: String,
    pub running_job_id: String,
    pub running_job_name: String,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeState {
    pub cached_collectors: Vec<Collector>,
    pub is_syncing: bool,
    pub current_sync_job_id: Option<String>,
    pub active_sync_job_ids: HashSet<String>,
    pub active_worker_states: HashMap<usize, WorkerState>,
    pub worker_last_tab_keys: HashMap<usize, String>,
    pub last_cycle_at: Option<i64>,
    pub last_account_verified_at: i64,
    pub last_signatures: HashMap<String, String>,
    pub live_logs: VecDeque<LogEntry>,
}

impl RuntimeState {
    pub fn add_log(&mut self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let vn_time = format_vn_time_now();
        let tag = match level {
            "ERROR" => "[ERR]",
            "WARN" => "[WARN]",
            _ => "[INFO]",
        };
        println!("{} {} {}", vn_time, tag, msg);
        self.live_logs.push_front(LogEntry {
            time: vn_time,
            level: level.to_string(),
            message: msg,
        });
        while self.live_logs.len() > 200 {
            self.live_logs.pop_back();
        }
    }
}

pub fn format_vn_time_now() -> String {
    let vn = Utc::now() + chrono::Duration::hours(7);
    vn.format("%H:%M:%S").to_string()
}

pub fn format_vn_datetime_now() -> String {
    let vn = Utc::now() + chrono::Duration::hours(7);
    vn.format("%H:%M:%S %d/%m/%Y").to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RamWorkerLimits {
    pub requested_workers: u32,
    pub effective_workers: usize,
    pub safe_max_by_ram: usize,
    pub total_ram_mb: u64,
    pub free_ram_mb: u64,
    pub cpu_count: usize,
}

fn read_linux_meminfo_mb() -> (u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return (4096, 2048);
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    (total_kb / 1024, avail_kb / 1024)
}

pub fn get_ram_worker_limits(requested_workers: u32) -> RamWorkerLimits {
    let (total_ram_mb, free_ram_mb) = if cfg!(target_os = "linux") {
        read_linux_meminfo_mb()
    } else {
        (8192, 4096)
    };
    let cpu_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let safe_max_by_ram = if cfg!(target_os = "linux") {
        if total_ram_mb >= 7000 {
            6
        } else if total_ram_mb >= 5000 {
            4
        } else if total_ram_mb >= 3000 {
            2
        } else {
            1
        }
    } else {
        1
    };
    let req = requested_workers.min(6);
    let desired = if req > 0 { req as usize } else { safe_max_by_ram };
    let effective_workers = desired.min(safe_max_by_ram).clamp(1, 6);
    RamWorkerLimits {
        requested_workers: req,
        effective_workers,
        safe_max_by_ram,
        total_ram_mb,
        free_ram_mb,
        cpu_count,
    }
}

#[derive(Debug, Clone)]
pub struct WorkerSlot {
    pub worker_index: usize,
    pub worker_label: usize,
    pub cdp_port: u16,
    pub cdp_url: String,
    pub profile_dir: PathBuf,
    pub display: String,
    pub display_num: Option<u32>,
    pub is_primary: bool,
}

pub fn get_worker_slot(root_dir: &Path, cdp_url: &str, worker_index: usize) -> WorkerSlot {
    let safe_cdp = validate_cdp_url(cdp_url).unwrap_or_else(default_cdp);
    let u = url::Url::parse(&safe_cdp).unwrap();
    let host = u.host_str().unwrap_or("127.0.0.1");
    let base_port = u.port().unwrap_or(9223);
    if worker_index == 0 {
        WorkerSlot {
            worker_index: 0,
            worker_label: 1,
            cdp_port: base_port,
            cdp_url: format!("http://{}:{}", host, base_port),
            profile_dir: root_dir.join("chrome-gsheet-profile"),
            display: std::env::var("DISPLAY").unwrap_or_else(|_| ":99".into()),
            display_num: None,
            is_primary: true,
        }
    } else {
        let port = base_port.saturating_add(worker_index as u16);
        let disp_num = 110 + worker_index as u32;
        WorkerSlot {
            worker_index,
            worker_label: worker_index + 1,
            cdp_port: port,
            cdp_url: format!("http://{}:{}", host, port),
            profile_dir: root_dir.join(format!("chrome-gsheet-profile-w{}", worker_index + 1)),
            display: format!(":{}", disp_num),
            display_num: Some(disp_num),
            is_primary: false,
        }
    }
}

pub fn get_job_tab_lock_key(job: &DashboardJob) -> String {
    let sheet_id = extract_sheet_id(&job.sheet_url).unwrap_or_else(|| job.id.clone());
    let tab_name = job.sheet_name.trim().to_lowercase();
    if !tab_name.is_empty() {
        return format!("{}::name={}", sheet_id, tab_name);
    }
    if let Some(gid) = extract_sheet_gid(&job.sheet_url) {
        return format!("{}::gid={}", sheet_id, gid);
    }
    format!("{}::FIRST_TAB", sheet_id)
}

#[cfg(unix)]
pub fn set_mode_600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
pub fn set_mode_600(_path: &Path) {}

pub fn load_session_file(path: &Path, sess: &mut SessionState) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    if let Some(u) = val.get("username").and_then(|v| v.as_str()) {
        if !u.is_empty() {
            sess.username = u.to_string();
        }
    }
    if let Some(p) = val.get("password").and_then(|v| v.as_str()) {
        if !p.is_empty() {
            if let Some(dec) = decrypt_secret(p) {
                if !dec.is_empty() {
                    sess.password = dec;
                }
            }
        }
    }
    if let Some(c) = val.get("cookieHeader").and_then(|v| v.as_str()) {
        sess.cookie_header = c.to_string();
    }
    if let Some(t) = val.get("idToken").and_then(|v| v.as_str()) {
        sess.id_token = t.to_string();
    }
    if let Some(ct) = val.get("cmisToken").and_then(|v| v.as_str()) {
        sess.cmis_token = ct.to_string();
    }
}

pub fn save_session_file(path: &Path, sess: &SessionState) -> std::io::Result<()> {
    let mut existing = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok())
        .unwrap_or_default();
    existing.insert("username".into(), serde_json::Value::String(sess.username.clone()));
    if !sess.password.is_empty() {
        existing.insert(
            "password".into(),
            serde_json::Value::String(encrypt_secret(&sess.password)),
        );
    }
    existing.insert(
        "cookieHeader".into(),
        serde_json::Value::String(sess.cookie_header.clone()),
    );
    existing.insert(
        "idToken".into(),
        serde_json::Value::String(sess.id_token.clone()),
    );
    if !sess.cmis_token.is_empty() {
        existing.insert(
            "cmisToken".into(),
            serde_json::Value::String(sess.cmis_token.clone()),
        );
    }
    existing.insert(
        "updatedAt".into(),
        serde_json::Value::String(Utc::now().to_rfc3339()),
    );

    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), rand::random::<u32>()));
    let json_text = serde_json::to_string_pretty(&existing).unwrap_or_else(|_| "{}".into());
    fs::write(&tmp, json_text)?;
    set_mode_600(&tmp);
    fs::rename(&tmp, path)?;
    set_mode_600(path);
    Ok(())
}

pub fn load_dashboard_config(path: &Path) -> DashboardConfig {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(mut cfg) = serde_json::from_str::<DashboardConfig>(&raw) {
            cfg.normalize_in_place();
            return cfg;
        }
    }
    let cfg = DashboardConfig::default();
    let _ = save_dashboard_config(path, &cfg);
    cfg
}

pub fn save_dashboard_config(path: &Path, cfg: &DashboardConfig) -> std::io::Result<()> {
    let mut clean = cfg.clone();
    for j in &mut clean.jobs {
        j.active_worker = None;
        j.last_zero_check_at = None;
    }
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), rand::random::<u32>()));
    let text = serde_json::to_string_pretty(&clean).unwrap_or_else(|_| "{}".into());
    fs::write(&tmp, text)?;
    set_mode_600(&tmp);
    fs::rename(&tmp, path)?;
    set_mode_600(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdp_url_blocks_ssrf_and_port_overflow() {
        assert_eq!(validate_cdp_url("http://127.0.0.1:9223").as_deref(), Some("http://127.0.0.1:9223"));
        assert_eq!(validate_cdp_url("http://localhost:9223").as_deref(), Some("http://localhost:9223"));
        assert_eq!(validate_cdp_url("http://169.254.169.254:80"), None);
        assert_eq!(validate_cdp_url("http://127.0.0.1:65535"), None);
        assert_eq!(validate_cdp_url("http://user:pass@127.0.0.1:9223"), None);
        assert_eq!(validate_cdp_url("http://[::1]:9223"), None);
    }

    #[test]
    fn sheet_url_blocks_flag_and_scheme_injection() {
        assert!(normalize_google_sheet_url("https://docs.google.com/spreadsheets/d/14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w/edit#gid=123").is_some());
        assert_eq!(normalize_google_sheet_url("--gpu-launcher=id"), None);
        assert_eq!(normalize_google_sheet_url("javascript:alert(1)"), None);
        assert_eq!(normalize_google_sheet_url("https://evil.com/spreadsheets/d/12345678901234"), None);
    }
}

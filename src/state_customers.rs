//! Nhận diện nhóm Khách hàng Nhà nước / Giải ngân qua Kho bạc (`STATE_ONLY`).
//! Tương thích 100% logic với `state-customers.mjs`.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use unicode_normalization::UnicodeNormalization;

static SPLIT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\r\n,;]+").unwrap());
static MULTI_WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

static PRIVATE_EXCLUSION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:tư thục|dân lập|tư nhân|hộ kinh doanh|\bcty\b|\bcông ty tnhh\b|\bcông ty cp\b)").unwrap()
});

static BUILTIN_STATE_AGENCY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?i)(?:",
        r"\bubnd\b|ủy ban nhân dân|uỷ ban nhân dân|hội đồng nhân dân|\bhđnd\b|",
        r"đảng ủy|đảng uỷ|mặt trận tổ quốc|\bmttq\b|",
        r"trường\s+(?:mầm non|tiểu học|thcs|thpt|trung học|mẫu giáo|chính trị|phổ thông|cấp\s*[123]|ptcs|ptth)|",
        r"trạm y tế|\bttyt\b|trung tâm y tế|bệnh viện|",
        r"công an\s+(?:xã|thị trấn|huyện|tỉnh|phường)|trụ sở công an|",
        r"ban chỉ huy quân sự|bch quân sự|kho bạc|",
        r"chi cục\s+(?:thuế|thống kê|thi hành án|kiểm lâm|dân số|thú y|dự trữ|hải quan|quản lý)|",
        r"hạt kiểm lâm|tòa án|viện kiểm sát|bảo hiểm xã hội|",
        r"phòng\s+(?:giáo dục|tài chính|nội vụ|lao động|nông nghiệp|tư pháp|văn hóa|kinh tế|y tế|tài nguyên|giao thông|thanh tra)|",
        r"trung tâm\s+(?:giống|văn hóa|chính trị|giáo dục|hành chính|phục vụ|kỹ thuật|bảo trợ)|",
        r"ban quản lý\s+(?:dự án|rừng|di tích|nghĩa trang)",
        r")"
    ))
    .unwrap()
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateCustomerRules {
    #[serde(default)]
    pub state_customer_codes: Vec<String>,
    #[serde(default)]
    pub state_excluded_codes: Vec<String>,
    #[serde(default)]
    pub state_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpaidCustomer {
    pub ma_kh: String,
    pub ten_kh: String,
    pub amount: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtRecord {
    #[serde(default, alias = "maKh")]
    pub ma_kh: String,
    #[serde(default, alias = "tenKh")]
    pub ten_kh: String,
    #[serde(default, alias = "tongTien")]
    pub tong_tien: f64,
    #[serde(default, alias = "soDienThoai")]
    pub so_dien_thoai: Option<String>,
    #[serde(default, alias = "soDthoai")]
    pub so_dthoai: Option<String>,
    #[serde(default, alias = "diaChi")]
    pub dia_chi: Option<String>,
    #[serde(default, alias = "diaChiSuDungDien")]
    pub dia_chi_su_dung_dien: Option<String>,
    #[serde(default, alias = "maSoGcs")]
    pub ma_so_gcs: Option<String>,
    #[serde(default, alias = "tenTram")]
    pub ten_tram: Option<String>,
    #[serde(default, alias = "soCot")]
    pub so_cot: Option<String>,
    #[serde(default, alias = "idHoaDon")]
    pub id_hoa_don: Option<serde_json::Value>,
    #[serde(default, alias = "ky")]
    pub ky: Option<serde_json::Value>,
    #[serde(default, alias = "thang")]
    pub thang: Option<serde_json::Value>,
    #[serde(default, alias = "nam")]
    pub nam: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpaidDebtScope {
    pub only_state_debt: bool,
    pub state_unpaid_count: usize,
    pub regular_unpaid_count: usize,
    pub state_customer_names: Vec<String>,
    pub state_customer_codes: Vec<String>,
    pub khono_debt_signature: String,
}

pub fn normalize_string_list(items: &[String], uppercase: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in items {
        for part in SPLIT_RE.split(raw) {
            let nfc: String = part.nfc().collect();
            let collapsed = MULTI_WS_RE.replace_all(nfc.trim(), " ");
            let clean = collapsed.trim();
            if clean.is_empty() {
                continue;
            }
            let final_val = if uppercase {
                clean.to_uppercase()
            } else {
                clean.to_lowercase()
            };
            if seen.insert(final_val.clone()) {
                out.push(final_val);
            }
        }
    }
    out
}

pub fn normalize_string_list_from_value(val: &serde_json::Value, uppercase: bool) -> Vec<String> {
    match val {
        serde_json::Value::Array(arr) => {
            let raw: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            normalize_string_list(&raw, uppercase)
        }
        serde_json::Value::String(s) => normalize_string_list(&[s.clone()], uppercase),
        _ => Vec::new(),
    }
}

pub fn is_state_treasury_customer(ma_kh: &str, ten_kh: &str, rules: &StateCustomerRules) -> bool {
    let code = ma_kh.trim().to_uppercase();
    if code.is_empty() {
        return false;
    }
    let excluded = normalize_string_list(&rules.state_excluded_codes, true);
    if excluded.iter().any(|c| c == &code) {
        return false;
    }
    let custom_codes = normalize_string_list(&rules.state_customer_codes, true);
    if custom_codes.iter().any(|c| c == &code) {
        return true;
    }
    let nfc_name: String = ten_kh.nfc().collect();
    let normalized_name = MULTI_WS_RE.replace_all(nfc_name.trim(), " ").trim().to_string();
    if normalized_name.is_empty() {
        return false;
    }
    let custom_kws = normalize_string_list(&rules.state_keywords, false);
    let lower_name = normalized_name.to_lowercase();
    for kw in &custom_kws {
        if lower_name.contains(kw) {
            return true;
        }
    }
    if PRIVATE_EXCLUSION_RE.is_match(&normalized_name) {
        return false;
    }
    BUILTIN_STATE_AGENCY_RE.is_match(&normalized_name)
}

pub fn compute_debt_records_signature(debt_records: &[DebtRecord]) -> String {
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for r in debt_records {
        let key = r.ma_kh.trim().to_uppercase();
        if key.is_empty() {
            continue;
        }
        let amt = r.tong_tien.round() as i64;
        if amt <= 0 {
            continue;
        }
        *totals.entry(key).or_insert(0) += amt;
    }
    if totals.is_empty() {
        return "EMPTY".to_string();
    }
    let joined: Vec<String> = totals.iter().map(|(k, v)| format!("{}:{}", k, v)).collect();
    let mut hasher = Sha256::new();
    hasher.update(joined.join("|").as_bytes());
    let full = hex::encode(hasher.finalize());
    full[..24].to_string()
}

pub fn classify_unpaid_debt_scope(
    unpaid_customers: &[UnpaidCustomer],
    debt_records: &[DebtRecord],
    rules: &StateCustomerRules,
) -> UnpaidDebtScope {
    let mut unique_unpaid: BTreeMap<String, UnpaidCustomer> = BTreeMap::new();
    for c in unpaid_customers {
        let code = c.ma_kh.trim().to_uppercase();
        if code.is_empty() {
            continue;
        }
        unique_unpaid
            .entry(code.clone())
            .and_modify(|e| {
                if e.ten_kh.is_empty() && !c.ten_kh.trim().is_empty() {
                    e.ten_kh = c.ten_kh.trim().to_string();
                }
            })
            .or_insert_with(|| UnpaidCustomer {
                ma_kh: code,
                ten_kh: c.ten_kh.trim().to_string(),
                amount: c.amount,
            });
    }

    let mut state_unpaid_count = 0usize;
    let mut regular_unpaid_count = 0usize;
    let mut state_customer_names = Vec::new();
    let mut state_customer_codes = Vec::new();

    for cust in unique_unpaid.values() {
        if is_state_treasury_customer(&cust.ma_kh, &cust.ten_kh, rules) {
            state_unpaid_count += 1;
            if state_customer_codes.len() < 20 {
                state_customer_codes.push(cust.ma_kh.clone());
            }
            if state_customer_names.len() < 6 {
                state_customer_names.push(if cust.ten_kh.is_empty() {
                    cust.ma_kh.clone()
                } else {
                    cust.ten_kh.clone()
                });
            }
        } else {
            regular_unpaid_count += 1;
        }
    }

    let mut khono_all_state = true;
    for r in debt_records {
        let code = r.ma_kh.trim().to_uppercase();
        if code.is_empty() || (r.tong_tien.round() as i64) <= 0 {
            continue;
        }
        if !unique_unpaid.contains_key(&code)
            && !is_state_treasury_customer(&code, &r.ten_kh, rules)
        {
            khono_all_state = false;
            break;
        }
    }

    let only_state_debt = !unique_unpaid.is_empty()
        && regular_unpaid_count == 0
        && state_unpaid_count > 0
        && khono_all_state;

    UnpaidDebtScope {
        only_state_debt,
        state_unpaid_count,
        regular_unpaid_count,
        state_customer_names,
        state_customer_codes,
        khono_debt_signature: compute_debt_records_signature(debt_records),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_real_agencies_and_rejects_personal_names() {
        let rules = StateCustomerRules::default();
        assert!(is_state_treasury_customer("PA23PT0001", "UBND xã Nhật Tân", &rules));
        assert!(is_state_treasury_customer("PA23PT0002", "Trường Tiểu học Trần Cao", &rules));
        assert!(is_state_treasury_customer("PA23PT0003", "Kho bạc Nhà nước huyện", &rules));
        assert!(!is_state_treasury_customer("PA23PT0004", "Nguyễn Văn Trường", &rules));
        assert!(!is_state_treasury_customer("PA23PT0005", "Trường mầm non tư thục Hoa Mai", &rules));
        assert!(!is_state_treasury_customer("PA23PT0006", "Công ty TNHH Bình Minh", &rules));
    }

    #[test]
    fn signature_is_stable_regardless_of_order() {
        let d1 = vec![
            DebtRecord { ma_kh: "PA2".into(), ten_kh: "".into(), tong_tien: 200.0, ..default_debt() },
            DebtRecord { ma_kh: "pa1".into(), ten_kh: "".into(), tong_tien: 100.0, ..default_debt() },
        ];
        let d2 = vec![
            DebtRecord { ma_kh: "PA1".into(), ten_kh: "".into(), tong_tien: 100.0, ..default_debt() },
            DebtRecord { ma_kh: "PA2".into(), ten_kh: "".into(), tong_tien: 200.0, ..default_debt() },
        ];
        assert_eq!(compute_debt_records_signature(&d1), compute_debt_records_signature(&d2));
        assert_eq!(compute_debt_records_signature(&[]), "EMPTY");
    }

    fn default_debt() -> DebtRecord {
        DebtRecord {
            ma_kh: String::new(),
            ten_kh: String::new(),
            tong_tien: 0.0,
            so_dien_thoai: None,
            so_dthoai: None,
            dia_chi: None,
            dia_chi_su_dung_dien: None,
            ma_so_gcs: None,
            ten_tram: None,
            so_cot: None,
            id_hoa_don: None,
            ky: None,
            thang: None,
            nam: None,
        }
    }
}

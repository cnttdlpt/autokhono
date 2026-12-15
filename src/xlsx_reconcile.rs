//! Engine đọc/phân tích file `.xlsx`, tính toán đối soát Delta, chèn theo Sổ GCS,
//! khóa bảo vệ quyết toán (`SETTLED_GUARD` / `RECONCILED_SETTLED_TCTH`),
//! kiểm tra khối thống kê `O1:S2` & sức khỏe biểu đồ tròn, và gom dải ô TSV.

use crate::khono_client::PaidTcthRecord;
use crate::state::{format_vn_datetime_now, DashboardJob};
use crate::state_customers::{
    classify_unpaid_debt_scope, DebtRecord, StateCustomerRules, UnpaidCustomer, UnpaidDebtScope,
};
use calamine::{Data, Reader, Xlsx};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

pub const STATS_HEADER_TITLE: &str = "Trạng thái";
pub const STATS_ROW2_TITLE: &str = "Số KH";
pub const STATS_DEBT_HEADER: &str = "Tiền còn nợ (đ)";
pub const PAID_ROW_FILL_RGB: &str = "rgb(182, 215, 168)";
pub const CLEAR_ROW_FILL_RGB: &str = "rgb(255, 255, 255)";
pub const DUP_PHONE_FILL_RGB: &str = "rgb(255, 242, 204)";

static FORMULA_START_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*[=+\-@]").unwrap());
static PHONE_ZERO_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^0\d+$").unwrap());
static EVN_CODE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^P[A-Z0-9]{10,13}$").unwrap());
static XML_TAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"([A-Za-z0-9_:\-]+)="([^"]*)""#).unwrap());
static REL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<Relationship\s+([^>]+)/?\s*>").unwrap());
static SHEET_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<sheet\s+([^>]+)/?\s*>").unwrap());
static NUMFMT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<numFmt\s+([^>]+)/?\s*>").unwrap());
static CELLXFS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<cellXfs\b[^>]*>(.*?)</cellXfs>").unwrap());
static FILLS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<fills\b[^>]*>(.*?)</fills>").unwrap());
static FILL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<fill\b[^>]*>(.*?)</fill>").unwrap());
static XF_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<xf\s+([^>]+)(?:/>|>)").unwrap());
static ROW2_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?s)<row\b[^>]*\br="2"[^>]*>(.*?)</row>"#).unwrap());
static CELL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<c\s+([^>]+)>").unwrap());
static CHART_REF_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"<c:chart\b[^>]*r:id="([^"]+)""#).unwrap());
static CHART_TITLE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<c:title>(.*?)</c:title>").unwrap());
static CHART_AT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<a:t>(.*?)</a:t>").unwrap());
static CHART_F_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<c:f>(.*?)</c:f>").unwrap());
static VN_DATETIME_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\d{1,2})-(\d{1,2})-(\d{4})(?:\s+(\d{1,2}):(\d{1,2}):(\d{1,2}))?$").unwrap()
});

pub fn col_index_to_letter(zero_based: usize) -> String {
    let mut s = String::new();
    let mut n = zero_based + 1;
    while n > 0 {
        let rem = (n - 1) % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

pub fn to_tsv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.replace(['\r', '\n', '\t'], " "))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Chống Formula / CSV Injection (`=`, `+`, `-`, `@` kể cả khi có khoảng trắng / xuống dòng phía trước).
pub fn sanitize_formula_text(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if FORMULA_START_RE.is_match(raw) {
        format!("'{}", raw)
    } else {
        raw.to_string()
    }
}

pub fn format_phone_for_sheet(raw_phone: &str) -> String {
    let s = raw_phone.trim();
    if s.is_empty() {
        return String::new();
    }
    if PHONE_ZERO_RE.is_match(s) || FORMULA_START_RE.is_match(s) {
        format!("'{}", s)
    } else {
        s.to_string()
    }
}

pub fn format_text_cell_for_sheet(raw_val: &str) -> String {
    let s = raw_val.trim();
    if s.is_empty() {
        return String::new();
    }
    format!("'{}", s)
}

pub fn format_vn_number(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    let rev: String = out.chars().rev().collect();
    if neg {
        format!("-{}", rev)
    } else {
        rev
    }
}

pub fn build_summary_banner(
    collector_name: &str,
    collector_code: &str,
    paid_count: usize,
    unpaid_count: usize,
    total_unpaid_amount: i64,
    now_str: &str,
) -> String {
    let total = paid_count + unpaid_count;
    let label = if !collector_name.is_empty() {
        if !collector_code.is_empty() {
            format!("{} ({})", collector_name.to_uppercase(), collector_code)
        } else {
            collector_name.to_uppercase()
        }
    } else {
        "ĐỐI SOÁT KHO NỢ".to_string()
    };
    format!(
        "{} | Đã đóng: {}/{} KH | Còn nợ: {} KH ({} đ) | Cập nhật: {}",
        label,
        paid_count,
        total,
        unpaid_count,
        format_vn_number(total_unpaid_amount),
        now_str
    )
}

pub fn parse_sheet_money(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            return Some(f.round() as i64);
        }
    }
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if cleaned.is_empty() || cleaned == "-" {
        return None;
    }
    cleaned.parse::<i64>().ok()
}

/// So sánh chuỗi tự nhiên theo số (tương đương `Intl.Collator('vi', { numeric: true, sensitivity: 'base' })`).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let a_low = a.to_lowercase();
    let b_low = b.to_lowercase();
    let mut ia = a_low.chars().peekable();
    let mut ib = b_low.chars().peekable();
    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(&c) = ia.peek() {
                    if c.is_ascii_digit() {
                        na.push(c);
                        ia.next();
                    } else {
                        break;
                    }
                }
                let mut nb = String::new();
                while let Some(&c) = ib.peek() {
                    if c.is_ascii_digit() {
                        nb.push(c);
                        ib.next();
                    } else {
                        break;
                    }
                }
                let va: u128 = na.parse().unwrap_or(0);
                let vb: u128 = nb.parse().unwrap_or(0);
                match va.cmp(&vb) {
                    std::cmp::Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(_), Some(_)) => {
                let ca = ia.next().unwrap();
                let cb = ib.next().unwrap();
                if ca != cb {
                    return ca.cmp(&cb);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetectedColumns {
    pub header_row_index: usize,
    pub ma_kh_col_index: Option<usize>,
    pub ten_kh_col_index: Option<usize>,
    pub dia_chi_col_index: Option<usize>,
}

pub fn detect_customer_columns(rows: &[Vec<String>]) -> DetectedColumns {
    let mut header_row_index = 0usize;
    let mut ma_kh_col = None;
    let mut ten_kh_col = None;
    let mut dia_chi_col = None;

    for (r, row) in rows.iter().take(15).enumerate() {
        for (c, raw) in row.iter().enumerate() {
            let cell = raw.trim().to_lowercase();
            if matches!(
                cell.as_str(),
                "mã kh" | "ma kh" | "makh" | "mã khách hàng" | "ma khach hang" | "mã đối tượng" | "makhang"
            ) {
                header_row_index = r;
                ma_kh_col = Some(c);
            } else if matches!(
                cell.as_str(),
                "tên kh" | "ten kh" | "tên khách hàng" | "ten khach hang" | "họ tên" | "họ và tên" | "khách hàng"
            ) {
                ten_kh_col = Some(c);
            } else if matches!(
                cell.as_str(),
                "địa chỉ" | "dia chi" | "địa chỉ khách hàng" | "dia chi khach hang" | "địa chỉ sd" | "trạm" | "tba"
            ) {
                dia_chi_col = Some(c);
            }
        }
        if ma_kh_col.is_some() {
            break;
        }
    }

    if ma_kh_col.is_none() {
        'outer: for (r, row) in rows.iter().take(25).enumerate() {
            for (c, raw) in row.iter().enumerate() {
                if EVN_CODE_RE.is_match(raw.trim()) {
                    ma_kh_col = Some(c);
                    header_row_index = r.saturating_sub(1);
                    break 'outer;
                }
            }
        }
    }

    DetectedColumns {
        header_row_index,
        ma_kh_col_index: ma_kh_col,
        ten_kh_col_index: ten_kh_col,
        dia_chi_col_index: dia_chi_col,
    }
}

pub fn find_compact_total_column(header_row: &[String]) -> Option<usize> {
    for (c, raw) in header_row.iter().enumerate() {
        let h = raw.trim().to_lowercase();
        if h == "tổng tiền"
            || h.starts_with("tổng tiền")
            || h.starts_with("tong tien")
            || h == "số tiền còn nợ"
        {
            return Some(c);
        }
    }
    None
}

pub fn find_book_and_pole_cols(header_row: &[String]) -> (Option<usize>, Option<usize>) {
    let mut ma_so = None;
    let mut so_cot = None;
    for (c, raw) in header_row.iter().enumerate() {
        let low = raw.trim().to_lowercase();
        if ma_so.is_none() && (low.contains("mã sổ") || low.contains("ma so")) {
            ma_so = Some(c);
        }
        if so_cot.is_none() && (low.contains("số cột") || low.contains("so cot")) {
            so_cot = Some(c);
        }
    }
    (ma_so, so_cot)
}

#[derive(Debug, Clone)]
pub struct CompactColConfig {
    pub ma_kh_col_letter: String,
    pub total_col_letter: String,
    pub phone_col_letter: String,
    pub end_col_letter: String,
}

pub fn resolve_compact_column_letters(header_row: &[String], fallback_total_col: &str) -> CompactColConfig {
    let mut ma_kh_idx = None;
    let mut total_idx = None;
    let mut phone_idx = None;
    for (c, raw) in header_row.iter().enumerate() {
        let h = raw.trim().to_lowercase();
        if ma_kh_idx.is_none()
            && matches!(h.as_str(), "mã khách hàng" | "ma khach hang" | "mã kh" | "ma kh")
        {
            ma_kh_idx = Some(c);
        }
        if total_idx.is_none()
            && (h == "tổng tiền" || h.starts_with("tổng tiền") || h.starts_with("tong tien"))
        {
            total_idx = Some(c);
        }
        if phone_idx.is_none()
            && (h.contains("điện thoại") || h.contains("dien thoai") || h == "sđt" || h == "sdt")
        {
            phone_idx = Some(c);
        }
    }
    let end_idx = header_row
        .len()
        .saturating_sub(1)
        .max(total_idx.unwrap_or(5))
        .max(8);
    CompactColConfig {
        ma_kh_col_letter: ma_kh_idx.map(col_index_to_letter).unwrap_or_else(|| "C".into()),
        total_col_letter: total_idx
            .map(col_index_to_letter)
            .unwrap_or_else(|| fallback_total_col.to_string()),
        phone_col_letter: phone_idx.map(col_index_to_letter).unwrap_or_else(|| "G".into()),
        end_col_letter: col_index_to_letter(end_idx),
    }
}

#[derive(Debug, Clone)]
pub struct StatsBlockLayout {
    pub existing_stats_col: Option<usize>,
    pub has_stats_block: bool,
    pub stats_col_idx: usize,
    pub stats_clear_to_col_idx: usize,
    pub customer_max_col: usize,
    pub customer_header_row: Vec<String>,
}

pub fn detect_stats_block_layout(rows: &[Vec<String>], header_row_index: usize) -> StatsBlockLayout {
    let banner_row = rows
        .get(header_row_index.saturating_sub(1))
        .map(|r| r.as_slice())
        .unwrap_or(&[]);
    let raw_header_row = rows
        .get(header_row_index)
        .map(|r| r.as_slice())
        .unwrap_or(&[]);

    let mut existing_stats_col = None;
    let max_scan = banner_row.len().max(raw_header_row.len());
    for c in 10..max_scan {
        let b = banner_row.get(c).map(|s| s.trim()).unwrap_or("");
        let h = raw_header_row.get(c).map(|s| s.trim()).unwrap_or("");
        if b == STATS_HEADER_TITLE || h == STATS_ROW2_TITLE {
            existing_stats_col = Some(c);
            break;
        }
    }

    let mut customer_max_col = 9usize;
    let col_cap = existing_stats_col.unwrap_or(usize::MAX);
    for row in rows.iter().skip(header_row_index) {
        let limit = row.len().min(col_cap);
        for c in (0..limit).rev() {
            if !row[c].trim().is_empty() {
                if c + 1 > customer_max_col {
                    customer_max_col = c + 1;
                }
                break;
            }
        }
    }

    let mut trimmed_header: Vec<String> = match existing_stats_col {
        Some(sc) => raw_header_row.iter().take(sc).cloned().collect(),
        None => raw_header_row.to_vec(),
    };
    while trimmed_header.len() > 9 {
        if trimmed_header.last().map(|s| s.trim().is_empty()).unwrap_or(true) {
            trimmed_header.pop();
        } else {
            break;
        }
    }

    fn get_cell(row: &[String], idx: usize) -> &str {
        row.get(idx).map(|s| s.trim()).unwrap_or("")
    }
    let has_stats_block = match existing_stats_col {
        Some(sc) => {
            get_cell(banner_row, sc) == STATS_HEADER_TITLE
                && get_cell(banner_row, sc + 1) == "Đã đóng"
                && get_cell(banner_row, sc + 2) == "Còn nợ"
                && get_cell(raw_header_row, sc) == STATS_ROW2_TITLE
                && !get_cell(raw_header_row, sc + 1).is_empty()
                && !get_cell(raw_header_row, sc + 2).is_empty()
                && get_cell(banner_row, sc + 4) == STATS_DEBT_HEADER
                && !get_cell(raw_header_row, sc + 4).is_empty()
        }
        None => false,
    };

    let stats_col_idx = if has_stats_block {
        existing_stats_col.unwrap()
    } else {
        14usize.max(customer_max_col + 1)
    };
    let stats_clear_to_col_idx = match existing_stats_col {
        Some(sc) if !has_stats_block => (stats_col_idx + 4).max(sc + 4),
        _ => stats_col_idx + 4,
    };

    StatsBlockLayout {
        existing_stats_col,
        has_stats_block,
        stats_col_idx,
        stats_clear_to_col_idx,
        customer_max_col,
        customer_header_row: trimmed_header,
    }
}

// ===========================================================================
// Đọc .xlsx + phân tích XML chart & màu nền ô (thay thế SheetJS + zip reader)
// ===========================================================================

fn decode_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn parse_xml_attrs(attr_str: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for cap in XML_TAG_RE.captures_iter(attr_str) {
        map.insert(cap[1].to_string(), decode_xml_entities(&cap[2]));
    }
    map
}

fn norm_zip_target(base_dir: &str, target: &str) -> String {
    let joined = if let Some(stripped) = target.strip_prefix('/') {
        stripped.to_string()
    } else if base_dir.is_empty() {
        target.to_string()
    } else {
        format!("{}/{}", base_dir, target)
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn is_integer_thousands_numfmt(num_fmt_id: &str, format_code: &str) -> bool {
    let id = num_fmt_id.trim();
    if matches!(id, "3" | "37" | "38") {
        return true;
    }
    if format_code.is_empty() {
        return false;
    }
    let first_section = format_code.split(';').next().unwrap_or("");
    let no_quotes = Regex::new(r#""[^"]*""#).unwrap().replace_all(first_section, "");
    if no_quotes.contains(".0") && !no_quotes.contains("#.##0") {
        return false;
    }
    no_quotes.contains("#,##0") || no_quotes.contains("#.##0") || no_quotes.contains("# ##0")
}

#[derive(Debug, Clone)]
pub struct ChartMeta {
    pub chart_type: String,
    pub title: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Row2StyleMeta {
    pub is_integer_thousands: bool,
}

#[derive(Debug, Clone)]
pub struct TabMeta {
    pub row2_styles: HashMap<String, Row2StyleMeta>,
    pub charts: Vec<ChartMeta>,
    pub colored_cells: HashSet<String>,
}

#[derive(Debug, Clone)]
pub struct WorkbookMeta {
    pub by_sheet_name: HashMap<String, TabMeta>,
}

pub fn inspect_xlsx_workbook_meta(xlsx_bytes: &[u8]) -> Option<WorkbookMeta> {
    let cursor = Cursor::new(xlsx_bytes);
    let mut archive = ZipArchive::new(cursor).ok()?;

    let mut read_entry = |name: &str| -> Option<String> {
        let mut file = archive.by_name(name).ok()?;
        let mut buf = String::new();
        file.read_to_string(&mut buf).ok()?;
        Some(buf)
    };

    let wb_xml = read_entry("xl/workbook.xml")?;
    let wb_rels_xml = read_entry("xl/_rels/workbook.xml.rels")?;

    let mut wb_rels = HashMap::new();
    for cap in REL_RE.captures_iter(&wb_rels_xml) {
        let attrs = parse_xml_attrs(&cap[1]);
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            wb_rels.insert(id.clone(), norm_zip_target("xl", target));
        }
    }

    let mut num_fmt_codes: HashMap<String, String> = HashMap::new();
    let mut xf_num_fmt_ids: Vec<String> = Vec::new();
    let mut xf_fill_ids: Vec<usize> = Vec::new();
    let mut colored_fill_ids: HashSet<usize> = HashSet::new();

    if let Some(styles_xml) = read_entry("xl/styles.xml") {
        for cap in NUMFMT_RE.captures_iter(&styles_xml) {
            let attrs = parse_xml_attrs(&cap[1]);
            if let (Some(id), Some(code)) = (attrs.get("numFmtId"), attrs.get("formatCode")) {
                num_fmt_codes.insert(id.clone(), code.clone());
            }
        }
        if let Some(fills_cap) = FILLS_RE.captures(&styles_xml) {
            for (idx, fcap) in FILL_RE.captures_iter(&fills_cap[1]).enumerate() {
                let inner = &fcap[1];
                if inner.contains("fgColor") || inner.contains("bgColor") {
                    let low = inner.to_uppercase();
                    if !low.contains("RGB=\"FFFFFFFF\"")
                        && !low.contains("RGB=\"00000000\"")
                        && !low.contains("RGB=\"FF000000\"")
                        && (low.contains("RGB=") || low.contains("THEME="))
                    {
                        colored_fill_ids.insert(idx);
                    }
                }
            }
        }
        if let Some(cx_cap) = CELLXFS_RE.captures(&styles_xml) {
            for cap in XF_RE.captures_iter(&cx_cap[1]) {
                let attrs = parse_xml_attrs(&cap[1]);
                xf_num_fmt_ids.push(attrs.get("numFmtId").cloned().unwrap_or_else(|| "0".into()));
                let fid = attrs
                    .get("fillId")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                xf_fill_ids.push(fid);
            }
        }
    }

    let mut by_sheet_name = HashMap::new();
    for cap in SHEET_RE.captures_iter(&wb_xml) {
        let attrs = parse_xml_attrs(&cap[1]);
        let Some(sheet_name) = attrs.get("name").cloned() else {
            continue;
        };
        let rid = attrs.get("r:id").or_else(|| attrs.get("id"));
        let Some(sheet_path) = rid.and_then(|r| wb_rels.get(r)).cloned() else {
            continue;
        };

        let mut row2_styles = HashMap::new();
        let mut colored_cells = HashSet::new();

        if let Some(sheet_xml) = read_entry(&sheet_path) {
            if let Some(r2_cap) = ROW2_RE.captures(&sheet_xml) {
                for ccap in CELL_RE.captures_iter(&r2_cap[1]) {
                    let cattrs = parse_xml_attrs(&ccap[1]);
                    if let Some(cell_ref) = cattrs.get("r") {
                        let xf_idx = cattrs
                            .get("s")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(0);
                        let num_fmt_id = xf_num_fmt_ids.get(xf_idx).map(|s| s.as_str()).unwrap_or("0");
                        let fmt_code = num_fmt_codes.get(num_fmt_id).map(|s| s.as_str()).unwrap_or("");
                        row2_styles.insert(
                            cell_ref.clone(),
                            Row2StyleMeta {
                                is_integer_thousands: is_integer_thousands_numfmt(num_fmt_id, fmt_code),
                            },
                        );
                    }
                }
            }
            for ccap in CELL_RE.captures_iter(&sheet_xml) {
                let cattrs = parse_xml_attrs(&ccap[1]);
                if let (Some(cell_ref), Some(s_str)) = (cattrs.get("r"), cattrs.get("s")) {
                    if let Ok(xf_idx) = s_str.parse::<usize>() {
                        if let Some(&fill_id) = xf_fill_ids.get(xf_idx) {
                            if colored_fill_ids.contains(&fill_id) {
                                colored_cells.insert(cell_ref.clone());
                            }
                        }
                    }
                }
            }
        }

        let mut charts = Vec::new();
        let sheet_rels_path = format!(
            "{}.rels",
            sheet_path.replace("xl/worksheets/", "xl/worksheets/_rels/")
        );
        if let Some(srels_xml) = read_entry(&sheet_rels_path) {
            for rcap in REL_RE.captures_iter(&srels_xml) {
                let rattrs = parse_xml_attrs(&rcap[1]);
                if !rattrs.get("Type").map(|t| t.contains("drawing")).unwrap_or(false) {
                    continue;
                }
                let Some(target) = rattrs.get("Target") else {
                    continue;
                };
                let drw_path = norm_zip_target("xl/worksheets", target);
                let Some(drw_xml) = read_entry(&drw_path) else {
                    continue;
                };
                if !drw_xml.contains("<c:chart") {
                    continue;
                }
                let drw_rels_path = format!(
                    "{}.rels",
                    drw_path.replace("xl/drawings/", "xl/drawings/_rels/")
                );
                let Some(drels_xml) = read_entry(&drw_rels_path) else {
                    continue;
                };
                let mut drw_rels = HashMap::new();
                for dcap in REL_RE.captures_iter(&drels_xml) {
                    let dattrs = parse_xml_attrs(&dcap[1]);
                    if let (Some(id), Some(dt)) = (dattrs.get("Id"), dattrs.get("Target")) {
                        drw_rels.insert(id.clone(), norm_zip_target("xl/drawings", dt));
                    }
                }
                for ccap in CHART_REF_RE.captures_iter(&drw_xml) {
                    let cid = decode_xml_entities(&ccap[1]);
                    let Some(cpath) = drw_rels.get(&cid) else {
                        continue;
                    };
                    let Some(cxml) = read_entry(cpath) else {
                        continue;
                    };
                    let chart_type = if cxml.contains("<c:pieChart") || cxml.contains("<c:pie3DChart") {
                        "pie"
                    } else if cxml.contains("<c:barChart") || cxml.contains("<c:bar3DChart") {
                        "bar"
                    } else {
                        "other"
                    }
                    .to_string();
                    let title = CHART_TITLE_RE
                        .captures(&cxml)
                        .map(|tcap| {
                            CHART_AT_RE
                                .captures_iter(&tcap[1])
                                .map(|a| decode_xml_entities(&a[1]))
                                .collect::<String>()
                        })
                        .unwrap_or_default();
                    let refs: Vec<String> = CHART_F_RE
                        .captures_iter(&cxml)
                        .map(|f| decode_xml_entities(&f[1]))
                        .collect();
                    charts.push(ChartMeta {
                        chart_type,
                        title,
                        refs,
                    });
                }
            }
        }

        by_sheet_name.insert(
            sheet_name,
            TabMeta {
                row2_styles,
                charts,
                colored_cells,
            },
        );
    }

    Some(WorkbookMeta { by_sheet_name })
}

pub fn is_stats_pie_chart_valid(chart: &ChartMeta, stats_col_idx: usize) -> bool {
    if chart.chart_type != "pie" {
        return false;
    }
    let low_title = chart.title.to_lowercase();
    if low_title.contains("so với") || low_title.contains(" vs") {
        return false;
    }
    let paid_col = col_index_to_letter(stats_col_idx + 1);
    let unpaid_col = col_index_to_letter(stats_col_idx + 2);
    if chart.refs.iter().any(|f| f.to_uppercase().ends_with("$Z$3")) {
        return false;
    }
    let pat1 = format!("${}$2:${}$2", paid_col, unpaid_col);
    let pat2 = format!("${}$1:${}$2", paid_col, unpaid_col);
    chart
        .refs
        .iter()
        .any(|f| f.contains(&pat1) || f.contains(&pat2))
}

#[derive(Debug, Clone, Default)]
pub struct ChartHealth {
    pub checked_from_xlsx: bool,
    pub needs_debt_format: bool,
    pub needs_chart_repair: bool,
    pub chart_count: usize,
}

pub fn evaluate_tab_stats_and_chart_health(
    sheet_name: &str,
    wb_meta: Option<&WorkbookMeta>,
    stats_col_idx: usize,
    has_stats_block: bool,
) -> ChartHealth {
    let Some(meta) = wb_meta else {
        return ChartHealth::default();
    };
    let Some(tab) = meta.by_sheet_name.get(sheet_name) else {
        return ChartHealth::default();
    };
    let debt_ref = format!("{}2", col_index_to_letter(stats_col_idx + 4));
    let needs_debt_format = if has_stats_block {
        !tab.row2_styles
            .get(&debt_ref)
            .map(|s| s.is_integer_thousands)
            .unwrap_or(false)
    } else {
        true
    };
    let needs_chart_repair =
        tab.charts.len() != 1 || !is_stats_pie_chart_valid(&tab.charts[0], stats_col_idx);
    ChartHealth {
        checked_from_xlsx: true,
        needs_debt_format,
        needs_chart_repair,
        chart_count: tab.charts.len(),
    }
}

/// Đọc toàn bộ dòng văn bản của 1 tab trong file `.xlsx` từ buffer bytes.
pub fn read_xlsx_sheet_rows(
    xlsx_bytes: &[u8],
    requested_sheet_name: Option<&str>,
) -> Result<(String, Vec<Vec<String>>), String> {
    let cursor = Cursor::new(xlsx_bytes);
    let mut workbook: Xlsx<_> =
        Xlsx::new(cursor).map_err(|e| format!("Không đọc được file .xlsx: {}", e))?;
    let names = workbook.sheet_names().to_vec();
    if names.is_empty() {
        return Err("File Google Sheet không có tab nào.".into());
    }
    let chosen = if let Some(req) = requested_sheet_name.filter(|s| !s.trim().is_empty()) {
        let req_low = req.trim().to_lowercase();
        names
            .iter()
            .find(|n| n.trim().to_lowercase() == req_low)
            .or_else(|| names.iter().find(|n| n.trim().to_lowercase().contains(&req_low)))
            .cloned()
            .unwrap_or_else(|| names[0].clone())
    } else {
        names[0].clone()
    };

    let range = workbook
        .worksheet_range(&chosen)
        .map_err(|e| format!("Không đọc được tab '{}': {}", chosen, e))?;

    let mut rows = Vec::new();
    for r in range.rows() {
        let row_vec: Vec<String> = r
            .iter()
            .map(|cell| match cell {
                Data::Empty => String::new(),
                Data::String(s) => s.clone(),
                Data::Float(f) => {
                    if (f.fract()).abs() < 1e-9 {
                        format!("{}", *f as i64)
                    } else {
                        format!("{}", f)
                    }
                }
                Data::Int(i) => i.to_string(),
                Data::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
                Data::DateTime(dt) => format!("{}", dt),
                Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
                Data::Error(_) => String::new(),
            })
            .collect();
        rows.push(row_vec);
    }

    Ok((chosen, rows))
}

// ===========================================================================
// Gom nhóm, sắp xếp nợ & lập kế hoạch chèn theo Mã Sổ GCS / Số Cột
// ===========================================================================

#[derive(Debug, Clone)]
pub struct GroupedDebtItem {
    pub orig_order: usize,
    pub ma_kh: String,
    pub ten_kh: String,
    pub phone: String,
    pub addr: String,
    pub ma_so: String,
    pub tram: String,
    pub so_cot: String,
    pub tong_tien: f64,
}

pub fn group_and_sort_debt_records(records: &[DebtRecord]) -> Vec<GroupedDebtItem> {
    let mut map: HashMap<String, GroupedDebtItem> = HashMap::new();
    let mut orig_order = 0usize;
    for r in records {
        let key = {
            let k = r.ma_kh.trim().to_uppercase();
            if k.is_empty() {
                format!("ROW_{}", map.len() + 1)
            } else {
                k
            }
        };
        let phone = r
            .so_dien_thoai
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| r.so_dthoai.as_deref())
            .unwrap_or("")
            .to_string();
        let addr = r
            .dia_chi
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| r.dia_chi_su_dung_dien.as_deref())
            .unwrap_or("")
            .to_string();
        let ma_so = r.ma_so_gcs.clone().unwrap_or_default();
        let tram = r.ten_tram.clone().unwrap_or_default();
        let so_cot = r.so_cot.clone().unwrap_or_default();

        map.entry(key)
            .and_modify(|cur| {
                cur.tong_tien += r.tong_tien;
                if cur.phone.is_empty() && !phone.is_empty() {
                    cur.phone = phone.clone();
                }
                if cur.addr.is_empty() && !addr.is_empty() {
                    cur.addr = addr.clone();
                }
                if cur.ma_so.is_empty() && !ma_so.is_empty() {
                    cur.ma_so = ma_so.clone();
                }
                if cur.tram.is_empty() && !tram.is_empty() {
                    cur.tram = tram.clone();
                }
                if cur.so_cot.is_empty() && !so_cot.is_empty() {
                    cur.so_cot = so_cot.clone();
                }
            })
            .or_insert_with(|| {
                let ord = orig_order;
                orig_order += 1;
                GroupedDebtItem {
                    orig_order: ord,
                    ma_kh: r.ma_kh.clone(),
                    ten_kh: r.ten_kh.clone(),
                    phone,
                    addr,
                    ma_so,
                    tram,
                    so_cot,
                    tong_tien: r.tong_tien,
                }
            });
    }

    let mut items: Vec<GroupedDebtItem> = map.into_values().collect();
    items.sort_by(|a, b| {
        let sa = a.ma_so.trim();
        let sb = b.ma_so.trim();
        if sa.is_empty() != sb.is_empty() {
            return if !sa.is_empty() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        let cmp_so = natural_cmp(sa, sb);
        if cmp_so != std::cmp::Ordering::Equal {
            return cmp_so;
        }
        let ca = a.so_cot.replace(['(', ')'], "");
        let cb = b.so_cot.replace(['(', ')'], "");
        let ca = ca.trim();
        let cb = cb.trim();
        if ca.is_empty() != cb.is_empty() {
            return if !ca.is_empty() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        let cmp_cot = natural_cmp(ca, cb);
        if cmp_cot != std::cmp::Ordering::Equal {
            return cmp_cot;
        }
        a.orig_order.cmp(&b.orig_order)
    });
    items
}

pub fn build_compact_row_from_header(
    header_row: &[String],
    stt: usize,
    item: &GroupedDebtItem,
) -> Vec<String> {
    header_row
        .iter()
        .map(|h| {
            let low = h.trim().to_lowercase();
            if low == "stt" {
                stt.to_string()
            } else if low.contains("mã sổ") || low.contains("ma so") {
                format_text_cell_for_sheet(&item.ma_so)
            } else if matches!(
                low.as_str(),
                "mã khách hàng" | "ma khach hang" | "mã kh" | "ma kh"
            ) {
                sanitize_formula_text(&item.ma_kh)
            } else if low.contains("tên khách hàng")
                || low.contains("ten khach hang")
                || low == "tên kh"
                || low == "họ tên"
            {
                sanitize_formula_text(&item.ten_kh)
            } else if low.contains("địa chỉ") || low.contains("dia chi") {
                sanitize_formula_text(&item.addr)
            } else if low == "tổng tiền"
                || low.starts_with("tổng tiền")
                || low.starts_with("tong tien")
                || low == "số tiền còn nợ"
            {
                (item.tong_tien.round() as i64).to_string()
            } else if low.contains("điện thoại")
                || low.contains("dien thoai")
                || low == "sđt"
                || low == "sdt"
            {
                format_phone_for_sheet(&item.phone)
            } else if low.contains("số cột") || low.contains("so cot") {
                format_text_cell_for_sheet(&item.so_cot)
            } else if low.contains("tên trạm")
                || low.contains("ten tram")
                || low.contains("trạm biến áp")
                || low == "tba"
            {
                sanitize_formula_text(&item.tram)
            } else {
                String::new()
            }
        })
        .collect()
}

pub fn build_blank_sheet_table(
    collector_code: &str,
    collector_name: &str,
    records: &[DebtRecord],
) -> Vec<Vec<String>> {
    let now_str = format_vn_datetime_now();
    let items = group_and_sort_debt_records(records);
    let total_unpaid: i64 = items.iter().map(|x| x.tong_tien.round() as i64).sum();
    let header: Vec<String> = vec![
        "STT",
        "Mã Sổ GCS",
        "Mã khách hàng",
        "Tên khách hàng",
        "Địa chỉ khách hàng",
        "Tổng tiền",
        "Số điện thoại",
        "Số Cột",
        "Tên Trạm",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let mut rows = vec![
        vec![build_summary_banner(
            collector_name,
            collector_code,
            0,
            items.len(),
            total_unpaid,
            &now_str,
        )],
        header.clone(),
    ];
    for (idx, item) in items.iter().enumerate() {
        rows.push(build_compact_row_from_header(&header, idx + 1, item));
    }
    rows
}

#[derive(Debug, Clone)]
pub struct ExistingRowEntry {
    pub row1_based: usize,
    pub ma_kh: String,
    pub ma_so: String,
    pub so_cot: String,
}

#[derive(Debug, Clone)]
pub struct InsertBlock {
    pub anchor_row1_based: usize,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct BookInsertionPlan {
    pub insert_blocks: Vec<InsertBlock>,
    pub tail_rows: Vec<Vec<String>>,
}

fn normalize_book_key(raw: &str) -> String {
    raw.trim_start_matches('\'').trim().to_uppercase()
}

fn clean_pole_key(raw: &str) -> String {
    raw.trim_start_matches('\'')
        .replace(['(', ')'], "")
        .trim()
        .to_string()
}

pub fn plan_book_insertions(
    existing_entries: &[ExistingRowEntry],
    new_customers: &[GroupedDebtItem],
    header_row: &[String],
    max_stt: usize,
    max_mid_book_slots: usize,
) -> BookInsertionPlan {
    if new_customers.is_empty() {
        return BookInsertionPlan::default();
    }
    let (ma_so_col, _) = find_book_and_pole_cols(header_row);
    let start_stt = if max_stt > 0 {
        max_stt + 1
    } else {
        existing_entries.len() + 1
    };

    if ma_so_col.is_none() || existing_entries.is_empty() {
        let tail_rows = new_customers
            .iter()
            .enumerate()
            .map(|(i, item)| build_compact_row_from_header(header_row, start_stt + i, item))
            .collect();
        return BookInsertionPlan {
            insert_blocks: vec![],
            tail_rows,
        };
    }

    let mut entries_by_book: HashMap<String, Vec<&ExistingRowEntry>> = HashMap::new();
    let mut entry_pos_by_row: HashMap<usize, usize> = HashMap::new();
    for (idx, e) in existing_entries.iter().enumerate() {
        entry_pos_by_row.insert(e.row1_based, idx);
        let bkey = normalize_book_key(&e.ma_so);
        if !bkey.is_empty() {
            entries_by_book.entry(bkey).or_default().push(e);
        }
    }

    let get_book_end_anchor = |bkey: &str| -> Option<usize> {
        let list = entries_by_book.get(bkey)?;
        let last = list.last()?;
        let last_idx = *entry_pos_by_row.get(&last.row1_based)?;
        if last_idx + 1 < existing_entries.len() {
            Some(existing_entries[last_idx + 1].row1_based)
        } else {
            None
        }
    };

    let resolve_exact_anchor = |item: &GroupedDebtItem| -> Option<usize> {
        let bkey = normalize_book_key(&item.ma_so);
        let cot = clean_pole_key(&item.so_cot);
        if let Some(same_book) = entries_by_book.get(&bkey) {
            if !cot.is_empty() {
                if let Some(hit) = same_book
                    .iter()
                    .find(|e| !e.so_cot.is_empty() && natural_cmp(&cot, &e.so_cot) == std::cmp::Ordering::Less)
                {
                    return Some(hit.row1_based);
                }
            }
            return get_book_end_anchor(&bkey);
        }
        if !bkey.is_empty() {
            if let Some(hit_book) = existing_entries.iter().find(|e| {
                let ek = normalize_book_key(&e.ma_so);
                !ek.is_empty() && natural_cmp(&bkey, &ek) == std::cmp::Ordering::Less
            }) {
                return Some(hit_book.row1_based);
            }
        }
        None
    };

    let mut placements: Vec<(&GroupedDebtItem, Option<usize>)> = new_customers
        .iter()
        .map(|it| (it, resolve_exact_anchor(it)))
        .collect();

    let distinct_mid: HashSet<usize> = placements.iter().filter_map(|(_, a)| *a).collect();
    if distinct_mid.len() > max_mid_book_slots {
        placements = new_customers
            .iter()
            .map(|it| {
                let bkey = normalize_book_key(&it.ma_so);
                if !bkey.is_empty() && entries_by_book.contains_key(&bkey) {
                    (it, get_book_end_anchor(&bkey))
                } else {
                    (it, resolve_exact_anchor(it))
                }
            })
            .collect();
    }

    let mut by_anchor: BTreeMap<usize, Vec<&GroupedDebtItem>> = BTreeMap::new();
    let mut tail_customers: Vec<&GroupedDebtItem> = Vec::new();
    for (item, anchor) in placements {
        match anchor {
            Some(row1) => by_anchor.entry(row1).or_default().push(item),
            None => tail_customers.push(item),
        }
    }

    let mut next_stt = start_stt;
    // Giảm dần theo số dòng (chèn từ dưới lên để không bị lệch chỉ số dòng)
    let insert_blocks: Vec<InsertBlock> = by_anchor
        .into_iter()
        .rev()
        .map(|(anchor_row1_based, items)| {
            let rows = items
                .into_iter()
                .map(|it| {
                    let r = build_compact_row_from_header(header_row, next_stt, it);
                    next_stt += 1;
                    r
                })
                .collect();
            InsertBlock {
                anchor_row1_based,
                rows,
            }
        })
        .collect();

    let tail_rows = tail_customers
        .into_iter()
        .map(|it| {
            let r = build_compact_row_from_header(header_row, next_stt, it);
            next_stt += 1;
            r
        })
        .collect();

    BookInsertionPlan {
        insert_blocks,
        tail_rows,
    }
}

// ===========================================================================
// Lập kế hoạch đối soát Delta & Khóa bảo vệ quyết toán (`SETTLED_GUARD`)
// ===========================================================================

#[derive(Debug, Clone)]
pub struct CellUpdate {
    pub row1_based: usize,
    pub ma_kh: String,
    pub cell_address: String,
    pub row_range: String,
    pub value_changed: bool,
    pub new_value: i64,
    pub needs_paid_highlight: bool,
    pub needs_clear_highlight: bool,
}

#[derive(Debug, Clone)]
pub struct ReconcilePlan {
    pub is_blank: bool,
    pub settled_guard: bool,
    pub guard_reason: Option<String>,
    pub guard_message: Option<String>,
    pub now_str: String,
    pub header_row_index: usize,
    pub total_customers: usize,
    pub paid_count: usize,
    pub unpaid_count: usize,
    pub total_unpaid_amount: i64,
    pub sheet_paid_count: usize,
    pub sheet_unpaid_count: usize,
    pub sheet_total_unpaid_amount: i64,
    pub summary_banner: String,
    pub stats_layout: StatsBlockLayout,
    pub compact_col_cfg: CompactColConfig,
    pub cell_updates: Vec<CellUpdate>,
    pub insertion_plan: BookInsertionPlan,
    pub append_start_row1_based: usize,
    pub max_sheet_row1_based: usize,
    pub unpaid_customers: Vec<UnpaidCustomer>,
    pub signature: String,
    pub debt_scope: UnpaidDebtScope,
}

pub fn build_reconcile_plan_for_sheet(
    rows: &[Vec<String>],
    debt_records: &[DebtRecord],
    collector_code: &str,
    collector_name: &str,
    colored_cells: Option<&HashSet<String>>,
    allow_mass_zero: bool,
    state_rules: &StateCustomerRules,
) -> ReconcilePlan {
    let now_str = format_vn_datetime_now();
    let detected = detect_customer_columns(rows);
    let header_row_index = detected.header_row_index;

    let Some(ma_kh_col) = detected.ma_kh_col_index else {
        return blank_plan(now_str, header_row_index, rows);
    };
    if rows.len() <= header_row_index + 1 {
        return blank_plan(now_str, header_row_index, rows);
    }

    let stats_layout = detect_stats_block_layout(rows, header_row_index);
    let header_row = stats_layout.customer_header_row.clone();
    let compact_total_col = find_compact_total_column(&header_row).unwrap_or(5);
    let total_col_letter = col_index_to_letter(compact_total_col);
    let compact_col_cfg = resolve_compact_column_letters(&header_row, &total_col_letter);
    let highlight_end_col_letter = col_index_to_letter(
        compact_total_col.max(header_row.len().saturating_sub(1)),
    );

    let mut debt_map: HashMap<String, (f64, String)> = HashMap::new();
    for item in debt_records {
        let key = item.ma_kh.trim().to_uppercase();
        if key.is_empty() {
            continue;
        }
        debt_map
            .entry(key)
            .and_modify(|(sum, name)| {
                *sum += item.tong_tien;
                if name.is_empty() && !item.ten_kh.trim().is_empty() {
                    *name = item.ten_kh.trim().to_string();
                }
            })
            .or_insert_with(|| (item.tong_tien, item.ten_kh.trim().to_string()));
    }

    let (ma_so_col, so_cot_col) = find_book_and_pole_cols(&header_row);
    let mut paid_count = 0usize;
    let mut unpaid_count = 0usize;
    let mut total_unpaid_amount = 0i64;
    let mut sheet_paid_count = 0usize;
    let mut sheet_unpaid_count = 0usize;
    let mut sheet_total_unpaid_amount = 0i64;
    let mut dropped_to_zero_count = 0usize;
    let mut cell_updates = Vec::new();
    let mut sig_parts = Vec::new();
    let mut unpaid_customers = Vec::new();
    let mut seen_ma_kh = HashSet::new();
    let mut existing_entries = Vec::new();
    let mut last_customer_row_idx = header_row_index;
    let mut max_stt = 0usize;

    for r in (header_row_index + 1)..rows.len() {
        let row = &rows[r];
        let raw_ma_kh = row.get(ma_kh_col).map(|s| s.as_str()).unwrap_or("");
        let ma_kh = raw_ma_kh.trim().to_uppercase();
        let is_real = !ma_kh.is_empty()
            && !ma_kh.contains("TỔNG")
            && !ma_kh.contains("CỘNG")
            && ma_kh != "-";
        if !is_real {
            continue;
        }
        seen_ma_kh.insert(ma_kh.clone());
        let row1_based = r + 1;
        existing_entries.push(ExistingRowEntry {
            row1_based,
            ma_kh: ma_kh.clone(),
            ma_so: ma_so_col
                .and_then(|c| row.get(c))
                .map(|s| s.trim_start_matches('\'').trim().to_string())
                .unwrap_or_default(),
            so_cot: so_cot_col
                .and_then(|c| row.get(c))
                .map(|s| clean_pole_key(s))
                .unwrap_or_default(),
        });

        if let Some(stt_raw) = row.first() {
            let digits: String = stt_raw.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<usize>() {
                if n > max_stt {
                    max_stt = n;
                }
            }
        }

        let current_val = row
            .get(compact_total_col)
            .and_then(|s| parse_sheet_money(s));
        if current_val == Some(0) {
            sheet_paid_count += 1;
        } else if let Some(cv) = current_val {
            if cv > 0 {
                sheet_unpaid_count += 1;
                sheet_total_unpaid_amount += cv;
            }
        }

        let debt = debt_map.get(&ma_kh);
        let next_val = debt.map(|(amt, _)| amt.round() as i64).unwrap_or(0);
        last_customer_row_idx = r;

        if let Some((_, debt_name)) = debt {
            unpaid_count += 1;
            total_unpaid_amount += next_val;
            let fallback_name = detected
                .ten_kh_col_index
                .and_then(|c| row.get(c))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            unpaid_customers.push(UnpaidCustomer {
                ma_kh: ma_kh.clone(),
                ten_kh: if !debt_name.is_empty() {
                    debt_name.clone()
                } else {
                    fallback_name
                },
                amount: next_val,
            });
            sig_parts.push(format!("{}:{}:1:{}", r, ma_kh, next_val));
        } else {
            paid_count += 1;
            sig_parts.push(format!("{}:{}:0:0", r, ma_kh));
        }

        let value_changed = current_val != Some(next_val);
        if let Some(cv) = current_val {
            if cv > 0 && next_val == 0 {
                dropped_to_zero_count += 1;
            }
        }
        let cell_addr = format!("{}{}", total_col_letter, row1_based);
        let already_colored = colored_cells
            .map(|set| set.contains(&cell_addr))
            .unwrap_or(true);
        let needs_paid_highlight = next_val == 0 && (value_changed || !already_colored);
        let needs_clear_highlight = next_val > 0 && current_val == Some(0);

        if value_changed || needs_paid_highlight || needs_clear_highlight {
            cell_updates.push(CellUpdate {
                row1_based,
                ma_kh: ma_kh.clone(),
                cell_address: cell_addr,
                row_range: format!("A{}:{}{}", row1_based, highlight_end_col_letter, row1_based),
                value_changed,
                new_value: next_val,
                needs_paid_highlight,
                needs_clear_highlight,
            });
        }
    }

    // Kiểm tra khóa bảo vệ quyết toán (`SETTLED_GUARD`)
    let settled_empty =
        !allow_mass_zero && debt_records.is_empty() && sheet_unpaid_count >= 2;
    let mass_zero_drop = !allow_mass_zero
        && sheet_unpaid_count >= 50
        && (dropped_to_zero_count as f64) / (sheet_unpaid_count as f64) >= 0.85;

    if settled_empty || mass_zero_drop {
        let (reason, msg) = if settled_empty {
            (
                "KHONO_SETTLED_EMPTY".to_string(),
                format!(
                    "BẢO VỆ QUYẾT TOÁN: Kho Nợ trả 0 hóa đơn trong khi Sheet đang còn {} KH nợ ({} đ). Giữ nguyên Sheet, chuyển đối soát bù qua NH/TCTG.",
                    sheet_unpaid_count,
                    format_vn_number(sheet_total_unpaid_amount)
                ),
            )
        } else {
            (
                "MASS_ZERO_DROP".to_string(),
                format!(
                    "BẢO VỆ QUYẾT TOÁN: Phát hiện {}/{} KH nợ rớt về 0 cùng lúc (>=85%). Giữ nguyên Sheet để chống gạch nhầm.",
                    dropped_to_zero_count, sheet_unpaid_count
                ),
            )
        };
        let debt_scope = classify_unpaid_debt_scope(&unpaid_customers, debt_records, state_rules);
        return ReconcilePlan {
            is_blank: false,
            settled_guard: true,
            guard_reason: Some(reason),
            guard_message: Some(msg),
            now_str,
            header_row_index,
            total_customers: sheet_paid_count + sheet_unpaid_count,
            paid_count: sheet_paid_count,
            unpaid_count: sheet_unpaid_count,
            total_unpaid_amount: sheet_total_unpaid_amount,
            sheet_paid_count,
            sheet_unpaid_count,
            sheet_total_unpaid_amount,
            summary_banner: String::new(),
            stats_layout,
            compact_col_cfg,
            cell_updates: vec![],
            insertion_plan: BookInsertionPlan::default(),
            append_start_row1_based: last_customer_row_idx + 2,
            max_sheet_row1_based: rows.len(),
            unpaid_customers,
            signature: format!("SETTLED_GUARD:{}:{}", sheet_paid_count, sheet_unpaid_count),
            debt_scope,
        };
    }

    // Khách hàng mới có nợ trên Kho Nợ nhưng chưa có trên Sheet -> chèn đúng nhóm Sổ GCS
    let all_grouped = group_and_sort_debt_records(debt_records);
    let new_customers: Vec<GroupedDebtItem> = all_grouped
        .into_iter()
        .filter(|it| {
            let k = it.ma_kh.trim().to_uppercase();
            !k.is_empty() && !seen_ma_kh.contains(&k)
        })
        .collect();

    for nc in &new_customers {
        let amt = nc.tong_tien.round() as i64;
        unpaid_count += 1;
        total_unpaid_amount += amt;
        unpaid_customers.push(UnpaidCustomer {
            ma_kh: nc.ma_kh.trim().to_uppercase(),
            ten_kh: nc.ten_kh.trim().to_string(),
            amount: amt,
        });
        sig_parts.push(format!("NEW:{}:{}", nc.ma_kh.trim().to_uppercase(), amt));
    }

    let insertion_plan = plan_book_insertions(&existing_entries, &new_customers, &header_row, max_stt, 25);
    let summary_banner = if header_row_index >= 1 {
        build_summary_banner(
            collector_name,
            collector_code,
            paid_count,
            unpaid_count,
            total_unpaid_amount,
            &now_str,
        )
    } else {
        String::new()
    };

    let mut hasher = Sha256::new();
    hasher.update(sig_parts.join("|").as_bytes());
    let signature = hex::encode(hasher.finalize())[..24].to_string();
    let debt_scope = classify_unpaid_debt_scope(&unpaid_customers, debt_records, state_rules);

    ReconcilePlan {
        is_blank: false,
        settled_guard: false,
        guard_reason: None,
        guard_message: None,
        now_str,
        header_row_index,
        total_customers: paid_count + unpaid_count,
        paid_count,
        unpaid_count,
        total_unpaid_amount,
        sheet_paid_count,
        sheet_unpaid_count,
        sheet_total_unpaid_amount,
        summary_banner,
        stats_layout,
        compact_col_cfg,
        cell_updates,
        insertion_plan,
        append_start_row1_based: last_customer_row_idx + 2,
        max_sheet_row1_based: rows.len(),
        unpaid_customers,
        signature,
        debt_scope,
    }
}

fn blank_plan(now_str: String, header_row_index: usize, rows: &[Vec<String>]) -> ReconcilePlan {
    let stats_layout = detect_stats_block_layout(rows, header_row_index);
    ReconcilePlan {
        is_blank: true,
        settled_guard: false,
        guard_reason: None,
        guard_message: None,
        now_str,
        header_row_index,
        total_customers: 0,
        paid_count: 0,
        unpaid_count: 0,
        total_unpaid_amount: 0,
        sheet_paid_count: 0,
        sheet_unpaid_count: 0,
        sheet_total_unpaid_amount: 0,
        summary_banner: String::new(),
        stats_layout,
        compact_col_cfg: CompactColConfig {
            ma_kh_col_letter: "C".into(),
            total_col_letter: "F".into(),
            phone_col_letter: "G".into(),
            end_col_letter: "I".into(),
        },
        cell_updates: vec![],
        insertion_plan: BookInsertionPlan::default(),
        append_start_row1_based: 3,
        max_sheet_row1_based: rows.len(),
        unpaid_customers: vec![],
        signature: "BLANK".into(),
        debt_scope: UnpaidDebtScope::default(),
    }
}

// ===========================================================================
// Đối soát bù sau quyết toán qua Ngân hàng / TCTG (`build_tcth_fallback_plan`)
// ===========================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobBackupBaseline {
    #[serde(default)]
    pub saved_at_ms: i64,
    #[serde(default)]
    pub unpaid_ids_by_ma_kh: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub applied_tcth_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TcthFallbackPlan {
    pub has_updates: bool,
    pub cell_updates: Vec<CellUpdate>,
    pub applied_tcth_ids: Vec<String>,
    pub paid_count: usize,
    pub unpaid_count: usize,
    pub total_customers: usize,
    pub total_unpaid_amount: i64,
    pub summary_banner: String,
    pub unpaid_customers: Vec<UnpaidCustomer>,
}

pub fn parse_vn_datetime_ms(raw: &str) -> i64 {
    let Some(cap) = VN_DATETIME_RE.captures(raw.trim()) else {
        return 0;
    };
    let dd: u32 = cap[1].parse().unwrap_or(1);
    let mm: u32 = cap[2].parse().unwrap_or(1);
    let yyyy: i32 = cap[3].parse().unwrap_or(1970);
    let hh: u32 = cap.get(4).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let mi: u32 = cap.get(5).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let ss: u32 = cap.get(6).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let Some(date) = NaiveDate::from_ymd_opt(yyyy, mm, dd) else {
        return 0;
    };
    let Some(time) = NaiveTime::from_hms_opt(hh, mi, ss) else {
        return 0;
    };
    let dt = NaiveDateTime::new(date, time);
    dt.and_utc().timestamp_millis() - 7 * 3600 * 1000
}

pub fn build_tcth_fallback_plan(
    rows: &[Vec<String>],
    paid_tcth_records: &[PaidTcthRecord],
    colored_cells: Option<&HashSet<String>>,
    baseline: Option<&JobBackupBaseline>,
    collector_code: &str,
    collector_name: &str,
) -> TcthFallbackPlan {
    let now_str = format_vn_datetime_now();
    let detected = detect_customer_columns(rows);
    let Some(ma_kh_col) = detected.ma_kh_col_index else {
        return TcthFallbackPlan::default();
    };
    if rows.len() <= detected.header_row_index + 1 {
        return TcthFallbackPlan::default();
    }
    let stats_layout = detect_stats_block_layout(rows, detected.header_row_index);
    let header_row = &stats_layout.customer_header_row;
    let Some(compact_total_col) = find_compact_total_column(header_row) else {
        return TcthFallbackPlan::default();
    };
    let total_col_letter = col_index_to_letter(compact_total_col);
    let highlight_end_col_letter =
        col_index_to_letter(compact_total_col.max(header_row.len().saturating_sub(1)));

    let vn_now = Utc::now() + chrono::Duration::hours(7);
    let today_prefix = format!("{:02}-{:02}-{}", vn_now.day(), vn_now.month(), vn_now.year());

    struct PaidItem {
        id_hoa_don: String,
        pay_key: String,
        tong_tien: i64,
        ngay_nop_str: String,
        ngay_nop_ms: i64,
    }

    let mut paid_by_ma_kh: HashMap<String, Vec<PaidItem>> = HashMap::new();
    for p in paid_tcth_records {
        let code = p.ma_kh.trim().to_uppercase();
        if code.is_empty() {
            continue;
        }
        let id_hd = match &p.id_hoa_don {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let amt = p.tong_tien.round() as i64;
        let pay_key = if !id_hd.is_empty() {
            id_hd.clone()
        } else {
            format!("{}|{}|{}", code, amt, p.ngay_nop)
        };
        paid_by_ma_kh.entry(code).or_default().push(PaidItem {
            id_hoa_don: id_hd,
            pay_key,
            tong_tien: amt,
            ngay_nop_str: p.ngay_nop.clone(),
            ngay_nop_ms: parse_vn_datetime_ms(&p.ngay_nop),
        });
    }

    let saved_at_ms = baseline.map(|b| b.saved_at_ms).unwrap_or(0);
    let has_baseline = baseline
        .map(|b| b.saved_at_ms > 0 || !b.unpaid_ids_by_ma_kh.is_empty())
        .unwrap_or(false);
    let applied_set: HashSet<String> = baseline
        .map(|b| b.applied_tcth_ids.iter().cloned().collect())
        .unwrap_or_default();

    let mut paid_count = 0usize;
    let mut unpaid_count = 0usize;
    let mut total_unpaid_amount = 0i64;
    let mut sheet_unpaid_count = 0usize;
    let mut cell_updates = Vec::new();
    let mut applied_tcth_ids = Vec::new();
    let mut unpaid_customers = Vec::new();

    for r in (detected.header_row_index + 1)..rows.len() {
        let row = &rows[r];
        let ma_kh = row
            .get(ma_kh_col)
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if ma_kh.is_empty() || ma_kh.contains("TỔNG") || ma_kh.contains("CỘNG") || ma_kh == "-" {
            continue;
        }
        let row1_based = r + 1;
        let current_val = row
            .get(compact_total_col)
            .and_then(|s| parse_sheet_money(s));
        let Some(cv) = current_val else {
            paid_count += 1;
            continue;
        };
        if cv <= 0 {
            paid_count += 1;
            continue;
        }

        sheet_unpaid_count += 1;
        let mut newly_paid_sum = 0i64;
        let mut row_matched_keys = Vec::new();

        if let Some(all_p) = paid_by_ma_kh.get(&ma_kh) {
            let p_list: Vec<&PaidItem> = all_p
                .iter()
                .filter(|p| !applied_set.contains(&p.pay_key))
                .collect();
            if !p_list.is_empty() {
                if has_baseline {
                    let b_ids: HashSet<&str> = baseline
                        .and_then(|b| b.unpaid_ids_by_ma_kh.get(&ma_kh))
                        .map(|v| v.iter().map(|s| s.as_str()).collect())
                        .unwrap_or_default();
                    if !b_ids.is_empty() {
                        for p in &p_list {
                            let matched = if !p.id_hoa_don.is_empty() {
                                b_ids.contains(p.id_hoa_don.as_str())
                            } else {
                                saved_at_ms > 0 && p.ngay_nop_ms > saved_at_ms
                            };
                            if matched {
                                newly_paid_sum += p.tong_tien;
                                row_matched_keys.push(p.pay_key.clone());
                            }
                        }
                    } else if saved_at_ms > 0 {
                        for p in &p_list {
                            if p.ngay_nop_ms > saved_at_ms {
                                newly_paid_sum += p.tong_tien;
                                row_matched_keys.push(p.pay_key.clone());
                            }
                        }
                    }
                } else {
                    let sum_all: i64 = p_list.iter().map(|x| x.tong_tien).sum();
                    let today_items: Vec<&PaidItem> = p_list
                        .iter()
                        .copied()
                        .filter(|x| x.ngay_nop_str.starts_with(&today_prefix))
                        .collect();
                    let sum_today: i64 = today_items.iter().map(|x| x.tong_tien).sum();
                    if sum_all == cv {
                        newly_paid_sum = cv;
                        row_matched_keys.extend(p_list.iter().map(|x| x.pay_key.clone()));
                    } else if sum_today > 0 && sum_today == cv {
                        newly_paid_sum = cv;
                        row_matched_keys.extend(today_items.iter().map(|x| x.pay_key.clone()));
                    }
                }
            }
        }

        let next_val = if newly_paid_sum > 0 {
            (cv - newly_paid_sum).max(0)
        } else {
            cv
        };
        if next_val == 0 {
            paid_count += 1;
        } else {
            unpaid_count += 1;
            total_unpaid_amount += next_val;
            let ten_kh = detected
                .ten_kh_col_index
                .and_then(|c| row.get(c))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            unpaid_customers.push(UnpaidCustomer {
                ma_kh: ma_kh.clone(),
                ten_kh,
                amount: next_val,
            });
        }

        let value_changed = next_val != cv;
        let cell_addr = format!("{}{}", total_col_letter, row1_based);
        let already_colored = colored_cells
            .map(|set| set.contains(&cell_addr))
            .unwrap_or(true);
        let needs_paid_highlight = next_val == 0 && (value_changed || !already_colored);
        if value_changed || needs_paid_highlight {
            applied_tcth_ids.extend(row_matched_keys);
            cell_updates.push(CellUpdate {
                row1_based,
                ma_kh,
                cell_address: cell_addr,
                row_range: format!("A{}:{}{}", row1_based, highlight_end_col_letter, row1_based),
                value_changed,
                new_value: next_val,
                needs_paid_highlight,
                needs_clear_highlight: false,
            });
        }
    }

    // Chốt an toàn lần 2 nếu chưa có baseline thật
    if !has_baseline
        && cell_updates.len() >= 50
        && sheet_unpaid_count > 0
        && (cell_updates.len() as f64) / (sheet_unpaid_count as f64) >= 0.85
    {
        return TcthFallbackPlan {
            has_updates: false,
            cell_updates: vec![],
            applied_tcth_ids: vec![],
            paid_count: paid_count.saturating_sub(cell_updates.iter().filter(|u| u.new_value == 0).count()),
            unpaid_count: sheet_unpaid_count,
            total_customers: paid_count + unpaid_count,
            total_unpaid_amount: 0,
            summary_banner: String::new(),
            unpaid_customers: vec![],
        };
    }

    let summary_banner = if detected.header_row_index >= 1 && !collector_name.is_empty() {
        build_summary_banner(
            collector_name,
            collector_code,
            paid_count,
            unpaid_count,
            total_unpaid_amount,
            &now_str,
        )
    } else {
        String::new()
    };

    TcthFallbackPlan {
        has_updates: !cell_updates.is_empty(),
        cell_updates,
        applied_tcth_ids,
        paid_count,
        unpaid_count,
        total_customers: paid_count + unpaid_count,
        total_unpaid_amount,
        summary_banner,
        unpaid_customers,
    }
}

// ===========================================================================
// Gom dải ô liên tiếp (`build_compact_update_batches`) & Snapshot backups/
// ===========================================================================

#[derive(Debug, Clone)]
pub struct ValueBatch {
    pub start_cell: String,
    pub tsv: String,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct ColorRangeBatch {
    pub range_address: String,
    pub target_rgb: String,
}

#[derive(Debug, Clone, Default)]
pub struct CompactUpdateBatches {
    pub value_batches: Vec<ValueBatch>,
    pub color_batches: Vec<ColorRangeBatch>,
}

pub fn build_compact_update_batches(
    updates: &[CellUpdate],
    fallback_total_col: &str,
) -> CompactUpdateBatches {
    let mut sorted: Vec<&CellUpdate> = updates.iter().collect();
    sorted.sort_by_key(|u| u.row1_based);

    let mut value_batches = Vec::new();
    let mut cur_start_row = 0usize;
    let mut cur_last_row = 0usize;
    let mut cur_vals: Vec<String> = Vec::new();

    for u in sorted.iter().filter(|u| u.value_changed) {
        if !cur_vals.is_empty() && u.row1_based == cur_last_row + 1 {
            cur_vals.push(u.new_value.to_string());
            cur_last_row = u.row1_based;
        } else {
            if !cur_vals.is_empty() {
                value_batches.push(ValueBatch {
                    start_cell: format!("{}{}", fallback_total_col, cur_start_row),
                    tsv: cur_vals.join("\n"),
                    count: cur_vals.len(),
                });
            }
            cur_start_row = u.row1_based;
            cur_last_row = u.row1_based;
            cur_vals = vec![u.new_value.to_string()];
        }
    }
    if !cur_vals.is_empty() {
        value_batches.push(ValueBatch {
            start_cell: format!("{}{}", fallback_total_col, cur_start_row),
            tsv: cur_vals.join("\n"),
            count: cur_vals.len(),
        });
    }

    let mut color_batches = Vec::new();
    let mut cur_color_rgb = String::new();
    let mut cur_color_start = 0usize;
    let mut cur_color_end = 0usize;
    let mut cur_end_col = "I".to_string();

    for u in &sorted {
        let rgb = if u.needs_paid_highlight {
            PAID_ROW_FILL_RGB
        } else if u.needs_clear_highlight {
            CLEAR_ROW_FILL_RGB
        } else {
            continue;
        };
        let end_col = u
            .row_range
            .split(':')
            .nth(1)
            .map(|s| s.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "I".into());

        if !cur_color_rgb.is_empty()
            && cur_color_rgb == rgb
            && cur_end_col == end_col
            && u.row1_based == cur_color_end + 1
        {
            cur_color_end = u.row1_based;
        } else {
            if !cur_color_rgb.is_empty() {
                color_batches.push(ColorRangeBatch {
                    range_address: format!("A{}:{}{}", cur_color_start, cur_end_col, cur_color_end),
                    target_rgb: cur_color_rgb.clone(),
                });
            }
            cur_color_rgb = rgb.to_string();
            cur_color_start = u.row1_based;
            cur_color_end = u.row1_based;
            cur_end_col = end_col;
        }
    }
    if !cur_color_rgb.is_empty() {
        color_batches.push(ColorRangeBatch {
            range_address: format!("A{}:{}{}", cur_color_start, cur_end_col, cur_color_end),
            target_rgb: cur_color_rgb,
        });
    }

    CompactUpdateBatches {
        value_batches,
        color_batches,
    }
}

pub fn get_job_snapshot_path(snapshot_dir: &Path, job: &DashboardJob, sheet_id: &str) -> PathBuf {
    let raw_key = format!(
        "{}_{}_{}",
        job.ma_thu_ngan,
        sheet_id,
        if !job.sheet_name.is_empty() {
            &job.sheet_name
        } else {
            "default"
        }
    );
    let safe_key: String = raw_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    snapshot_dir.join(format!("snapshot_{}.json", safe_key))
}

pub fn read_job_backup_baseline(
    snapshot_dir: &Path,
    job: &DashboardJob,
    sheet_id: &str,
) -> Option<JobBackupBaseline> {
    let path = get_job_snapshot_path(snapshot_dir, job, sheet_id);
    let raw = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let saved_at_ms = val.get("savedAtMs").and_then(|v| v.as_i64()).unwrap_or(0);
    let unpaid_ids_by_ma_kh = val
        .get("unpaidIdsByMaKh")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let applied_tcth_ids = val
        .get("appliedTcthIds")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    Some(JobBackupBaseline {
        saved_at_ms,
        unpaid_ids_by_ma_kh,
        applied_tcth_ids,
    })
}

pub fn save_normal_job_snapshot(
    snapshot_dir: &Path,
    job: &DashboardJob,
    sheet_id: &str,
    records: &[DebtRecord],
) {
    let _ = fs::create_dir_all(snapshot_dir);
    let path = get_job_snapshot_path(snapshot_dir, job, sheet_id);
    let mut unpaid_ids: HashMap<String, Vec<String>> = HashMap::new();
    for r in records {
        let code = r.ma_kh.trim().to_uppercase();
        if code.is_empty() {
            continue;
        }
        let id_str = match &r.id_hoa_don {
            Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        let entry = unpaid_ids.entry(code).or_default();
        if !entry.contains(&id_str) {
            entry.push(id_str);
        }
    }
    let existing_applied = read_job_backup_baseline(snapshot_dir, job, sheet_id)
        .map(|b| b.applied_tcth_ids)
        .unwrap_or_default();
    let payload = serde_json::json!({
        "savedAtMs": crate::khono_guard::now_ms(),
        "maThuNgan": job.ma_thu_ngan,
        "sheetId": sheet_id,
        "unpaidIdsByMaKh": unpaid_ids,
        "appliedTcthIds": existing_applied,
    });
    if let Ok(txt) = serde_json::to_string_pretty(&payload) {
        if fs::write(&path, txt).is_ok() {
            crate::state::set_mode_600(&path);
        }
    }
}

pub fn merge_applied_tcth_snapshot(
    snapshot_dir: &Path,
    job: &DashboardJob,
    sheet_id: &str,
    newly_applied: &[String],
) {
    if newly_applied.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(snapshot_dir);
    let path = get_job_snapshot_path(snapshot_dir, job, sheet_id);
    let mut base = read_job_backup_baseline(snapshot_dir, job, sheet_id).unwrap_or_default();
    let mut seen: HashSet<String> = base.applied_tcth_ids.iter().cloned().collect();
    for id in newly_applied {
        if seen.insert(id.clone()) {
            base.applied_tcth_ids.push(id.clone());
        }
    }
    if base.applied_tcth_ids.len() > 20_000 {
        let drain_n = base.applied_tcth_ids.len() - 20_000;
        base.applied_tcth_ids.drain(0..drain_n);
    }
    let payload = serde_json::json!({
        "savedAtMs": base.saved_at_ms,
        "maThuNgan": job.ma_thu_ngan,
        "sheetId": sheet_id,
        "unpaidIdsByMaKh": base.unpaid_ids_by_ma_kh,
        "appliedTcthIds": base.applied_tcth_ids,
    });
    if let Ok(txt) = serde_json::to_string_pretty(&payload) {
        if fs::write(&path, txt).is_ok() {
            crate::state::set_mode_600(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_injection_neutralized_even_with_leading_newline() {
        assert_eq!(sanitize_formula_text("=IMPORTXML(\"http://x\")"), "'=IMPORTXML(\"http://x\")");
        assert_eq!(sanitize_formula_text("\n=SUM(A1)"), "'\n=SUM(A1)");
        assert_eq!(sanitize_formula_text("  +cmd|' /C calc'!A0"), "'  +cmd|' /C calc'!A0");
        assert_eq!(sanitize_formula_text("Nguyễn Văn An"), "Nguyễn Văn An");
        assert_eq!(format_phone_for_sheet("0987654321"), "'0987654321");
        assert_eq!(format_phone_for_sheet(" =1+1"), "'=1+1");
    }

    #[test]
    fn stats_block_layout_respects_notes_buffer() {
        let mut row1 = vec!["".to_string(); 14];
        row1[0] = "BANNER".into();
        let mut row2 = vec!["".to_string(); 15];
        row2[0] = "STT".into();
        row2[2] = "Mã khách hàng".into();
        row2[5] = "Tổng tiền".into();
        row2[14] = "Ghi chú thêm".into(); // Col O (index 14) occupied by user note -> customerMaxCol = 15 -> stats at 16 (Q)
        let rows = vec![row1, row2];
        let layout = detect_stats_block_layout(&rows, 1);
        assert_eq!(layout.stats_col_idx, 16);
        assert!(!layout.has_stats_block);
    }

    #[test]
    fn settled_guard_blocks_mass_empty_wipe() {
        let rows = vec![
            vec!["BANNER".into()],
            vec!["STT".into(), "Mã Sổ GCS".into(), "Mã khách hàng".into(), "Tên khách hàng".into(), "Địa chỉ".into(), "Tổng tiền".into()],
            vec!["1".into(), "S1".into(), "PA23PT0001".into(), "Khách A".into(), "ĐC".into(), "500000".into()],
            vec!["2".into(), "S1".into(), "PA23PT0002".into(), "Khách B".into(), "ĐC".into(), "300000".into()],
        ];
        let plan = build_reconcile_plan_for_sheet(&rows, &[], "970438022", "Nhật Tân", None, false, &StateCustomerRules::default());
        assert!(plan.settled_guard);
        assert_eq!(plan.guard_reason.as_deref(), Some("KHONO_SETTLED_EMPTY"));
        assert!(plan.cell_updates.is_empty());
    }
}

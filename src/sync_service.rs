//! Bộ điều phối đồng bộ 2 Pha (Pha 1 API song song + tính Delta trên RAM + ZERO_DEBT + STATE_ONLY;
//! Pha 2 Pool 1..6 phiên Chromium CDP với khóa theo tab & workerLastTabKeys).

use crate::cdp_chrome::{
    activate_sheet_tab, apply_book_insertions, apply_compact_cell_updates,
    download_shared_workbook, ensure_frozen_header_rows, ensure_sheet_summary_stats_block,
    ensure_worker_xvfb, get_chrome_cookies_header, goto_cell_and_paste_tsv,
    open_or_attach_sheet_cdp, paste_table_chunked, wait_until_sheet_saved,
};
use crate::khono_client::{DebtListResponse, KhonoClient};
use crate::khono_guard::now_ms;
use crate::state::{
    extract_sheet_id, format_vn_datetime_now, get_job_tab_lock_key, get_ram_worker_limits,
    get_worker_slot, save_dashboard_config, DashboardConfig, DashboardJob, JobStats, RuntimeState,
    StateDebtSummary, WorkerState,
};
use crate::state_customers::{
    classify_unpaid_debt_scope, compute_debt_records_signature,
};
use crate::xlsx_reconcile::{
    build_blank_sheet_table, build_reconcile_plan_for_sheet, build_tcth_fallback_plan,
    evaluate_tab_stats_and_chart_health, inspect_xlsx_workbook_meta, merge_applied_tcth_snapshot,
    read_job_backup_baseline, read_xlsx_sheet_rows, save_normal_job_snapshot, ReconcilePlan,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSyncResult {
    pub action: String,
    pub timestamp: String,
    pub sheet_name: String,
    pub total_customers: usize,
    pub paid_count: usize,
    pub unpaid_count: usize,
    pub unpaid_amount: i64,
    pub khono_total_debts: usize,
    pub updated_count: usize,
    pub settled_guard: bool,
    pub guard_message: Option<String>,
    pub only_state_debt: bool,
    pub state_unpaid_count: usize,
    pub regular_unpaid_count: usize,
    pub state_customer_names: Vec<String>,
    pub khono_debt_signature: Option<String>,
}

pub fn is_zero_debt_result(r: &JobSyncResult) -> bool {
    if r.action == "SETTLED_GUARD" {
        return false;
    }
    if r.settled_guard && r.action != "RECONCILED_SETTLED_TCTH" {
        return false;
    }
    r.unpaid_count == 0 && r.unpaid_amount <= 0 && r.khono_total_debts == 0
}

pub fn is_state_only_result(r: &JobSyncResult) -> bool {
    if r.action == "SETTLED_GUARD" {
        return false;
    }
    if r.settled_guard && r.action != "RECONCILED_SETTLED_TCTH" {
        return false;
    }
    if is_zero_debt_result(r) {
        return false;
    }
    r.only_state_debt && r.unpaid_count > 0 && r.regular_unpaid_count == 0
}

pub struct DashboardContext {
    pub root_dir: PathBuf,
    pub config_file: PathBuf,
    pub backups_dir: PathBuf,
    pub frontend_dir: PathBuf,
    pub khono: Arc<KhonoClient>,
    pub config: Arc<Mutex<DashboardConfig>>,
    pub runtime: Arc<Mutex<RuntimeState>>,
}

impl DashboardContext {
    pub fn log(&self, level: &str, msg: impl Into<String>) {
        self.runtime.lock().unwrap().add_log(level, msg);
    }

    pub fn persist_config(&self) {
        let cfg = self.config.lock().unwrap().clone();
        let _ = save_dashboard_config(&self.config_file, &cfg);
    }

    pub async fn prepare_khono_and_collectors(&self) -> Result<(), String> {
        let now = now_ms();
        let last_verified = self.runtime.lock().unwrap().last_account_verified_at;
        let needs_check = {
            let s = self.khono.session.lock().unwrap();
            !s.connected || now - last_verified > 15 * 60 * 1000
        };
        if needs_check {
            let ok = self.khono.verify_session(true, true).await;
            if ok {
                self.runtime.lock().unwrap().last_account_verified_at = now_ms();
            } else {
                let err = self
                    .khono
                    .session
                    .lock()
                    .unwrap()
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "Phiên Kho Nợ chưa kết nối.".into());
                return Err(err);
            }
        }
        let has_collectors = !self.runtime.lock().unwrap().cached_collectors.is_empty();
        if !has_collectors {
            let dvi = self.config.lock().unwrap().ma_dvi_qly.clone();
            let list = self.khono.fetch_collectors(&dvi).await;
            if !list.is_empty() {
                self.runtime.lock().unwrap().cached_collectors = list;
            }
        }
        Ok(())
    }

    pub fn apply_job_result(
        &self,
        job_id: &str,
        result: &JobSyncResult,
        prev_action: Option<&str>,
        prev_status: &str,
        worker_label: Option<usize>,
    ) -> String {
        let prefix = match worker_label {
            Some(w) if w > 1 => format!("[Phiên #{}] ", w),
            _ => String::new(),
        };
        let zero_debt = is_zero_debt_result(result);
        let state_only = !zero_debt && is_state_only_result(result);

        let (job_name, next_status, wait_mins) = {
            let mut cfg = self.config.lock().unwrap();
            let wait_mins = cfg.state_only_interval_minutes;
            let Some(job) = cfg.jobs.iter_mut().find(|j| j.id == job_id) else {
                return "IDLE".into();
            };
            let next_status = if zero_debt {
                "ZERO_DEBT"
            } else if state_only {
                "STATE_ONLY"
            } else if result.action == "SETTLED_GUARD" || result.action == "RECONCILED_SETTLED_TCTH" {
                "SETTLED"
            } else {
                "OK"
            };
            job.last_sync_at = Some(result.timestamp.clone());
            job.last_action = Some(result.action.clone());
            job.last_status = next_status.to_string();
            job.last_error = None;
            job.guard_message = if !zero_debt
                && (result.action == "SETTLED_GUARD" || result.action == "RECONCILED_SETTLED_TCTH")
            {
                result.guard_message.clone()
            } else {
                None
            };
            if zero_debt || state_only {
                job.last_zero_check_at = Some(result.timestamp.clone());
            } else {
                job.last_zero_check_at = None;
            }
            if state_only {
                job.last_state_check_ms = Some(now_ms());
                job.state_debt_signature = result.khono_debt_signature.clone();
                job.state_debt_summary = Some(StateDebtSummary {
                    count: result.state_unpaid_count.max(result.unpaid_count),
                    names: result.state_customer_names.iter().take(20).cloned().collect(),
                });
            } else {
                job.last_state_check_ms = None;
                job.state_debt_signature = None;
                job.state_debt_summary = None;
            }
            if !result.sheet_name.is_empty() {
                job.actual_sheet_name = result.sheet_name.clone();
            }
            job.stats = Some(JobStats {
                total_customers: result.total_customers,
                paid_count: result.paid_count,
                unpaid_count: result.unpaid_count,
                unpaid_amount: result.unpaid_amount,
                khono_total_debts: result.khono_total_debts,
            });
            (job.name.clone(), next_status.to_string(), wait_mins)
        };
        self.persist_config();

        if zero_debt {
            if prev_status != "ZERO_DEBT"
                || result.action == "RECONCILED"
                || result.action == "RECONCILED_SETTLED_TCTH"
            {
                self.log(
                    "INFO",
                    format!(
                        "{}[{}] Xã đã hết nợ ({} đã nộp / 0 còn nợ) -> DỪNG đồng bộ Sheet (sẽ tự chạy lại khi có nợ mới).",
                        prefix, job_name, result.paid_count
                    ),
                );
            }
        } else if state_only {
            if prev_status != "STATE_ONLY"
                || matches!(
                    result.action.as_str(),
                    "RECONCILED" | "POPULATED_BLANK" | "RESET_POPULATED"
                )
            {
                let wait_desc = if wait_mins == 0 {
                    "TẠM DỪNG chờ đồng bộ tay".into()
                } else {
                    format!("đợi chu kỳ dài {} phút/lượt", wait_mins)
                };
                self.log(
                    "INFO",
                    format!(
                        "{}[{}] Chỉ còn {} KH Nhà nước/Kho bạc -> {}.",
                        prefix, job_name, result.unpaid_count, wait_desc
                    ),
                );
            }
        } else if result.action == "SETTLED_GUARD" {
            if prev_action != Some("SETTLED_GUARD") && prev_action != Some("RECONCILED_SETTLED_TCTH")
            {
                self.log(
                    "WARN",
                    format!(
                        "{}[{}] {}",
                        prefix,
                        job_name,
                        result.guard_message.as_deref().unwrap_or("SETTLED_GUARD")
                    ),
                );
            }
        } else {
            self.log(
                "INFO",
                format!(
                    "{}[{}] {} ({} đã nộp / {} còn nợ -> {} đ)",
                    prefix,
                    job_name,
                    result.action,
                    result.paid_count,
                    result.unpaid_count,
                    crate::xlsx_reconcile::format_vn_number(result.unpaid_amount)
                ),
            );
        }
        next_status
    }

    pub async fn sync_single_job_with_slot(
        &self,
        job: &DashboardJob,
        worker_index: usize,
        force_rewrite_blank: bool,
        always_update: bool,
        prefetched_debt: Option<DebtListResponse>,
        prefetched_xlsx: Option<Vec<u8>>,
    ) -> Result<JobSyncResult, String> {
        let sheet_id = extract_sheet_id(&job.sheet_url)
            .ok_or_else(|| "Link Google Sheet không hợp lệ.".to_string())?;
        let (cdp_url_cfg, headless, ma_dvi_default, state_rules) = {
            let c = self.config.lock().unwrap();
            (
                c.cdp_url.clone(),
                c.headless,
                c.ma_dvi_qly.clone(),
                c.state_rules(),
            )
        };
        let slot = get_worker_slot(&self.root_dir, &cdp_url_cfg, worker_index);
        if !slot.is_primary {
            if let Some(dnum) = slot.display_num {
                ensure_worker_xvfb(dnum);
            }
        }
        let ma_dvi = if job.ma_dvi_qly.is_empty() {
            ma_dvi_default
        } else {
            job.ma_dvi_qly.clone()
        };

        let debt_res = match prefetched_debt {
            Some(d) => d,
            None => {
                self.khono
                    .fetch_debt_list(
                        &ma_dvi,
                        &job.ma_thu_ngan,
                        if job.from_date.is_empty() { None } else { Some(&job.from_date) },
                        if job.to_date.is_empty() { None } else { Some(&job.to_date) },
                    )
                    .await?
            }
        };

        let xlsx_bytes = match prefetched_xlsx {
            Some(b) => b,
            None => {
                let cookies = get_chrome_cookies_header(&slot.cdp_url)
                    .await
                    .unwrap_or_default();
                download_shared_workbook(&sheet_id, &cookies).await?
            }
        };

        let requested_tab = if !job.sheet_name.is_empty() {
            Some(job.sheet_name.as_str())
        } else if !job.actual_sheet_name.is_empty() {
            Some(job.actual_sheet_name.as_str())
        } else {
            None
        };
        let (sheet_name, rows) = read_xlsx_sheet_rows(&xlsx_bytes, requested_tab)?;
        let wb_meta = inspect_xlsx_workbook_meta(&xlsx_bytes);
        let colored_cells = wb_meta
            .as_ref()
            .and_then(|m| m.by_sheet_name.get(&sheet_name))
            .map(|t| &t.colored_cells);

        let plan: ReconcilePlan = build_reconcile_plan_for_sheet(
            &rows,
            &debt_res.records,
            &job.ma_thu_ngan,
            &job.name,
            colored_cells,
            false,
            &state_rules,
        );
        let chart_health = evaluate_tab_stats_and_chart_health(
            &sheet_name,
            wb_meta.as_ref(),
            plan.stats_layout.stats_col_idx,
            plan.stats_layout.has_stats_block,
        );

        let now_str = format_vn_datetime_now();

        // 1. Trường hợp Sheet trắng hoặc ép nạp lại từ đầu
        if plan.is_blank || force_rewrite_blank {
            let blank_rows = build_blank_sheet_table(&job.ma_thu_ngan, &job.name, &debt_res.records);
            let mut cdp = open_or_attach_sheet_cdp(
                &slot.cdp_url,
                &slot.profile_dir,
                &slot.display,
                &job.sheet_url,
                &sheet_id,
                headless,
            )
            .await?;
            let _ = activate_sheet_tab(&mut cdp, &sheet_name).await;
            paste_table_chunked(&mut cdp, &blank_rows, 1).await?;
            ensure_frozen_header_rows(&mut cdp, 2).await;
            let _ = ensure_sheet_summary_stats_block(&mut cdp, "F", 14, false, 18, true).await;
            wait_until_sheet_saved(&mut cdp, 6000).await;
            save_normal_job_snapshot(&self.backups_dir, job, &sheet_id, &debt_res.records);

            let total_customers = blank_rows.len().saturating_sub(2);
            let unpaid_amount: i64 = debt_res
                .records
                .iter()
                .map(|r| r.tong_tien.round() as i64)
                .sum();
            let unpaid_list: Vec<_> = debt_res
                .records
                .iter()
                .map(|r| crate::state_customers::UnpaidCustomer {
                    ma_kh: r.ma_kh.clone(),
                    ten_kh: r.ten_kh.clone(),
                    amount: r.tong_tien.round() as i64,
                })
                .collect();
            let scope = classify_unpaid_debt_scope(&unpaid_list, &debt_res.records, &state_rules);
            return Ok(JobSyncResult {
                action: if force_rewrite_blank {
                    "RESET_POPULATED".into()
                } else {
                    "POPULATED_BLANK".into()
                },
                timestamp: now_str,
                sheet_name,
                total_customers,
                paid_count: 0,
                unpaid_count: total_customers,
                unpaid_amount,
                khono_total_debts: debt_res.records.len(),
                updated_count: total_customers,
                settled_guard: false,
                guard_message: None,
                only_state_debt: scope.only_state_debt,
                state_unpaid_count: scope.state_unpaid_count,
                regular_unpaid_count: scope.regular_unpaid_count,
                state_customer_names: scope.state_customer_names,
                khono_debt_signature: Some(scope.khono_debt_signature),
            });
        }

        // 2. Trường hợp khóa bảo vệ quyết toán (`SETTLED_GUARD`) -> thử đối soát bù qua NH/TCTG
        if plan.settled_guard {
            let tcth_res = self
                .khono
                .fetch_paid_tcth_records(&ma_dvi, &job.ma_thu_ngan)
                .await;
            let baseline = read_job_backup_baseline(&self.backups_dir, job, &sheet_id);
            let fallback = build_tcth_fallback_plan(
                &rows,
                &tcth_res.records,
                colored_cells,
                baseline.as_ref(),
                &job.ma_thu_ngan,
                &job.name,
            );
            if fallback.has_updates {
                let mut cdp = open_or_attach_sheet_cdp(
                    &slot.cdp_url,
                    &slot.profile_dir,
                    &slot.display,
                    &job.sheet_url,
                    &sheet_id,
                    headless,
                )
                .await?;
                let _ = activate_sheet_tab(&mut cdp, &sheet_name).await;
                apply_compact_cell_updates(
                    &mut cdp,
                    &fallback.cell_updates,
                    &plan.compact_col_cfg.total_col_letter,
                )
                .await?;
                if !fallback.summary_banner.is_empty() {
                    let _ = goto_cell_and_paste_tsv(&mut cdp, "A1", &fallback.summary_banner).await;
                }
                wait_until_sheet_saved(&mut cdp, 6000).await;
                merge_applied_tcth_snapshot(
                    &self.backups_dir,
                    job,
                    &sheet_id,
                    &fallback.applied_tcth_ids,
                );
                let scope = classify_unpaid_debt_scope(
                    &fallback.unpaid_customers,
                    &debt_res.records,
                    &state_rules,
                );
                return Ok(JobSyncResult {
                    action: "RECONCILED_SETTLED_TCTH".into(),
                    timestamp: now_str,
                    sheet_name,
                    total_customers: fallback.total_customers,
                    paid_count: fallback.paid_count,
                    unpaid_count: fallback.unpaid_count,
                    unpaid_amount: fallback.total_unpaid_amount,
                    khono_total_debts: debt_res.records.len(),
                    updated_count: fallback.cell_updates.len(),
                    settled_guard: true,
                    guard_message: plan.guard_message,
                    only_state_debt: scope.only_state_debt,
                    state_unpaid_count: scope.state_unpaid_count,
                    regular_unpaid_count: scope.regular_unpaid_count,
                    state_customer_names: scope.state_customer_names,
                    khono_debt_signature: Some(scope.khono_debt_signature),
                });
            }

            return Ok(JobSyncResult {
                action: "SETTLED_GUARD".into(),
                timestamp: now_str,
                sheet_name,
                total_customers: plan.total_customers,
                paid_count: plan.paid_count,
                unpaid_count: plan.unpaid_count,
                unpaid_amount: plan.total_unpaid_amount,
                khono_total_debts: debt_res.records.len(),
                updated_count: 0,
                settled_guard: true,
                guard_message: plan.guard_message,
                only_state_debt: false,
                state_unpaid_count: 0,
                regular_unpaid_count: plan.unpaid_count,
                state_customer_names: vec![],
                khono_debt_signature: None,
            });
        }

        // 3. Đối soát Delta bình thường
        let sig_key = format!("{}::{}", sheet_id, sheet_name);
        let has_data_changes = !plan.cell_updates.is_empty()
            || !plan.insertion_plan.insert_blocks.is_empty()
            || !plan.insertion_plan.tail_rows.is_empty();
        let needs_stats_write = !plan.stats_layout.has_stats_block || chart_health.needs_debt_format;
        let prev_sig = self
            .runtime
            .lock()
            .unwrap()
            .last_signatures
            .get(&sig_key)
            .cloned();

        if !has_data_changes && !needs_stats_write && !always_update {
            self.runtime
                .lock()
                .unwrap()
                .last_signatures
                .insert(sig_key, plan.signature.clone());
            save_normal_job_snapshot(&self.backups_dir, job, &sheet_id, &debt_res.records);
            return Ok(JobSyncResult {
                action: "NO_CHANGE".into(),
                timestamp: now_str,
                sheet_name,
                total_customers: plan.total_customers,
                paid_count: plan.paid_count,
                unpaid_count: plan.unpaid_count,
                unpaid_amount: plan.total_unpaid_amount,
                khono_total_debts: debt_res.records.len(),
                updated_count: 0,
                settled_guard: false,
                guard_message: None,
                only_state_debt: plan.debt_scope.only_state_debt,
                state_unpaid_count: plan.debt_scope.state_unpaid_count,
                regular_unpaid_count: plan.debt_scope.regular_unpaid_count,
                state_customer_names: plan.debt_scope.state_customer_names,
                khono_debt_signature: Some(plan.debt_scope.khono_debt_signature),
            });
        }

        let _ = prev_sig;
        let mut cdp = open_or_attach_sheet_cdp(
            &slot.cdp_url,
            &slot.profile_dir,
            &slot.display,
            &job.sheet_url,
            &sheet_id,
            headless,
        )
        .await?;
        let _ = activate_sheet_tab(&mut cdp, &sheet_name).await;

        if !plan.cell_updates.is_empty() {
            apply_compact_cell_updates(
                &mut cdp,
                &plan.cell_updates,
                &plan.compact_col_cfg.total_col_letter,
            )
            .await?;
        }
        if !plan.insertion_plan.insert_blocks.is_empty() || !plan.insertion_plan.tail_rows.is_empty()
        {
            apply_book_insertions(
                &mut cdp,
                &plan.insertion_plan.insert_blocks,
                &plan.insertion_plan.tail_rows,
                plan.append_start_row1_based,
                plan.max_sheet_row1_based,
            )
            .await?;
        }
        if !plan.summary_banner.is_empty() {
            let _ = goto_cell_and_paste_tsv(&mut cdp, "A1", &plan.summary_banner).await;
        }
        ensure_frozen_header_rows(&mut cdp, 2).await;
        if needs_stats_write {
            let _ = ensure_sheet_summary_stats_block(
                &mut cdp,
                &plan.compact_col_cfg.total_col_letter,
                plan.stats_layout.stats_col_idx,
                plan.stats_layout.has_stats_block,
                plan.stats_layout.stats_clear_to_col_idx,
                chart_health.needs_debt_format,
            )
            .await;
        }
        wait_until_sheet_saved(&mut cdp, 6000).await;

        self.runtime
            .lock()
            .unwrap()
            .last_signatures
            .insert(sig_key, plan.signature.clone());
        save_normal_job_snapshot(&self.backups_dir, job, &sheet_id, &debt_res.records);

        Ok(JobSyncResult {
            action: if has_data_changes {
                "RECONCILED".into()
            } else {
                "NO_CHANGE".into()
            },
            timestamp: now_str,
            sheet_name,
            total_customers: plan.total_customers,
            paid_count: plan.paid_count,
            unpaid_count: plan.unpaid_count,
            unpaid_amount: plan.total_unpaid_amount,
            khono_total_debts: debt_res.records.len(),
            updated_count: plan.cell_updates.len()
                + plan.insertion_plan.tail_rows.len()
                + plan
                    .insertion_plan
                    .insert_blocks
                    .iter()
                    .map(|b| b.rows.len())
                    .sum::<usize>(),
            settled_guard: false,
            guard_message: None,
            only_state_debt: plan.debt_scope.only_state_debt,
            state_unpaid_count: plan.debt_scope.state_unpaid_count,
            regular_unpaid_count: plan.debt_scope.regular_unpaid_count,
            state_customer_names: plan.debt_scope.state_customer_names,
            khono_debt_signature: Some(plan.debt_scope.khono_debt_signature),
        })
    }

    pub async fn execute_single_job_sync(
        &self,
        job_id: &str,
        force_rewrite_blank: bool,
        always_update: bool,
    ) -> Result<JobSyncResult, String> {
        let (job, prev_action, prev_status) = {
            let mut rt = self.runtime.lock().unwrap();
            if rt.is_syncing {
                return Err("Đang có 1 tiến trình đồng bộ khác đang chạy, vui lòng đợi vài giây...".into());
            }
            let mut cfg = self.config.lock().unwrap();
            let Some(j) = cfg.jobs.iter_mut().find(|x| x.id == job_id) else {
                return Err("Không tìm thấy xã/sheet này.".into());
            };
            let pa = j.last_action.clone();
            let ps = j.last_status.clone();
            j.last_status = "SYNCING".into();
            j.active_worker = Some(1);
            j.last_error = None;
            rt.is_syncing = true;
            rt.current_sync_job_id = Some(j.id.clone());
            rt.active_sync_job_ids.clear();
            rt.active_sync_job_ids.insert(j.id.clone());
            (j.clone(), pa, ps)
        };

        let outcome = async {
            self.prepare_khono_and_collectors().await?;
            self.sync_single_job_with_slot(&job, 0, force_rewrite_blank, always_update, None, None)
                .await
        }
        .await;

        {
            let mut rt = self.runtime.lock().unwrap();
            rt.is_syncing = false;
            rt.current_sync_job_id = None;
            rt.active_sync_job_ids.clear();
            rt.active_worker_states.clear();
        }
        if let Some(j) = self.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == job_id) {
            j.active_worker = None;
        }

        match outcome {
            Ok(res) => {
                self.apply_job_result(job_id, &res, prev_action.as_deref(), &prev_status, None);
                Ok(res)
            }
            Err(err) => {
                if let Some(j) = self.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == job_id) {
                    j.last_status = "ERROR".into();
                    j.last_error = Some(err.clone());
                    j.last_sync_at = Some(format_vn_datetime_now());
                }
                self.persist_config();
                self.log("ERROR", format!("[{}] {}", job.name, err));
                Err(err)
            }
        }
    }

    pub async fn execute_sync_all_enabled(
        self: &Arc<Self>,
        always_update: bool,
        respect_cooldown: bool,
        from_auto_loop: bool,
    ) -> serde_json::Value {
        if self.runtime.lock().unwrap().is_syncing {
            return serde_json::json!({ "skipped": true, "reason": "already_syncing" });
        }
        if respect_cooldown && self.khono.guard.get_cooldown_remaining_ms() > 0 {
            let st = self.khono.guard.get_status();
            return serde_json::json!({
                "skipped": true,
                "reason": "waf_cooldown",
                "cooldownSecondsRemaining": st.cooldown_seconds_remaining
            });
        }

        let (enabled_jobs, limits, effective_always, state_wait_ms, cdp_url_cfg) = {
            let cfg = self.config.lock().unwrap();
            let enabled: Vec<DashboardJob> = cfg.jobs.iter().filter(|j| j.enabled).cloned().collect();
            let lim = get_ram_worker_limits(cfg.chrome_workers);
            (
                enabled,
                lim,
                always_update || cfg.always_update,
                (cfg.state_only_interval_minutes as i64) * 60 * 1000,
                cfg.cdp_url.clone(),
            )
        };

        if enabled_jobs.is_empty() {
            return serde_json::json!({ "total": 0, "ok": 0, "failed": 0, "deferred": 0 });
        }

        let cycle_start = now_ms();
        let is_state_sleeping = |j: &DashboardJob| -> bool {
            if !from_auto_loop || j.last_status != "STATE_ONLY" {
                return false;
            }
            if state_wait_ms == 0 {
                return true;
            }
            let lc = j.last_state_check_ms.unwrap_or(0);
            lc > 0 && (cycle_start - lc) < state_wait_ms
        };

        let skipped_state_count = enabled_jobs.iter().filter(|j| is_state_sleeping(j)).count();
        let jobs_to_process: Vec<DashboardJob> = enabled_jobs
            .iter()
            .filter(|j| !is_state_sleeping(j))
            .cloned()
            .collect();

        if jobs_to_process.is_empty() {
            self.runtime.lock().unwrap().last_cycle_at = Some(cycle_start);
            return serde_json::json!({
                "total": enabled_jobs.len(),
                "ok": skipped_state_count,
                "failed": 0,
                "deferred": 0,
                "stateOnlySkipped": skipped_state_count
            });
        }

        {
            let mut rt = self.runtime.lock().unwrap();
            rt.is_syncing = true;
            rt.current_sync_job_id = jobs_to_process.first().map(|j| j.id.clone());
            rt.active_sync_job_ids.clear();
            rt.active_worker_states.clear();
        }

        let throttle_before = self.khono.guard.get_status().throttle_streak;
        let prepare_res = self.prepare_khono_and_collectors().await;
        if let Err(err) = prepare_res {
            self.log("ERROR", format!("Chuẩn bị phiên Kho Nợ thất bại: {}", err));
            let mut rt = self.runtime.lock().unwrap();
            rt.is_syncing = false;
            rt.current_sync_job_id = None;
            rt.last_cycle_at = Some(now_ms());
            return serde_json::json!({ "total": enabled_jobs.len(), "ok": 0, "failed": jobs_to_process.len(), "error": err });
        }

        // Pha 1: Gọi API Kho Nợ song song (adaptive concurrency), lọc ZERO_DEBT / STATE_ONLY không đổi / NO_CHANGE
        let primary_slot = get_worker_slot(&self.root_dir, &cdp_url_cfg, 0);
        let shared_cookies = Arc::new(tokio::sync::OnceCell::<String>::new());
        let shared_wbs: Arc<tokio::sync::Mutex<HashMap<String, Vec<u8>>>> =
            Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        struct WriteItem {
            job: DashboardJob,
            prev_action: Option<String>,
            prev_status: String,
            tab_lock_key: String,
            debt: DebtListResponse,
            xlsx: Vec<u8>,
        }

        let write_queue: Arc<Mutex<Vec<WriteItem>>> = Arc::new(Mutex::new(Vec::new()));
        let ok_count = Arc::new(Mutex::new(skipped_state_count));
        let fail_count = Arc::new(Mutex::new(0usize));

        let ctx_p1 = Arc::clone(self);
        let wq_p1 = Arc::clone(&write_queue);
        let ok_p1 = Arc::clone(&ok_count);
        let fail_p1 = Arc::clone(&fail_count);
        let cookies_p1 = Arc::clone(&shared_cookies);
        let wbs_p1 = Arc::clone(&shared_wbs);
        let primary_cdp = primary_slot.cdp_url.clone();

        let deferred = self
            .khono
            .guard
            .run_with_adaptive_concurrency(jobs_to_process, move |job| {
                let ctx = Arc::clone(&ctx_p1);
                let wq = Arc::clone(&wq_p1);
                let ok_c = Arc::clone(&ok_p1);
                let fail_c = Arc::clone(&fail_p1);
                let cookies_cell = Arc::clone(&cookies_p1);
                let wbs = Arc::clone(&wbs_p1);
                let p_cdp = primary_cdp.clone();

                async move {
                    let prev_action = job.last_action.clone();
                    let prev_status = job.last_status.clone();
                    let ma_dvi = if job.ma_dvi_qly.is_empty() {
                        ctx.config.lock().unwrap().ma_dvi_qly.clone()
                    } else {
                        job.ma_dvi_qly.clone()
                    };

                    let debt_res = match ctx
                        .khono
                        .fetch_debt_list(
                            &ma_dvi,
                            &job.ma_thu_ngan,
                            if job.from_date.is_empty() { None } else { Some(&job.from_date) },
                            if job.to_date.is_empty() { None } else { Some(&job.to_date) },
                        )
                        .await
                    {
                        Ok(d) => d,
                        Err(err) => {
                            *fail_c.lock().unwrap() += 1;
                            if prev_status != "ZERO_DEBT" && prev_status != "STATE_ONLY" {
                                if let Some(j) = ctx.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == job.id) {
                                    j.last_status = "ERROR".into();
                                    j.last_error = Some(err.clone());
                                }
                                ctx.persist_config();
                                ctx.log("ERROR", format!("[{}] {}", job.name, err));
                            }
                            return;
                        }
                    };

                    // Xã đang ở ZERO_DEBT: vẫn 0 nợ -> bỏ qua không chạm Chrome/Sheet
                    if prev_status == "ZERO_DEBT" && debt_res.records.is_empty() {
                        if let Some(j) = ctx.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == job.id) {
                            j.last_zero_check_at = Some(format_vn_datetime_now());
                        }
                        *ok_c.lock().unwrap() += 1;
                        return;
                    }

                    // Xã đang ở STATE_ONLY: chữ ký nợ không đổi -> tiếp tục chờ dài
                    if prev_status == "STATE_ONLY" && !effective_always && !debt_res.records.is_empty() {
                        let sig = compute_debt_records_signature(&debt_res.records);
                        if job.state_debt_signature.as_deref() == Some(sig.as_str()) {
                            if let Some(j) = ctx.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == job.id) {
                                j.last_state_check_ms = Some(now_ms());
                                j.last_zero_check_at = Some(format_vn_datetime_now());
                            }
                            ctx.persist_config();
                            *ok_c.lock().unwrap() += 1;
                            return;
                        }
                    }

                    let Some(sid) = extract_sheet_id(&job.sheet_url) else {
                        *fail_c.lock().unwrap() += 1;
                        return;
                    };

                    let cookie_hdr = cookies_cell
                        .get_or_init(|| async {
                            get_chrome_cookies_header(&p_cdp).await.unwrap_or_default()
                        })
                        .await
                        .clone();

                    let xlsx = {
                        let cached = wbs.lock().await.get(&sid).cloned();
                        match cached {
                            Some(b) => b,
                            None => match download_shared_workbook(&sid, &cookie_hdr).await {
                                Ok(b) => {
                                    wbs.lock().await.insert(sid.clone(), b.clone());
                                    b
                                }
                                Err(err) => {
                                    *fail_c.lock().unwrap() += 1;
                                    ctx.log("ERROR", format!("[{}] {}", job.name, err));
                                    return;
                                }
                            },
                        }
                    };

                    // Kiểm tra nhanh trên RAM: nếu NO_CHANGE hoàn toàn thì chốt luôn ở Pha 1 (không mở Chrome)
                    let req_tab = if !job.sheet_name.is_empty() {
                        Some(job.sheet_name.as_str())
                    } else if !job.actual_sheet_name.is_empty() {
                        Some(job.actual_sheet_name.as_str())
                    } else {
                        None
                    };
                    if let Ok((sheet_name, rows)) = read_xlsx_sheet_rows(&xlsx, req_tab) {
                        let wb_meta = inspect_xlsx_workbook_meta(&xlsx);
                        let colored = wb_meta
                            .as_ref()
                            .and_then(|m| m.by_sheet_name.get(&sheet_name))
                            .map(|t| &t.colored_cells);
                        let rules = ctx.config.lock().unwrap().state_rules();
                        let plan = build_reconcile_plan_for_sheet(
                            &rows,
                            &debt_res.records,
                            &job.ma_thu_ngan,
                            &job.name,
                            colored,
                            false,
                            &rules,
                        );
                        let chart_h = evaluate_tab_stats_and_chart_health(
                            &sheet_name,
                            wb_meta.as_ref(),
                            plan.stats_layout.stats_col_idx,
                            plan.stats_layout.has_stats_block,
                        );
                        let needs_write = plan.is_blank
                            || plan.settled_guard
                            || !plan.cell_updates.is_empty()
                            || !plan.insertion_plan.insert_blocks.is_empty()
                            || !plan.insertion_plan.tail_rows.is_empty()
                            || !plan.stats_layout.has_stats_block
                            || chart_h.needs_debt_format
                            || effective_always;
                        if !needs_write {
                            save_normal_job_snapshot(&ctx.backups_dir, &job, &sid, &debt_res.records);
                            let done = JobSyncResult {
                                action: "NO_CHANGE".into(),
                                timestamp: format_vn_datetime_now(),
                                sheet_name,
                                total_customers: plan.total_customers,
                                paid_count: plan.paid_count,
                                unpaid_count: plan.unpaid_count,
                                unpaid_amount: plan.total_unpaid_amount,
                                khono_total_debts: debt_res.records.len(),
                                updated_count: 0,
                                settled_guard: false,
                                guard_message: None,
                                only_state_debt: plan.debt_scope.only_state_debt,
                                state_unpaid_count: plan.debt_scope.state_unpaid_count,
                                regular_unpaid_count: plan.debt_scope.regular_unpaid_count,
                                state_customer_names: plan.debt_scope.state_customer_names,
                                khono_debt_signature: Some(plan.debt_scope.khono_debt_signature),
                            };
                            ctx.apply_job_result(
                                &job.id,
                                &done,
                                prev_action.as_deref(),
                                &prev_status,
                                None,
                            );
                            *ok_c.lock().unwrap() += 1;
                            return;
                        }
                    }

                    let tab_lock_key = get_job_tab_lock_key(&job);
                    wq.lock().unwrap().push(WriteItem {
                        job,
                        prev_action,
                        prev_status,
                        tab_lock_key,
                        debt: debt_res,
                        xlsx,
                    });
                }
            })
            .await;

        let deferred_count = deferred.len();

        // Pha 2: Pool 1..6 phiên Chrome cô lập với khóa theo tab & ưu tiên tab quen
        let q_len = write_queue.lock().unwrap().len();
        if q_len > 0 {
            let pool_size = limits.effective_workers.min(q_len).max(1);
            let active_tab_locks: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
            let mut handles = Vec::with_capacity(pool_size);
            for worker_idx in 0..pool_size {
                let ctx = Arc::clone(self);
                let wq = Arc::clone(&write_queue);
                let locks = Arc::clone(&active_tab_locks);
                let ok_c = Arc::clone(&ok_count);
                let fail_c = Arc::clone(&fail_count);
                let slot = get_worker_slot(&self.root_dir, &cdp_url_cfg, worker_idx);

                handles.push(tokio::spawn(async move {
                    loop {
                        let next_item = {
                            let mut q = wq.lock().unwrap();
                            if q.is_empty() {
                                None
                            } else {
                                let pref = ctx
                                    .runtime
                                    .lock()
                                    .unwrap()
                                    .worker_last_tab_keys
                                    .get(&worker_idx)
                                    .cloned();
                                let mut lks = locks.lock().unwrap();
                                let pick = pref
                                    .as_deref()
                                    .and_then(|p| {
                                        q.iter().position(|it| {
                                            it.tab_lock_key == p && !lks.contains(&it.tab_lock_key)
                                        })
                                    })
                                    .or_else(|| {
                                        q.iter().position(|it| !lks.contains(&it.tab_lock_key))
                                    });
                                match pick {
                                    Some(idx) => {
                                        let it = q.remove(idx);
                                        lks.insert(it.tab_lock_key.clone());
                                        Some(it)
                                    }
                                    None => None,
                                }
                            }
                        };

                        let Some(item) = next_item else {
                            if wq.lock().unwrap().is_empty() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(150)).await;
                            continue;
                        };

                        {
                            let mut rt = ctx.runtime.lock().unwrap();
                            rt.worker_last_tab_keys
                                .insert(worker_idx, item.tab_lock_key.clone());
                            rt.active_worker_states.insert(
                                worker_idx,
                                WorkerState {
                                    worker_index: worker_idx,
                                    worker_label: slot.worker_label,
                                    cdp_port: slot.cdp_port,
                                    display: slot.display.clone(),
                                    running_job_id: item.job.id.clone(),
                                    running_job_name: item.job.name.clone(),
                                },
                            );
                        }

                        match ctx
                            .sync_single_job_with_slot(
                                &item.job,
                                worker_idx,
                                false,
                                effective_always,
                                Some(item.debt),
                                Some(item.xlsx),
                            )
                            .await
                        {
                            Ok(res) => {
                                ctx.apply_job_result(
                                    &item.job.id,
                                    &res,
                                    item.prev_action.as_deref(),
                                    &item.prev_status,
                                    if pool_size > 1 {
                                        Some(slot.worker_label)
                                    } else {
                                        None
                                    },
                                );
                                *ok_c.lock().unwrap() += 1;
                            }
                            Err(err) => {
                                if let Some(j) =
                                    ctx.config.lock().unwrap().jobs.iter_mut().find(|x| x.id == item.job.id)
                                {
                                    j.last_status = "ERROR".into();
                                    j.last_error = Some(err.clone());
                                    j.last_sync_at = Some(format_vn_datetime_now());
                                }
                                ctx.persist_config();
                                ctx.log("ERROR", format!("[{}] {}", item.job.name, err));
                                *fail_c.lock().unwrap() += 1;
                            }
                        }

                        ctx.runtime
                            .lock()
                            .unwrap()
                            .active_worker_states
                            .remove(&worker_idx);
                        locks.lock().unwrap().remove(&item.tab_lock_key);
                    }
                }));
            }
            for h in handles {
                let _ = h.await;
            }
        }

        let final_ok = *ok_count.lock().unwrap();
        let final_fail = *fail_count.lock().unwrap();
        {
            let mut rt = self.runtime.lock().unwrap();
            rt.is_syncing = false;
            rt.current_sync_job_id = None;
            rt.active_sync_job_ids.clear();
            rt.active_worker_states.clear();
            rt.last_cycle_at = Some(now_ms());
        }
        let g_now = self.khono.guard.get_status();
        self.khono.guard.note_cycle_outcome(
            final_ok,
            final_fail,
            deferred_count,
            g_now.throttle_streak > throttle_before || g_now.in_cooldown,
        );

        serde_json::json!({
            "total": enabled_jobs.len(),
            "ok": final_ok,
            "failed": final_fail,
            "deferred": deferred_count,
            "stateOnlySkipped": skipped_state_count
        })
    }

    pub fn spawn_auto_sync_loop(self: &Arc<Self>) {
        let ctx = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let should_run = {
                    let cfg = ctx.config.lock().unwrap();
                    let rt = ctx.runtime.lock().unwrap();
                    if !cfg.auto_sync_enabled || rt.is_syncing || !cfg.jobs.iter().any(|j| j.enabled) {
                        false
                    } else if ctx.khono.guard.get_cooldown_remaining_ms() > 0 {
                        false
                    } else {
                        let interval_ms = (cfg.interval_seconds.max(10) as i64) * 1000;
                        match rt.last_cycle_at {
                            None => true,
                            Some(last) => now_ms() - last >= interval_ms,
                        }
                    }
                };
                if should_run {
                    let always = ctx.config.lock().unwrap().always_update;
                    ctx.runtime.lock().unwrap().last_cycle_at = Some(now_ms());
                    ctx.execute_sync_all_enabled(always, true, true).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::khono_guard::KhonoGuard;
    use crate::state::SessionState;

    fn make_ctx_with_job(status: &str) -> (Arc<DashboardContext>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("khono-sync-test-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = DashboardConfig::default();
        cfg.state_only_interval_minutes = 30;
        cfg.jobs.push(DashboardJob {
            id: "job_1".into(),
            name: "Xã Nhật Tân".into(),
            ma_dvi_qly: "PA23PT".into(),
            ma_thu_ngan: "970438022".into(),
            sheet_url: "https://docs.google.com/spreadsheets/d/14fnaVVUu77bbfxdQ1MS-QKVDQzHLDL5oRbeE1aOun9w/edit".into(),
            sheet_name: String::new(),
            actual_sheet_name: String::new(),
            enabled: true,
            from_date: String::new(),
            to_date: String::new(),
            created_at: String::new(),
            last_sync_at: None,
            last_action: None,
            last_status: status.into(),
            last_error: None,
            guard_message: None,
            stats: None,
            active_worker: None,
            last_zero_check_at: None,
            last_state_check_ms: None,
            state_debt_signature: None,
            state_debt_summary: None,
        });
        let khono = Arc::new(KhonoClient::new(
            Arc::new(KhonoGuard::default()),
            Arc::new(Mutex::new(SessionState::default())),
            dir.join("session.json"),
        ));
        let ctx = Arc::new(DashboardContext {
            root_dir: dir.clone(),
            config_file: dir.join("gsheet-direct-config.json"),
            backups_dir: dir.join("backups"),
            frontend_dir: dir.join("frontend"),
            khono,
            config: Arc::new(Mutex::new(cfg)),
            runtime: Arc::new(Mutex::new(RuntimeState::default())),
        });
        (ctx, dir)
    }

    #[test]
    fn apply_job_result_transitions_zero_debt_state_only_and_settled() {
        let (ctx, dir) = make_ctx_with_job("IDLE");

        // 1. Transition to ZERO_DEBT
        let zero = JobSyncResult {
            action: "RECONCILED".into(),
            timestamp: "14:00:00 15/12/2026".into(),
            sheet_name: "Nhật Tân".into(),
            total_customers: 20,
            paid_count: 20,
            unpaid_count: 0,
            unpaid_amount: 0,
            khono_total_debts: 0,
            updated_count: 1,
            settled_guard: false,
            guard_message: None,
            only_state_debt: false,
            state_unpaid_count: 0,
            regular_unpaid_count: 0,
            state_customer_names: vec![],
            khono_debt_signature: None,
        };
        assert_eq!(ctx.apply_job_result("job_1", &zero, None, "IDLE", None), "ZERO_DEBT");
        {
            let cfg = ctx.config.lock().unwrap();
            assert_eq!(cfg.jobs[0].last_status, "ZERO_DEBT");
            assert_eq!(cfg.jobs[0].actual_sheet_name, "Nhật Tân");
        }

        // 2. Transition to STATE_ONLY
        let state_only = JobSyncResult {
            action: "RECONCILED".into(),
            timestamp: "14:05:00 15/12/2026".into(),
            sheet_name: "Nhật Tân".into(),
            total_customers: 20,
            paid_count: 18,
            unpaid_count: 2,
            unpaid_amount: 900_000,
            khono_total_debts: 2,
            updated_count: 1,
            settled_guard: false,
            guard_message: None,
            only_state_debt: true,
            state_unpaid_count: 2,
            regular_unpaid_count: 0,
            state_customer_names: vec!["UBND xã Nhật Tân".into(), "Trường TH Nhật Tân".into()],
            khono_debt_signature: Some("abc123".into()),
        };
        assert_eq!(ctx.apply_job_result("job_1", &state_only, Some("RECONCILED"), "ZERO_DEBT", None), "STATE_ONLY");
        {
            let cfg = ctx.config.lock().unwrap();
            assert_eq!(cfg.jobs[0].last_status, "STATE_ONLY");
            assert_eq!(cfg.jobs[0].state_debt_signature.as_deref(), Some("abc123"));
            assert_eq!(cfg.jobs[0].state_debt_summary.as_ref().unwrap().count, 2);
        }

        // 3. SETTLED_GUARD never becomes ZERO_DEBT even if khono_total_debts == 0
        let settled = JobSyncResult {
            action: "SETTLED_GUARD".into(),
            timestamp: "14:10:00 15/12/2026".into(),
            sheet_name: "Nhật Tân".into(),
            total_customers: 20,
            paid_count: 15,
            unpaid_count: 5,
            unpaid_amount: 1_500_000,
            khono_total_debts: 0,
            updated_count: 0,
            settled_guard: true,
            guard_message: Some("BẢO VỆ QUYẾT TOÁN".into()),
            only_state_debt: false,
            state_unpaid_count: 0,
            regular_unpaid_count: 5,
            state_customer_names: vec![],
            khono_debt_signature: None,
        };
        assert!(!is_zero_debt_result(&settled));
        assert!(!is_state_only_result(&settled));
        assert_eq!(ctx.apply_job_result("job_1", &settled, Some("RECONCILED"), "STATE_ONLY", None), "SETTLED");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn execute_sync_all_enabled_respects_waf_cooldown() {
        let (ctx, dir) = make_ctx_with_job("IDLE");
        ctx.khono.guard.trigger_throttle("WAF 403", Some(60_000));
        let summary = ctx.execute_sync_all_enabled(false, true, false).await;
        assert_eq!(summary.get("skipped").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(summary.get("reason").and_then(|v| v.as_str()), Some("waf_cooldown"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

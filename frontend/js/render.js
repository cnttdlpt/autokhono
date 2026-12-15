import { resolveApiBaseUrl } from '../config.js';
import { escapeHtml, formatApiLabel, formatMoney } from './utils.js';

let quickMapRenderedKey = '';
let lastCollectorSig = '';

export function invalidateRenderCaches() {
  quickMapRenderedKey = '';
  lastCollectorSig = '';
}

export function renderApiPill({ connected = true, errorMessage = '' } = {}) {
  const dot = document.getElementById('dotApi');
  const txt = document.getElementById('txtApi');
  const btn = document.getElementById('btnApiConfig');
  if (!dot || !txt || !btn) return;

  const base = resolveApiBaseUrl();
  if (connected) {
    dot.className = 'dot dot-green';
    txt.textContent = base ? formatApiLabel(base).replace('API: ', '') : 'API';
    btn.title = base ? `Backend API: ${base} (Bấm để đổi)` : 'Backend API: Cùng nguồn (Bấm để đổi)';
  } else {
    dot.className = 'dot dot-red';
    txt.textContent = 'Mất API';
    btn.title = errorMessage || 'Không kết nối được tới Backend API';
  }
}

export function renderCollectors(list, jobs = []) {
  const sel = document.getElementById('selCollector');
  if (!sel || !Array.isArray(list) || list.length === 0) return;

  const attachedSet = new Set(jobs.map((j) => j.maThuNgan));
  const sig = list.map((c) => `${c.userName}:${attachedSet.has(c.userName) ? 1 : 0}`).join('|');
  if (sig === lastCollectorSig) return;
  lastCollectorSig = sig;

  const prevVal = sel.value;
  sel.innerHTML = '<option value="">-- Chọn xã hoặc tự nhập mã --</option>';
  for (const c of list) {
    const opt = document.createElement('option');
    opt.value = c.userName;
    opt.dataset.name = c.hoTen || c.userName;
    const mark = attachedSet.has(c.userName) ? '✓ ' : '';
    const suffix = attachedSet.has(c.userName) ? ' [đã gắn]' : '';
    opt.textContent = `${mark}${c.hoTen || c.userName} (${c.userName})${suffix}`;
    sel.appendChild(opt);
  }
  if (prevVal) sel.value = prevVal;
}

export function renderQuickMap(collectors, jobs, quickMapOpen) {
  if (!quickMapOpen) return;
  const tbody = document.getElementById('quickMapTbody');
  const summaryEl = document.getElementById('quickMapSummary');
  if (!tbody || !summaryEl) return;

  if (!Array.isArray(collectors) || collectors.length === 0) {
    summaryEl.textContent = '';
    tbody.innerHTML =
      '<tr><td colspan="3" class="empty-cell">Chưa có danh bạ xã. Hãy bấm vào nút <strong>Kho Nợ</strong> trên thanh tiêu đề để đăng nhập.</td></tr>';
    return;
  }

  if (document.activeElement && tbody.contains(document.activeElement)) {
    return;
  }

  const jobsByCode = new Map();
  for (const j of jobs) {
    if (!jobsByCode.has(j.maThuNgan)) jobsByCode.set(j.maThuNgan, j);
  }
  const attachedCount = collectors.filter((c) => jobsByCode.has(c.userName)).length;
  summaryEl.textContent = `Đã gắn: ${attachedCount}/${collectors.length} xã`;

  const key = collectors.map((c) => `${c.userName}:${jobsByCode.get(c.userName)?.sheetUrl || ''}`).join('|');
  if (key === quickMapRenderedKey) return;
  quickMapRenderedKey = key;

  tbody.innerHTML = collectors
    .map((c) => {
      const existing = jobsByCode.get(c.userName);
      const label = c.hoTen || c.userName;
      const safeCode = escapeHtml(c.userName);
      const safeName = escapeHtml(label);
      const curUrl = existing ? existing.sheetUrl : '';
      const badge = existing
        ? '<span class="badge badge-ok badge-ml">Đã gắn</span>'
        : '<span class="badge badge-idle badge-ml">Chưa gắn</span>';
      return `
        <tr>
          <td class="quick-map-col-name">
            <strong>${safeName}</strong>${badge}
            <div class="sub-text">Mã TN: ${safeCode}</div>
          </td>
          <td class="quick-map-col-url">
            <input class="quick-map-input" id="qm_url_${safeCode}" value="${escapeHtml(curUrl)}" placeholder="Dán link Google Sheet của ${safeName}..." />
          </td>
          <td class="quick-map-col-actions">
            <div class="actions">
              <button class="btn btn-outline btn-xs" data-qm-action="save" data-code="${safeCode}">Lưu</button>
              <button class="btn btn-green btn-xs" data-qm-action="save-sync" data-code="${safeCode}">Lưu &amp; Kéo</button>
            </div>
          </td>
        </tr>
      `;
    })
    .join('');
}

function renderStatusHeaders(data) {
  const kh = data.khonoSession || {};
  const guard = data.khonoGuard || {};
  const dotKh = document.getElementById('dotKhono');
  const txtKh = document.getElementById('txtKhono');
  const btnKh = document.getElementById('btnKhonoStatus');
  if (dotKh && txtKh) {
    if (kh.connected) {
      const userLabel = kh.account?.hoTen || kh.username || 'Đã kết nối';
      if (guard.inCooldown) {
        dotKh.className = 'dot dot-amber';
        txtKh.textContent = `WAF giãn ${guard.cooldownSecondsRemaining}s`;
        if (btnKh) btnKh.title = `Kho Nợ: ${userLabel} · WAF tạm giãn ${guard.cooldownSecondsRemaining}s (${guard.currentConcurrency}/${guard.maxConcurrency} luồng)`;
      } else if (guard.throttled) {
        dotKh.className = 'dot dot-amber';
        txtKh.textContent = `${userLabel} (${guard.currentConcurrency}/${guard.maxConcurrency})`;
        if (btnKh) btnKh.title = `Kho Nợ: ${userLabel} · Đang chạy ${guard.currentConcurrency}/${guard.maxConcurrency} luồng`;
      } else {
        dotKh.className = 'dot dot-green';
        txtKh.textContent = userLabel;
        if (btnKh) btnKh.title = `Kho Nợ: ${userLabel} (${kh.account?.maDviQly || 'PA23PT'}) · Bấm để đổi tài khoản`;
      }
    } else {
      dotKh.className = 'dot dot-red';
      txtKh.textContent = 'Chưa đăng nhập Kho Nợ';
      if (btnKh) btnKh.title = 'Phiên Kho Nợ đã hết hạn — bấm để đăng nhập lại';
    }
  }

  const ch = data.chromeStatus || {};
  const dotCh = document.getElementById('dotChrome');
  const txtCh = document.getElementById('txtChrome');
  const btnCh = document.getElementById('btnChromeStatus');
  if (dotCh && txtCh) {
    if (ch.running && !ch.needsGoogleLogin) {
      dotCh.className = 'dot dot-green';
      txtCh.textContent = `Chrome (${ch.totalTabs} tab)`;
      if (btnCh) btnCh.title = `Chrome CDP đang chạy (${ch.totalTabs} tab Google Sheet)`;
    } else if (ch.running && ch.needsGoogleLogin) {
      dotCh.className = 'dot dot-amber';
      txtCh.textContent = 'Chrome cần đăng nhập';
      if (btnCh) btnCh.title = 'Cần đăng nhập Google trên máy chủ Debian';
    } else {
      dotCh.className = 'dot dot-amber';
      txtCh.textContent = 'Chrome chưa mở';
      if (btnCh) btnCh.title = 'Chrome sẽ tự mở khi đồng bộ — bấm để mở trước';
    }
  }

  const ms = data.multiSession || {};
  const txtWk = document.getElementById('txtWorkers');
  const dotWk = document.getElementById('dotWorkers');
  const pillWk = document.getElementById('pillWorkers');
  if (txtWk && dotWk && ms.effectiveWorkers) {
    const ramGb = (Number(ms.totalRamMb || 0) / 1024).toFixed(1);
    const busyCount = (ms.workers || []).length;
    const clamped = ms.requestedWorkers > 0 && ms.effectiveWorkers < ms.requestedWorkers;
    dotWk.className = clamped ? 'dot dot-amber' : 'dot dot-green';
    txtWk.textContent = busyCount > 0 ? `Đang ghi ${busyCount}/${ms.effectiveWorkers}` : `${ms.effectiveWorkers} phiên · ${ramGb}GB`;
    if (pillWk) {
      pillWk.title = `Đa phiên Chrome: ${busyCount}/${ms.effectiveWorkers} đang chạy · RAM máy chủ ${ramGb} GB`;
    }
  }
}

function classifyFilterGroup(job) {
  if (!job.enabled || job.lastStatus === 'ERROR' || job.lastStatus === 'SETTLED') return 'ISSUE';
  if (job.lastStatus === 'ZERO_DEBT') return 'ZERO_DEBT';
  if (job.lastStatus === 'STATE_ONLY') return 'STATE_ONLY';
  return 'ACTIVE';
}

function isSafeGoogleSheetHref(rawUrl) {
  try {
    const u = new URL(String(rawUrl || '').trim());
    return (
      u.protocol === 'https:' &&
      u.hostname.toLowerCase() === 'docs.google.com' &&
      /^\/spreadsheets\/d\/[a-zA-Z0-9_-]{10,128}(\/|$)/.test(u.pathname)
    );
  } catch {
    return false;
  }
}

function formatShortTime(ts) {
  if (!ts) return '-';
  const s = String(ts).trim();
  const m = s.match(/(\d{1,2}:\d{2}(?::\d{2})?)/);
  return m ? m[1] : s;
}

function renderScheduleSummary(cfg = {}) {
  const el = document.getElementById('scheduleSummary');
  if (!el) return;
  const sec = Number(cfg.intervalSeconds || 60);
  const intText = sec >= 60 && sec % 60 === 0 ? `${sec / 60}p` : `${sec}s`;
  const stateMin = Number(cfg.stateOnlyIntervalMinutes ?? 30);
  const stateText = stateMin === 0 ? 'NN tạm dừng' : `NN ${stateMin}p`;
  el.textContent = `${intText} · ${stateText}`;
}

function renderFilterCounts(jobs, shownCount, statusFilter, searchQuery) {
  let cActive = 0;
  let cState = 0;
  let cZero = 0;
  let cIssue = 0;
  for (const j of jobs) {
    const grp = classifyFilterGroup(j);
    if (grp === 'ACTIVE') cActive++;
    else if (grp === 'STATE_ONLY') cState++;
    else if (grp === 'ZERO_DEBT') cZero++;
    else cIssue++;
  }
  const setText = (id, v) => {
    const el = document.getElementById(id);
    if (el) el.textContent = String(v);
  };
  setText('cntAll', jobs.length);
  setText('cntActive', cActive);
  setText('cntState', cState);
  setText('cntZero', cZero);
  setText('cntIssue', cIssue);

  const meta = document.getElementById('tableCountMeta');
  if (meta) {
    meta.textContent =
      statusFilter !== 'ALL' || searchQuery
        ? `Hiển thị ${shownCount}/${jobs.length} xã`
        : `${jobs.length} xã`;
  }
}

export function renderJobsTable(data, { statusFilter = 'ALL', searchQuery = '' } = {}) {
  const jobs = data.jobs || [];
  const tbody = document.getElementById('jobsTbody');
  if (!tbody) return;

  const q = String(searchQuery || '').trim().toLowerCase();
  const filtered = jobs.filter((j) => {
    if (statusFilter !== 'ALL' && classifyFilterGroup(j) !== statusFilter) {
      return false;
    }
    if (q) {
      const hay = `${j.name || ''} ${j.maThuNgan || ''} ${j.sheetName || ''} ${j.actualSheetName || ''}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });

  renderFilterCounts(jobs, filtered.length, statusFilter, q);

  if (jobs.length === 0) {
    tbody.innerHTML =
      '<tr><td colspan="5" class="empty-cell">Chưa có xã nào. Bấm <strong>+ Thêm xã</strong> ở góc trên để gắn Google Sheet.</td></tr>';
    return;
  }

  if (filtered.length === 0) {
    tbody.innerHTML =
      '<tr><td colspan="5" class="empty-cell">Không có xã nào khớp bộ lọc hiện tại.</td></tr>';
    return;
  }

  const activeList = Array.isArray(data.activeSyncJobIds) ? data.activeSyncJobIds : [];
  const waitMin = Number(data.config?.stateOnlyIntervalMinutes ?? 30);

  tbody.innerHTML = filtered
    .map((j) => {
      const isRunningThis =
        (data.isSyncing && (activeList.includes(j.id) || data.currentSyncJobId === j.id)) || j.lastStatus === 'SYNCING';

      let statusBadge = '<span class="badge badge-idle">Chờ chạy</span>';
      if (isRunningThis) {
        const wkTxt = j.activeWorker ? ` #${j.activeWorker}` : '';
        statusBadge = `<span class="badge badge-run">Đang đồng bộ${wkTxt}...</span>`;
      } else if (j.lastStatus === 'OK') {
        const lbl =
          j.lastAction === 'POPULATED_BLANK'
            ? 'Đã nạp Sheet'
            : j.lastAction === 'RESET_POPULATED'
              ? 'Đã nạp lại'
              : j.lastAction === 'NO_CHANGE'
                ? 'Ổn định'
                : 'Đã đối soát';
        statusBadge = `<span class="badge badge-ok">${lbl}</span>`;
      } else if (j.lastStatus === 'ZERO_DEBT') {
        statusBadge = j.enabled
          ? '<span class="badge badge-zero">Nợ = 0 · Tạm dừng</span>'
          : '<span class="badge badge-zero">Nợ = 0 · Đang tắt</span>';
      } else if (j.lastStatus === 'STATE_ONLY') {
        const stateCount = Number(j.stateDebtSummary?.count ?? j.stats?.unpaidCount ?? 0);
        statusBadge = !j.enabled
          ? `<span class="badge badge-state">KH Nhà nước (${stateCount}) · Tắt</span>`
          : waitMin === 0
            ? `<span class="badge badge-state">KH Nhà nước (${stateCount}) · Tạm dừng</span>`
            : `<span class="badge badge-state">KH Nhà nước (${stateCount}) · Chờ ${waitMin}p</span>`;
      } else if (j.lastStatus === 'SETTLED') {
        const lbl = j.lastAction === 'RECONCILED_SETTLED_TCTH' ? 'Quyết toán · Thu hộ' : 'Đã quyết toán';
        statusBadge = `<span class="badge badge-warn">${lbl}</span>`;
      } else if (j.lastStatus === 'ERROR') {
        statusBadge = '<span class="badge badge-err">Lỗi</span>';
      }

      // Single crisp status subline (no duplicated pause sentence)
      let statusNoteHtml = '';
      if (j.lastError) {
        statusNoteHtml = `<div class="status-sub status-sub-err">${escapeHtml(j.lastError)}</div>`;
      } else if (j.guardMessage) {
        statusNoteHtml = `<div class="status-sub status-sub-warn">${escapeHtml(j.guardMessage)}</div>`;
      } else if (j.lastStatus === 'STATE_ONLY' && Array.isArray(j.stateDebtSummary?.names) && j.stateDebtSummary.names.length > 0) {
        const uniqueNames = [...new Set(j.stateDebtSummary.names)];
        const preview = uniqueNames.slice(0, 2).join(', ');
        const extra = uniqueNames.length > 2 ? ` (+${uniqueNames.length - 2})` : '';
        const fullTitle = escapeHtml(uniqueNames.join(', '));
        statusNoteHtml = `<div class="status-sub status-sub-state" title="${fullTitle}">${escapeHtml(preview + extra)}</div>`;
      } else if (j.lastStatus === 'ZERO_DEBT' && j.lastZeroCheckAt) {
        statusNoteHtml = `<div class="status-sub status-sub-muted">Kiểm tra: ${escapeHtml(formatShortTime(j.lastZeroCheckAt))} · Tự chạy khi có nợ</div>`;
      }

      const paid = Number(j.stats?.paidCount || 0);
      const unpaid = Number(j.stats?.unpaidCount || 0);
      const total = paid + unpaid;
      const pct = total > 0 ? Math.round((paid / total) * 100) : 0;
      const progressHtml = j.stats
        ? `<div class="progress-nums"><strong class="text-green">${paid.toLocaleString('vi-VN')}</strong> / <strong class="${unpaid > 0 ? 'text-red' : 'text-green'}">${unpaid.toLocaleString('vi-VN')}</strong> nợ <span class="sub-text">(${pct}%)</span></div>
           <div class="progress-bar"><div class="progress-fill" style="width:${pct}%"></div></div>`
        : '<span class="sub-text">Chưa có dữ liệu</span>';

      const amt = Number(j.stats?.unpaidAmount || 0);
      const amtClass = amt > 0 ? 'has-debt' : 'zero-debt';
      const amtHtml = j.stats
        ? `<div class="amount-val ${amtClass}">${formatMoney(amt)}</div>
           <div class="time-sub" title="${escapeHtml(j.lastSyncAt || '')}">${escapeHtml(formatShortTime(j.lastSyncAt))}</div>`
        : '<span class="sub-text">-</span>';

      const tabLabel = j.sheetName || j.actualSheetName || 'Tab đầu';
      const offTag = !j.enabled ? '<span class="tag-off">Tắt</span>' : '';
      const safeId = escapeHtml(j.id);
      const sheetLinkHtml = isSafeGoogleSheetHref(j.sheetUrl)
        ? `<a class="sheet-link" href="${escapeHtml(j.sheetUrl)}" target="_blank" rel="noopener noreferrer" title="Mở Google Sheet tab ${escapeHtml(tabLabel)}">${escapeHtml(tabLabel)} ↗</a>`
        : `<span class="sub-text" title="Link Google Sheet không hợp lệ">${escapeHtml(tabLabel)}</span>`;

      return `
        <tr>
          <td class="commune-cell">
            <div class="commune-head">
              <span class="commune-name">${escapeHtml(j.name)}</span>
              ${offTag}
            </div>
            <div class="commune-meta">
              <span>${escapeHtml(j.maThuNgan)}</span>
              <span>·</span>
              ${sheetLinkHtml}
            </div>
          </td>
          <td>${statusBadge}${statusNoteHtml}</td>
          <td class="progress-cell">${progressHtml}</td>
          <td class="col-num">${amtHtml}</td>
          <td class="col-actions">
            <div class="row-actions">
              <button class="btn btn-outline btn-xs" ${data.isSyncing ? 'disabled' : ''} data-job-action="sync" data-id="${safeId}">Đồng bộ</button>
              <button class="btn-icon" type="button" data-job-menu="${safeId}" aria-label="Thao tác khác cho ${escapeHtml(j.name)}" title="Thêm thao tác">⋯</button>
            </div>
          </td>
        </tr>
      `;
    })
    .join('');
}

export function renderState(data, { quickMapOpen = false, statusFilter = 'ALL', searchQuery = '' } = {}) {
  renderApiPill({ connected: true });
  renderStatusHeaders(data);

  document.getElementById('chkAutoSync').checked = Boolean(data.config?.autoSyncEnabled);
  document.getElementById('selInterval').value = String(data.config?.intervalSeconds || 60);
  document.getElementById('selStateOnlyInterval').value = String(data.config?.stateOnlyIntervalMinutes ?? 30);
  document.getElementById('selChromeWorkers').value = String(data.config?.chromeWorkers ?? 0);
  document.getElementById('chkAlwaysUpdate').checked = Boolean(data.config?.alwaysUpdate);
  document.getElementById('btnSyncAll').disabled = Boolean(data.isSyncing);
  renderScheduleSummary(data.config);

  const customRuleCount =
    (data.config?.stateCustomerCodes?.length || 0) +
    (data.config?.stateKeywords?.length || 0) +
    (data.config?.stateExcludedCodes?.length || 0);
  const btnStateCfg = document.getElementById('btnStateCustomerConfig');
  if (btnStateCfg) {
    btnStateCfg.textContent = customRuleCount > 0 ? `Bộ lọc KH Nhà nước (${customRuleCount})` : 'Bộ lọc KH Nhà nước';
  }

  renderCollectors(data.collectors, data.jobs || []);
  renderQuickMap(data.collectors || [], data.jobs || [], quickMapOpen);

  const jobs = data.jobs || [];
  const enabledJobs = jobs.filter((j) => j.enabled);
  const enabledCount = enabledJobs.filter((j) => j.lastStatus !== 'ZERO_DEBT' && j.lastStatus !== 'STATE_ONLY').length;
  const zeroPausedCount = enabledJobs.filter((j) => j.lastStatus === 'ZERO_DEBT').length;
  const statePausedCount = enabledJobs.filter((j) => j.lastStatus === 'STATE_ONLY').length;
  let totalPaid = 0;
  let totalUnpaid = 0;
  let totalAmt = 0;
  for (const j of jobs) {
    if (j.stats) {
      totalPaid += Number(j.stats.paidCount || 0);
      totalUnpaid += Number(j.stats.unpaidCount || 0);
      totalAmt += Number(j.stats.unpaidAmount || 0);
    }
  }
  const totalCust = totalPaid + totalUnpaid;
  const pct = totalCust > 0 ? ((totalPaid / totalCust) * 100).toFixed(1) : '0.0';

  document.getElementById('kpiJobs').textContent = jobs.length;
  const kpiParts = [`${enabledCount} chạy`];
  if (zeroPausedCount > 0) kpiParts.push(`${zeroPausedCount} nợ = 0`);
  if (statePausedCount > 0) kpiParts.push(`${statePausedCount} Nhà nước`);
  document.getElementById('kpiJobsEnabled').textContent =
    zeroPausedCount > 0 || statePausedCount > 0 ? kpiParts.join(' · ') : `${enabledCount} đang bật`;
  document.getElementById('kpiPaid').textContent = totalPaid.toLocaleString('vi-VN');
  document.getElementById('kpiPaidPct').textContent = `${pct}% tổng ${totalCust.toLocaleString('vi-VN')} KH`;
  document.getElementById('kpiUnpaid').textContent = totalUnpaid.toLocaleString('vi-VN');
  document.getElementById('kpiAmount').textContent = formatMoney(totalAmt);
  document.getElementById('kpiLastCycle').textContent = data.lastCycleAt
    ? `Chu kỳ gần nhất: ${new Date(data.lastCycleAt).toLocaleTimeString('vi-VN')}`
    : 'Chưa chạy lượt nào';

  renderJobsTable(data, { statusFilter, searchQuery });

  const logs = data.liveLogs || [];
  const previewEl = document.getElementById('logLatestPreview');
  if (previewEl) {
    if (logs.length > 0) {
      const top = logs[0];
      previewEl.textContent = `[${top.time}] ${top.message}`;
    } else {
      previewEl.textContent = 'Chưa có nhật ký nào';
    }
  }

  const logBox = document.getElementById('logBox');
  if (logBox) {
    logBox.innerHTML = logs.length
      ? logs
          .map(
            (l) =>
              `<div class="log-line log-${escapeHtml(l.level)}">[${escapeHtml(l.time)}] [${escapeHtml(l.level)}] ${escapeHtml(l.message)}</div>`
          )
          .join('')
      : '<div class="log-line">Chưa có nhật ký nào.</div>';
  }
}

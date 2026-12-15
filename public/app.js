// Hỗ trợ truy cập cả khi mở trực tiếp qua file:/// trong trình duyệt
if (typeof window !== 'undefined' && window.location && (window.location.protocol === 'file:' || !window.location.host)) {
  const _origFetch = window.fetch;
  window.fetch = function(input, init) {
    if (typeof input === 'string' && input.startsWith('/')) {
      input = 'http://localhost:3344' + input;
    }
    return _origFetch.call(this, input, init);
  };
}

// Tự động chèn X-Admin-Token vào mọi request khi Backend bật ADMIN_TOKEN
(function () {
  if (typeof window === 'undefined') return;
  const _origFetch = window.fetch;
  window.fetch = function (input, init) {
    let token = '';
    try { token = localStorage.getItem('khono_admin_token') || ''; } catch {}
    if (!token) return _origFetch.call(this, input, init);
    const headers = new Headers((init && init.headers) || {});
    if (!headers.has('X-Admin-Token')) headers.set('X-Admin-Token', token);
    return _origFetch.call(this, input, { ...(init || {}), headers });
  };
})();

// Trạng thái toàn cục trên trình duyệt
let currentTab = 'ALL'; // 'ALL' | 'BANK' | 'TCTG' | 'HISTORY'
let allBatches = [];
let bankBatches = [];
let tctgBatches = [];
let selectedBatchKeys = new Set();
let approvalHistory = [];
let autoPilotState = { enabled: false, intervalMinutes: 15, scope: 'ALL', dateScope: 'N_AND_N1' };
let serverDayN = '';
let serverDayNMinus1 = '';

// Trạng thái Modal Xem & Tích Hóa đơn chi tiết của 1 lô
let activeModalBatch = null;
let modalInvoices = [];
let modalCheckedIds = new Set();

function formatMoney(val) {
  const num = Number(val || 0);
  return num.toLocaleString('vi-VN') + ' ₫';
}

function formatNumber(val) {
  return Number(val || 0).toLocaleString('vi-VN');
}

function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function showToast(message, type = 'info') {
  const container = document.getElementById('toastContainer');
  if (!container) return;
  const el = document.createElement('div');
  el.className = `toast-item ${type === 'success' ? 'toast-success' : type === 'error' ? 'toast-error' : ''}`;
  const icon =
    type === 'success'
      ? 'fa-circle-check'
      : type === 'error'
      ? 'fa-triangle-exclamation'
      : 'fa-circle-info';
  el.innerHTML = `<i class="fa-solid ${icon}" style="margin-top:2px;"></i><div>${escapeHtml(message)}</div>`;
  container.appendChild(el);
  setTimeout(() => {
    el.remove();
  }, 5500);
}

// Khởi tạo khi trang tải xong
window.addEventListener('DOMContentLoaded', async () => {
  const now = new Date();
  const thangEl = document.getElementById('selectThang');
  const namEl = document.getElementById('selectNam');
  if (thangEl) thangEl.value = String(now.getMonth() + 1);
  if (namEl) namEl.value = String(now.getFullYear());

  await loadSystemStatus();
  await fetchBatches();
  await loadHistory();

  // Định kỳ cập nhật trạng thái Auto-Pilot, Excel Realtime và lịch sử mỗi 15 giây
  setInterval(async () => {
    await loadSystemStatus(true);
    if (autoPilotState.enabled) {
      await loadHistory(true);
    }
    if (excelRealtimeStateUI.enabled) {
      await loadExcelRealtimeConfigFromBackend(true);
    }
  }, 15000);

  // Khởi tạo Mô-đun Tự Động Đối Soát Gạch Nợ (Xã Nhật Tân & Toàn Huyện)
  initReconciliationModule();
  loadExcelRealtimeConfigFromBackend(true);
  if (window.location.hash === '#gach-no' || window.location.hash === '#reconcile') {
    switchMainView('RECONCILE');
  }
});

async function loadSystemStatus(silent = false) {
  try {
    const res = await fetch('/api/status');
    const data = await res.json();

    const lanEl = document.getElementById('lanUrlText');
    if (lanEl && data.lanIp) {
      lanEl.textContent = `http://${data.lanIp}:${data.port || 3344}`;
    }

    if (data.dayN) serverDayN = data.dayN;
    if (data.dayNMinus1) serverDayNMinus1 = data.dayNMinus1;

    // Cập nhật label trong dropdown Phạm vi Ngày duyệt
    const dateScopeEl = document.getElementById('selectDateScope');
    if (dateScopeEl && serverDayN && serverDayNMinus1) {
      dateScopeEl.options[0].text = `⚡ Ngày N & N-1 (${serverDayN.slice(0, 5)} & ${serverDayNMinus1.slice(0, 5)})`;
      dateScopeEl.options[1].text = `Chỉ Ngày N - Hôm nay (${serverDayN})`;
      dateScopeEl.options[2].text = `Chỉ Ngày N-1 - Hôm qua (${serverDayNMinus1})`;
    }

    const badge = document.getElementById('connectionBadge');
    const text = document.getElementById('connectionText');
    if (data.connected && data.account) {
      badge.className = 'conn-badge conn-ok';
      text.textContent = `Đã kết nối (${data.username} · ${data.account.hoTen} · ${data.account.maDviQly})`;
      const sub = document.getElementById('unitSubtitle');
      if (sub) {
        sub.textContent = `Tổng công ty Điện lực miền Bắc · Mã đơn vị: ${data.account.maDviQly} · Cán bộ duyệt: ${data.account.hoTen} (${data.account.userName}) · Ngày N: ${serverDayN} | Ngày N-1: ${serverDayNMinus1}`;
      }
    } else {
      badge.className = 'conn-badge conn-err';
      text.textContent = data.lastError ? 'Lỗi đăng nhập Kho Nợ' : 'Chưa kết nối Kho Nợ';
    }

    if (data.autoPilot) {
      autoPilotState = data.autoPilot;
      renderAutoPilotUI();
    }
  } catch (err) {
    if (!silent) console.error('Lỗi tải trạng thái:', err);
  }
}

function renderAutoPilotUI() {
  const iconBox = document.getElementById('autopilotIconBox');
  const badge = document.getElementById('autopilotBadge');
  const desc = document.getElementById('autopilotDesc');
  const btn = document.getElementById('btnToggleAutoPilot');
  const scopeSel = document.getElementById('apScopeSelect');
  const dateScopeSel = document.getElementById('apDateScopeSelect');
  const intSel = document.getElementById('apIntervalSelect');

  if (scopeSel && autoPilotState.scope) scopeSel.value = autoPilotState.scope;
  if (dateScopeSel && autoPilotState.dateScope) dateScopeSel.value = autoPilotState.dateScope;
  if (intSel && autoPilotState.intervalMinutes) intSel.value = String(autoPilotState.intervalMinutes);

  if (autoPilotState.enabled) {
    iconBox.classList.add('active');
    badge.className = 'status-tag tag-on';
    badge.textContent = `ĐANG BẬT (MỖI ${autoPilotState.intervalMinutes} PHÚT)`;
    btn.className = 'btn-autopilot-toggle is-active';
    btn.innerHTML = `<i class="fa-solid fa-stop"></i><span>Tắt Robot Tự Động</span>`;

    let extraInfo = '';
    if (autoPilotState.lastRunSummary) {
      const s = autoPilotState.lastRunSummary;
      const timeStr = new Date(s.timestamp).toLocaleTimeString('vi-VN');
      if (s.error) {
        extraInfo = ` · Lần chạy cuối (${timeStr}): Lỗi ${s.error}`;
      } else {
        extraInfo = ` · Lần quét cuối (${timeStr}): Đã duyệt ${formatNumber(s.approvedInvoices)} HĐ (${formatMoney(s.approvedAmount)})`;
      }
    }
    desc.innerHTML = `Robot đang hoạt động ngầm: Tự động quét và tích duyệt <b>Ngày N &amp; N-1</b> mỗi <b>${autoPilotState.intervalMinutes} phút</b>${escapeHtml(extraInfo)}`;
  } else {
    iconBox.classList.remove('active');
    badge.className = 'status-tag tag-off';
    badge.textContent = 'ĐANG TẮT';
    btn.className = 'btn-autopilot-toggle';
    btn.innerHTML = `<i class="fa-solid fa-power-off"></i><span>Bật Duyệt Tự Động</span>`;
    desc.innerHTML =
      'Tự động quét <b>Ngày N &amp; Ngày N-1</b> ở cả 2 mục <b>Ngân hàng (NH)</b> &amp; <b>Tổ chức trung gian (TG)</b>, tự động tích chọn hóa đơn khớp tiền và đẩy về CMIS 4.0.';
  }
}

window.toggleAutoPilot = async function () {
  const newEnabled = !autoPilotState.enabled;
  const scope = document.getElementById('apScopeSelect').value;
  const dateScope = document.getElementById('apDateScopeSelect').value;
  const intervalMinutes = Number(document.getElementById('apIntervalSelect').value || 15);
  const thang = Number(document.getElementById('selectThang').value);
  const nam = Number(document.getElementById('selectNam').value);
  const gio = document.getElementById('selectGio').value;
  const onlyExactAmount = document.getElementById('chkOnlyExactAmount').checked;

  try {
    const res = await fetch('/api/autopilot', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        enabled: newEnabled,
        scope,
        dateScope,
        intervalMinutes,
        thang,
        nam,
        gio,
        onlyExactAmount,
        runImmediately: newEnabled
      })
    });
    const data = await res.json();
    if (data.autoPilot) {
      autoPilotState = data.autoPilot;
      renderAutoPilotUI();
      showToast(
        newEnabled
          ? `Đã BẬT Robot Tự Động Duyệt Nợ Ngày N & N-1 (Chu kỳ mỗi ${intervalMinutes} phút)!`
          : 'Đã TẮT Robot Tự Động Duyệt Nợ.',
        newEnabled ? 'success' : 'info'
      );
    }
  } catch (err) {
    showToast('Lỗi cấu hình Auto-Pilot: ' + err.message, 'error');
  }
};

function matchesDateScope(batch, dateScope) {
  if (dateScope === 'ONLY_N') return batch.isDayN || batch.ngayChamNo === serverDayN;
  if (dateScope === 'ONLY_N1') return batch.isDayNMinus1 || batch.ngayChamNo === serverDayNMinus1;
  if (dateScope === 'N_AND_N1') {
    return batch.isDayNOrNMinus1 || batch.ngayChamNo === serverDayN || batch.ngayChamNo === serverDayNMinus1;
  }
  return true;
}

window.onDateScopeChange = function () {
  const isDuyet = document.getElementById('selectIsDuyet').value;
  const dateScope = document.getElementById('selectDateScope').value;
  const onlyExact = document.getElementById('chkOnlyExactAmount').checked;

  // Khi đổi phạm vi Ngày (N & N-1 / Chỉ N / Chỉ N-1 / Cả tháng), tự động tích chọn đúng các lô thuộc phạm vi đó
  selectedBatchKeys.clear();
  if (String(isDuyet) === '0') {
    for (const b of allBatches) {
      if (matchesDateScope(b, dateScope) && (!onlyExact || b.isAmountMatched)) {
        selectedBatchKeys.add(b.batchKey);
      }
    }
  }

  renderCurrentTable();
  updateSelectedBatchCountLabel();
  updateDynamicScopeKPIs();
};

// Quét danh sách các lô thu hộ (Ngân hàng + TCTG)
window.fetchBatches = async function () {
  const thang = document.getElementById('selectThang').value;
  const nam = document.getElementById('selectNam').value;
  const isDuyet = document.getElementById('selectIsDuyet').value;
  const dateScope = document.getElementById('selectDateScope')?.value || 'N_AND_N1';
  const btn = document.getElementById('btnScanBatches');

  if (btn) {
    btn.disabled = true;
    btn.innerHTML = `<i class="fa-solid fa-spinner fa-spin"></i><span>Đang quét...</span>`;
  }

  try {
    const includePrev = dateScope === 'N_AND_N1' || dateScope === 'ONLY_N1' ? '1' : '0';
    const res = await fetch(
      `/api/batches?thang=${encodeURIComponent(thang)}&nam=${encodeURIComponent(nam)}&isDuyet=${encodeURIComponent(isDuyet)}&includePrev=${includePrev}`
    );
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Không tải được dữ liệu các lô thu hộ');
    }

    allBatches = data.allBatches || [];
    bankBatches = data.bankBatches || [];
    tctgBatches = data.tctgBatches || [];

    if (data.summary?.dayNStr) serverDayN = data.summary.dayNStr;
    if (data.summary?.dayNMinus1Str) serverDayNMinus1 = data.summary.dayNMinus1Str;

    // Tự động tích chọn các lô thuộc phạm vi Ngày đã chọn (mặc định là Ngày N & N-1)
    selectedBatchKeys.clear();
    if (String(isDuyet) === '0') {
      const onlyExact = document.getElementById('chkOnlyExactAmount').checked;
      for (const b of allBatches) {
        if (matchesDateScope(b, dateScope) && (!onlyExact || b.isAmountMatched)) {
          selectedBatchKeys.add(b.batchKey);
        }
      }
    }

    updateSummaryKPIs(data.summary);
    updateDynamicScopeKPIs();
    renderCurrentTable();
    updateSelectedBatchCountLabel();

    const syncEl = document.getElementById('lastSyncText');
    if (syncEl) {
      syncEl.innerHTML = `<i class="fa-solid fa-circle-check" style="color:#16a34a;"></i> Đồng bộ lúc ${new Date().toLocaleTimeString('vi-VN')} · Ngày N: <b>${serverDayN}</b> · Ngày N-1: <b>${serverDayNMinus1}</b>`;
    }
  } catch (err) {
    showToast('Lỗi tải danh sách thu hộ: ' + err.message, 'error');
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = `<i class="fa-solid fa-arrows-rotate"></i><span>Làm Mới</span>`;
    }
  }
};

function updateSummaryKPIs(s) {
  if (!s) return;
  const tonNAndN1Batches = s.tonNAndN1BatchCount !== undefined ? s.tonNAndN1BatchCount : s.nAndN1BatchCount;
  const tonNAndN1Kh = s.tonNAndN1CustomerCount !== undefined ? s.tonNAndN1CustomerCount : s.nAndN1CustomerCount;
  const tonNAndN1Amt = s.tonNAndN1TotalAmount !== undefined ? s.tonNAndN1TotalAmount : s.nAndN1TotalAmount;

  const tonAllBatches = s.tonAllMonthBatchCount !== undefined ? s.tonAllMonthBatchCount : s.totalBatchCount;
  const tonAllKh = s.tonAllMonthCustomerCount !== undefined ? s.tonAllMonthCustomerCount : s.totalCustomerCount;
  const tonOlderBatches = s.tonOlderDaysBatchCount || 0;
  const tonOlderKh = s.tonOlderDaysCustomerCount || 0;
  const partialBatches = s.partiallyApprovedBatchCount || 0;
  const partialKh = s.partiallyApprovedCustomerCount || 0;

  document.getElementById('kpiNAndN1Title').textContent = `TỒN NGÀY N (${(s.dayNStr || '').slice(0, 5)}) & N-1 (${(s.dayNMinus1Str || '').slice(0, 5)})`;
  document.getElementById('kpiNAndN1Batches').textContent = `${formatNumber(tonNAndN1Batches)} lô (${formatNumber(tonNAndN1Kh)} KH)`;
  document.getElementById('kpiNAndN1Breakdown').textContent = `Tiền tồn N & N-1: ${formatMoney(tonNAndN1Amt)}`;

  document.getElementById('kpiTotalBatches').textContent = `${formatNumber(tonAllBatches)} lô (${formatNumber(tonAllKh)} KH)`;
  document.getElementById('kpiBatchBreakdown').textContent =
    partialBatches > 0
      ? `⚠️ Có ${formatNumber(partialBatches)} lô duyệt dở còn sót (${formatNumber(partialKh)} KH)`
      : `Tồn ngày cũ: ${formatNumber(tonOlderBatches)} lô (${formatNumber(tonOlderKh)} KH)`;

  if (s.daDuyetAllMonthCustomerCount !== undefined) {
    document.getElementById('kpiApprovedHistoryCount').textContent = `${formatNumber(s.daDuyetAllMonthCustomerCount)} KH`;
    document.getElementById('kpiApprovedHistoryAmount').textContent = `Đã duyệt (${s.daDuyetAllMonthBatchCount} lô): ${formatMoney(s.daDuyetAllMonthTotalAmount)}`;
  }

  // Cập nhật Thanh Radar Nhận diện Tồn đọng
  const radarCard = document.getElementById('backlogRadarCard');
  const radarBadge = document.getElementById('backlogStatusBadge');
  const radarDesc = document.getElementById('backlogRadarDesc');
  const lblTonN1 = document.getElementById('lblTonNAndN1');
  const lblTonAll = document.getElementById('lblTonAllMonth');

  if (lblTonN1) lblTonN1.textContent = formatNumber(tonNAndN1Kh);
  if (lblTonAll) lblTonAll.textContent = formatNumber(tonAllKh);

  if (radarCard && radarBadge && radarDesc) {
    if (tonAllKh === 0) {
      radarCard.classList.add('all-clean');
      radarBadge.className = 'status-tag tag-on';
      radarBadge.textContent = 'ĐÃ DUYỆT SẠCH 100% (TỒN = 0 KH)';
      radarDesc.innerHTML = `Tuyệt vời! Toàn bộ các lô thu hộ Ngân hàng &amp; TCTG trong tháng <b>${Number(s.thang || 0)}/${Number(s.nam || 0)}</b> đã được duyệt sạch 100% (Đã duyệt: <b>${formatNumber(s.daDuyetAllMonthCustomerCount || 0)} KH</b> · Số lượng tồn còn lại: <b>0 KH</b>).`;
    } else {
      radarCard.classList.remove('all-clean');
      radarBadge.className = 'status-tag';
      radarBadge.style.background = '#fee2e2';
      radarBadge.style.color = '#b91c1c';
      radarBadge.textContent = `CÒN TỒN ${formatNumber(tonAllKh)} KH (${formatNumber(tonAllBatches)} LÔ CHƯA DUYỆT HẾT)`;

      const partialAlert =
        partialBatches > 0
          ? ` · <b style="color:#b45309;">⚠️ Có ${formatNumber(partialBatches)} lô đang duyệt dở còn sót ${formatNumber(partialKh)} KH</b>`
          : '';
      radarDesc.innerHTML =
        `Phát hiện tổng cộng <b style="color:#dc2626;">${formatNumber(tonAllKh)} KH (${formatMoney(s.tonAllMonthTotalAmount || 0)})</b> chưa duyệt trên Kho Nợ: ` +
        `Trong đó <b>Ngày N &amp; N-1</b> còn tồn <b>${formatNumber(tonNAndN1Kh)} KH (${formatNumber(tonNAndN1Batches)} lô)</b> · ` +
        `<b>Các ngày cũ trong tháng</b> còn sót <b>${formatNumber(tonOlderKh)} KH (${formatNumber(tonOlderBatches)} lô)</b>${partialAlert}. ` +
        `Bấm nút bên phải để hệ thống tự động quét lặp vét cạn cho đến khi <b>Tồn = 0</b>!`;
    }
  }
}

function updateDynamicScopeKPIs() {
  const dateScope = document.getElementById('selectDateScope')?.value || 'N_AND_N1';
  const scopedAll = allBatches.filter((b) => matchesDateScope(b, dateScope));
  const scopedBank = bankBatches.filter((b) => matchesDateScope(b, dateScope));
  const scopedTctg = tctgBatches.filter((b) => matchesDateScope(b, dateScope));

  const bankAmt = scopedBank.reduce((s, b) => s + b.tongTienNo, 0);
  const tctgAmt = scopedTctg.reduce((s, b) => s + b.tongTienNo, 0);
  const totAmt = bankAmt + tctgAmt;

  document.getElementById('kpiTotalAmount').textContent = formatMoney(totAmt);
  document.getElementById('kpiAmountBreakdown').textContent = `NH: ${formatMoney(bankAmt)} · TCTG: ${formatMoney(tctgAmt)}`;

  document.getElementById('tabCountAll').textContent = formatNumber(scopedAll.length);
  document.getElementById('tabCountBank').textContent = formatNumber(scopedBank.length);
  document.getElementById('tabCountTctg').textContent = formatNumber(scopedTctg.length);
}

window.switchTab = function (tabName) {
  currentTab = tabName;
  document.querySelectorAll('.tab-pill').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.tab === tabName);
  });

  const batchesContainer = document.getElementById('batchesTableContainer');
  const historyContainer = document.getElementById('historyTableContainer');

  if (tabName === 'HISTORY') {
    batchesContainer.style.display = 'none';
    historyContainer.style.display = 'block';
    loadHistory();
  } else {
    batchesContainer.style.display = 'block';
    historyContainer.style.display = 'none';
    renderCurrentTable();
  }
};

function getFilteredBatches() {
  const dateScope = document.getElementById('selectDateScope')?.value || 'N_AND_N1';
  let list = allBatches;
  if (currentTab === 'BANK') list = bankBatches;
  if (currentTab === 'TCTG') list = tctgBatches;

  list = list.filter((b) => matchesDateScope(b, dateScope));

  const q = (document.getElementById('quickSearchInput')?.value || '').trim().toLowerCase();
  if (!q) return list;

  return list.filter((b) => {
    return (
      b.tenNganHang.toLowerCase().includes(q) ||
      b.bankId.toLowerCase().includes(q) ||
      b.ngayChamNo.toLowerCase().includes(q) ||
      b.categoryLabel.toLowerCase().includes(q)
    );
  });
}

window.renderCurrentTable = function () {
  if (currentTab === 'HISTORY') {
    renderHistoryTable();
    return;
  }

  const tbody = document.getElementById('batchesTableBody');
  const filtered = getFilteredBatches();
  const isDuyet = document.getElementById('selectIsDuyet').value;

  if (filtered.length === 0) {
    tbody.innerHTML = `<tr><td colspan="14" class="empty-cell">🎉 Không còn lô thu hộ nào tồn đọng trong phạm vi Ngày đã chọn! (Hãy đổi "Phạm vi Ngày duyệt" sang "Tất cả các ngày trong tháng" nếu muốn kiểm tra hoặc vét tồn các ngày cũ hơn).</td></tr>`;
    return;
  }

  let html = '';
  filtered.forEach((b, idx) => {
    const isChecked = selectedBatchKeys.has(b.batchKey);
    const catClass = b.category === 'BANK' ? 'cat-bank' : 'cat-tctg';
    const catIcon = b.category === 'BANK' ? 'fa-building-columns' : 'fa-wallet';
    const matchBadge = b.isAmountMatched
      ? `<span class="badge-match match-ok"><i class="fa-solid fa-check"></i> Khớp 100%</span>`
      : `<span class="badge-match match-err"><i class="fa-solid fa-triangle-exclamation"></i> Lệch ${formatMoney(b.chenhLech)}</span>`;

    let dayBadge = '';
    if (b.isDayN || b.ngayChamNo === serverDayN) {
      dayBadge = `<span class="badge-match match-ok" style="margin-left:6px;">Ngày N</span>`;
    } else if (b.isDayNMinus1 || b.ngayChamNo === serverDayNMinus1) {
      dayBadge = `<span class="badge-match" style="margin-left:6px;background:#fef3c7;color:#b45309;">Ngày N-1</span>`;
    }

    const soKhTon = b.soKhTon !== undefined ? b.soKhTon : String(isDuyet) === '0' ? b.tongSoKh : 0;
    const soKhDaDuyet = b.soKhDaDuyet !== undefined ? b.soKhDaDuyet : String(isDuyet) === '1' ? b.tongSoKh : 0;
    const tongPhatSinh = b.tongSoKhPhatSinh || soKhTon + soKhDaDuyet;
    const pctDone = b.tyLeHoanThanh !== undefined ? b.tyLeHoanThanh : tongPhatSinh > 0 ? Math.round((soKhDaDuyet / tongPhatSinh) * 100) : 0;
    const isPartial = b.isPartiallyApproved || (soKhTon > 0 && soKhDaDuyet > 0);

    let tonStatusBadge = '';
    if (soKhTon === 0) {
      tonStatusBadge = `<span class="ton-badge-clean"><i class="fa-solid fa-check-double"></i> HẾT TỒN (0 KH)</span>`;
    } else if (isPartial) {
      tonStatusBadge = `<span class="ton-badge-partial"><i class="fa-solid fa-triangle-exclamation"></i> CÒN SÓT ${formatNumber(soKhTon)} KH</span>`;
    } else {
      tonStatusBadge = `<span class="ton-badge-remain">CÒN TỒN: ${formatNumber(soKhTon)} KH</span>`;
    }

    const tonProgressHtml = `
      <div class="ton-box">
        <div class="ton-top-line">
          ${tonStatusBadge}
          <strong style="color:#0f172a;">${pctDone}%</strong>
        </div>
        <div class="ton-mini-track">
          <div class="ton-mini-fill" style="width:${pctDone}%;"></div>
        </div>
        <div class="ton-sub-line">
          <span>Đã duyệt: <b>${formatNumber(soKhDaDuyet)}</b></span>
          <span>Tổng: <b>${formatNumber(tongPhatSinh)} KH</b></span>
        </div>
      </div>
    `;

    const rowClass = !b.isAmountMatched ? 'row-mismatch' : isPartial && String(isDuyet) === '0' ? 'row-partial' : '';

    html += `
      <tr class="${rowClass}">
        <td class="text-center">
          <input
            type="checkbox"
            ${isChecked ? 'checked' : ''}
            onchange="toggleBatchSelection('${escapeHtml(b.batchKey)}', this.checked)"
          />
        </td>
        <td class="text-center">${idx + 1}</td>
        <td>
          <span class="badge-cat ${catClass}">
            <i class="fa-solid ${catIcon}"></i>
            ${escapeHtml(b.categoryLabel)} (${escapeHtml(b.loaiToChuc)})
          </span>
        </td>
        <td class="text-center font-mono font-bold">${escapeHtml(b.bankId)}</td>
        <td class="font-bold">${escapeHtml(b.tenNganHang)}</td>
        <td class="text-center font-mono">${escapeHtml(b.ngayChamNo)}${dayBadge}</td>
        <td class="text-right font-bold">${formatNumber(b.tongSoKh)}</td>
        <td>${tonProgressHtml}</td>
        <td class="text-right">${formatMoney(b.tienPsinh)}</td>
        <td class="text-right">${formatMoney(b.thuePsinh)}</td>
        <td class="text-right font-bold">${formatMoney(b.tongTienNo)}</td>
        <td class="text-right font-bold" style="color: #15803d;">${formatMoney(b.tongTienNhan)}</td>
        <td class="text-center">${matchBadge}</td>
        <td class="text-center">
          <div class="row-actions">
            <button class="btn-row-view" onclick="openBatchInvoicesModal('${escapeHtml(b.batchKey)}')">
              <i class="fa-regular fa-eye"></i> Xem &amp; Tích HĐ
            </button>
            ${
              String(isDuyet) === '0' || soKhTon > 0
                ? `<button class="btn-row-approve" onclick="approveSingleBatchDirect('${escapeHtml(b.batchKey)}')">
                     <i class="fa-solid fa-bolt"></i> ${isPartial ? 'Vét Nốt Tồn' : 'Duyệt Ngay'}
                   </button>`
                : ''
            }
          </div>
        </td>
      </tr>
    `;
  });

  tbody.innerHTML = html;
};

window.toggleBatchSelection = function (batchKey, checked) {
  if (checked) {
    selectedBatchKeys.add(batchKey);
  } else {
    selectedBatchKeys.delete(batchKey);
  }
  updateSelectedBatchCountLabel();
};

window.selectAllVisibleBatches = function (checked) {
  const visible = getFilteredBatches();
  for (const b of visible) {
    if (checked) {
      selectedBatchKeys.add(b.batchKey);
    } else {
      selectedBatchKeys.delete(b.batchKey);
    }
  }
  const hdr = document.getElementById('chkSelectAllHeader');
  if (hdr) hdr.checked = checked;
  updateSelectedBatchCountLabel();
  renderCurrentTable();
};

function updateSelectedBatchCountLabel() {
  const lbl = document.getElementById('selectedBatchCountLabel');
  if (lbl) lbl.textContent = String(selectedBatchKeys.size);
}

// ============================================================================
// CHẾ ĐỘ 1: XEM CHI TIẾT & TÍCH CHỌN HÓA ĐƠN CỦA 1 LÔ (MODAL)
// ============================================================================
window.openBatchInvoicesModal = async function (batchKey) {
  const batch = allBatches.find((b) => b.batchKey === batchKey);
  if (!batch) return;

  activeModalBatch = batch;
  modalInvoices = [];
  modalCheckedIds.clear();

  const modal = document.getElementById('invoiceModal');
  const title = document.getElementById('modalBatchTitle');
  const sub = document.getElementById('modalBatchSubtitle');
  const tbody = document.getElementById('modalInvoiceTableBody');
  const isDuyet = document.getElementById('selectIsDuyet').value;
  const gio = document.getElementById('selectGio').value;

  title.innerHTML = `<i class="fa-solid fa-file-invoice-dollar"></i> Chi Tiết Hóa Đơn: ${escapeHtml(batch.tenNganHang)} (${escapeHtml(batch.bankId)})`;
  sub.textContent = `Phân mục: ${batch.categoryLabel} (loaiToChuc = "${batch.loaiToChuc}") · Ngày chấm nợ: ${batch.ngayChamNo} ${gio} · Số lượng báo cáo: ${formatNumber(batch.tongSoKh)} KH`;
  tbody.innerHTML = `<tr><td colspan="13" class="empty-cell"><i class="fa-solid fa-spinner fa-spin"></i> Đang tải danh sách hóa đơn từ Kho Nợ EVNNPC...</td></tr>`;
  modal.style.display = 'flex';

  const approveBtn = document.getElementById('btnConfirmModalApprove');
  if (approveBtn) {
    approveBtn.style.display = String(isDuyet) === '0' ? 'inline-flex' : 'none';
  }

  try {
    const url =
      `/api/invoices?maDviQly=${encodeURIComponent(batch.maDviqly)}` +
      `&date=${encodeURIComponent(batch.ngayChamNo)}` +
      `&gio=${encodeURIComponent(gio)}` +
      `&bankId=${encodeURIComponent(batch.bankId)}` +
      `&category=${encodeURIComponent(batch.category)}` +
      `&type=${encodeURIComponent(isDuyet)}`;

    const res = await fetch(url);
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Lỗi tải danh sách hóa đơn chi tiết');
    }

    modalInvoices = data.invoices || [];
    const onlyExact = document.getElementById('chkOnlyExactAmount').checked;

    for (const inv of modalInvoices) {
      if (!onlyExact || inv._isEligibleForAutoApprove) {
        modalCheckedIds.add(String(inv.idHoaDon));
      }
    }

    document.getElementById('modalTotalCount').textContent = formatNumber(data.totalCount);
    document.getElementById('modalMatchedCount').textContent = formatNumber(data.matchedCount);
    document.getElementById('modalMismatchCount').textContent = formatNumber(data.mismatchCount);

    renderModalInvoices();
  } catch (err) {
    tbody.innerHTML = `<tr><td colspan="13" class="empty-cell" style="color:#dc2626;">Lỗi: ${escapeHtml(err.message)}</td></tr>`;
  }
};

window.closeInvoiceModal = function () {
  document.getElementById('invoiceModal').style.display = 'none';
  activeModalBatch = null;
};

function updateModalCheckedStats() {
  let count = 0;
  let sum = 0;
  for (const inv of modalInvoices) {
    if (modalCheckedIds.has(String(inv.idHoaDon))) {
      count++;
      sum += Number(inv.tongTien || 0);
    }
  }
  document.getElementById('modalCheckedCount').textContent = formatNumber(count);
  document.getElementById('modalCheckedAmount').textContent = formatMoney(sum);
  const btnCnt = document.getElementById('btnModalCheckedCount');
  if (btnCnt) btnCnt.textContent = formatNumber(count);
}

window.renderModalInvoices = function () {
  const tbody = document.getElementById('modalInvoiceTableBody');
  const q = (document.getElementById('modalInvoiceSearch')?.value || '').trim().toLowerCase();

  const filtered = !q
    ? modalInvoices
    : modalInvoices.filter((inv) => {
        return (
          String(inv.maKh || '').toLowerCase().includes(q) ||
          String(inv.tenKh || '').toLowerCase().includes(q) ||
          String(inv.idHoaDon || '').toLowerCase().includes(q) ||
          String(inv.masoGcs || '').toLowerCase().includes(q) ||
          String(inv.maGd || '').toLowerCase().includes(q) ||
          String(inv.tenThuNgan || '').toLowerCase().includes(q)
        );
      });

  updateModalCheckedStats();

  if (filtered.length === 0) {
    tbody.innerHTML = `<tr><td colspan="13" class="empty-cell">Không tìm thấy hóa đơn nào.</td></tr>`;
    return;
  }

  let html = '';
  filtered.forEach((inv, idx) => {
    const idStr = String(inv.idHoaDon);
    const checked = modalCheckedIds.has(idStr);
    const rowClass = !inv._isAmountMatched ? 'row-mismatch' : '';

    html += `
      <tr class="${rowClass}">
        <td class="text-center">
          <input
            type="checkbox"
            ${checked ? 'checked' : ''}
            onchange="toggleSingleModalInvoice('${escapeHtml(idStr)}', this.checked)"
          />
        </td>
        <td class="text-center">${idx + 1}</td>
        <td class="font-mono font-bold">${escapeHtml(inv.maKh)}</td>
        <td class="font-bold">${escapeHtml(inv.tenKh)}</td>
        <td class="font-mono">${escapeHtml(inv.idHoaDon)}</td>
        <td class="text-center">K${escapeHtml(inv.ky)} - T${escapeHtml(inv.thang)}/${escapeHtml(inv.nam)}</td>
        <td class="text-center font-mono">${escapeHtml(inv.masoGcs)}</td>
        <td class="text-right font-bold">${formatMoney(inv.tongTien)}</td>
        <td class="text-right font-bold" style="color:${inv._isAmountMatched ? '#15803d' : '#dc2626'};">${formatMoney(inv.tienNop)}</td>
        <td class="text-center font-mono">${escapeHtml(inv.ngayCham)}</td>
        <td>${escapeHtml(inv.tenThuNgan || inv.maThuNgan || '')}</td>
        <td class="font-mono">${escapeHtml(inv.maGd || '')}</td>
        <td>${escapeHtml(inv.diaChi || '')}</td>
      </tr>
    `;
  });

  tbody.innerHTML = html;
};

window.toggleSingleModalInvoice = function (idHoaDon, checked) {
  if (checked) {
    modalCheckedIds.add(String(idHoaDon));
  } else {
    modalCheckedIds.delete(String(idHoaDon));
  }
  updateModalCheckedStats();
};

window.toggleAllModalInvoices = function (checked) {
  const onlyExact = document.getElementById('chkOnlyExactAmount').checked;
  if (!checked) {
    modalCheckedIds.clear();
  } else {
    for (const inv of modalInvoices) {
      if (!onlyExact || inv._isEligibleForAutoApprove) {
        modalCheckedIds.add(String(inv.idHoaDon));
      }
    }
  }
  const hdr = document.getElementById('chkModalAll');
  if (hdr) hdr.checked = checked;
  renderModalInvoices();
};

// Gửi duyệt các hóa đơn đã tích trong Modal
window.submitModalApprovedInvoices = async function () {
  if (!activeModalBatch) return;
  const selectedInvs = modalInvoices.filter((inv) => modalCheckedIds.has(String(inv.idHoaDon)));
  if (selectedInvs.length === 0) {
    showToast('Vui lòng tích chọn ít nhất 1 hóa đơn để duyệt!', 'error');
    return;
  }

  const totalMoney = selectedInvs.reduce((s, i) => s + Number(i.tongTien || 0), 0);
  const confirmOk = confirm(
    `XÁC NHẬN DUYỆT NỢ ĐẨY VỀ CMIS 4.0:\n\n` +
      `- Đối tác: ${activeModalBatch.tenNganHang} (${activeModalBatch.bankId})\n` +
      `- Phân mục: ${activeModalBatch.categoryLabel} (loaiToChuc = "${activeModalBatch.loaiToChuc}")\n` +
      `- Ngày chấm nợ: ${activeModalBatch.ngayChamNo}\n` +
      `- Số hóa đơn đã tích: ${formatNumber(selectedInvs.length)} HĐ\n` +
      `- Tổng số tiền: ${formatMoney(totalMoney)}\n\n` +
      `Bạn có chắc chắn muốn thực hiện duyệt nợ ngay không?`
  );
  if (!confirmOk) return;

  const btn = document.getElementById('btnConfirmModalApprove');
  btn.disabled = true;
  btn.innerHTML = `<i class="fa-solid fa-spinner fa-spin"></i><span>Đang chia gói 250 HĐ và đẩy sang CMIS 4.0...</span>`;

  try {
    const onlyExactAmount = document.getElementById('chkOnlyExactAmount').checked;
    const res = await fetch('/api/approve-invoices', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        invoices: selectedInvs,
        bankId: activeModalBatch.bankId,
        category: activeModalBatch.category,
        tenNganHang: activeModalBatch.tenNganHang,
        ngayChamNo: activeModalBatch.ngayChamNo,
        onlyExactAmount
      })
    });

    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Lỗi khi gửi duyệt lên CMIS');
    }

    if (data.errorCount === 0 && data.approvedCount > 0) {
      showToast(
        `Duyệt nợ thành công 100%: Đã duyệt ${formatNumber(data.approvedCount)} HĐ (${formatMoney(data.approvedAmount)}) của ${activeModalBatch.tenNganHang}!`,
        'success'
      );
    } else if (data.approvedCount > 0) {
      showToast(
        `Đã duyệt ${formatNumber(data.approvedCount)} HĐ thành công, có ${formatNumber(data.errorCount)} HĐ báo lỗi từ CMIS. Xem tab Nhật ký để biết chi tiết.`,
        'info'
      );
    } else {
      showToast(`CMIS từ chối duyệt (${data.errorCount} lỗi). Kiểm tra tab Nhật ký đã duyệt.`, 'error');
    }

    closeInvoiceModal();
    await fetchBatches();
    await loadHistory();
  } catch (err) {
    showToast('Lỗi duyệt nợ: ' + err.message, 'error');
  } finally {
    btn.disabled = false;
    btn.innerHTML = `<i class="fa-solid fa-paper-plane"></i><span>Duyệt Ngay Các Hóa Đơn Đã Tích Đẩy Về CMIS</span>`;
  }
};

// ============================================================================
// CHẾ ĐỘ 2: DUYỆT NHANH 1 LÔ TRỰC TIẾP TRÊN DÒNG & DUYỆT HÀNG LOẠT NHIỀU LÔ
// ============================================================================
window.approveSingleBatchDirect = async function (batchKey) {
  const batch = allBatches.find((b) => b.batchKey === batchKey);
  if (!batch) return;

  const confirmOk = confirm(
    `TỰ ĐỘNG TÍCH & DUYỆT NGAY LÔ NÀY:\n\n` +
      `- Đối tác: ${batch.tenNganHang} (${batch.bankId})\n` +
      `- Phân mục: ${batch.categoryLabel} (${batch.loaiToChuc})\n` +
      `- Ngày chấm nợ: ${batch.ngayChamNo}\n` +
      `- Số lượng khách hàng: ${formatNumber(batch.tongSoKh)} KH\n` +
      `- Tổng tiền nợ: ${formatMoney(batch.tongTienNo)}\n\n` +
      `Hệ thống sẽ tự động tải toàn bộ hóa đơn, chia gói 250 HĐ/lần và gửi duyệt lên CMIS 4.0. Tiếp tục?`
  );
  if (!confirmOk) return;

  await executeBatchListApproval([batch]);
};

window.approveSelectedBatches = async function () {
  const isDuyet = document.getElementById('selectIsDuyet').value;
  if (String(isDuyet) !== '0') {
    showToast('Bạn đang xem danh sách "Đã duyệt". Hãy chuyển sang "Chưa duyệt" để thực hiện duyệt nợ!', 'error');
    return;
  }

  const chosen = allBatches.filter((b) => selectedBatchKeys.has(b.batchKey));
  if (chosen.length === 0) {
    showToast('Vui lòng tích chọn ít nhất 1 lô thu hộ trong bảng để duyệt tự động!', 'error');
    return;
  }

  const totalKh = chosen.reduce((s, b) => s + b.tongSoKh, 0);
  const totalMoney = chosen.reduce((s, b) => s + b.tongTienNo, 0);
  const bankCnt = chosen.filter((b) => b.category === 'BANK').length;
  const tctgCnt = chosen.filter((b) => b.category === 'TCTG').length;

  const confirmOk = confirm(
    `XÁC NHẬN TỰ ĐỘNG TÍCH & DUYỆT HÀNG LOẠT (${chosen.length} LÔ THU HỘ):\n\n` +
      `- Bao gồm: ${bankCnt} lô Ngân hàng (NH) + ${tctgCnt} lô Tổ chức trung gian (TG)\n` +
      `- Tổng số khách hàng / hóa đơn: ${formatNumber(totalKh)} KH\n` +
      `- Tổng số tiền thu hộ: ${formatMoney(totalMoney)}\n\n` +
      `Hệ thống sẽ tự động tải hóa đơn từng lô, chia gói 250 HĐ/lần gửi và đẩy duyệt về CMIS 4.0. Bắt đầu ngay?`
  );
  if (!confirmOk) return;

  await executeBatchListApproval(chosen);
};

// Chế độ Vét Cạn Toàn Bộ Tồn Đọng (Tự động quét lặp nhiều vòng cho đến khi Tồn = 0)
window.drainBacklogUntilZero = async function (targetDateScope = 'ALL_MONTH') {
  const isDuyetEl = document.getElementById('selectIsDuyet');
  const dateScopeEl = document.getElementById('selectDateScope');
  if (isDuyetEl) isDuyetEl.value = '0';
  if (dateScopeEl) dateScopeEl.value = targetDateScope;

  await fetchBatches();

  const onlyExact = document.getElementById('chkOnlyExactAmount').checked;
  const scopedBatches = allBatches.filter(
    (b) => matchesDateScope(b, targetDateScope) && (!onlyExact || b.isAmountMatched) && (b.soKhTon || b.tongSoKh) > 0
  );

  if (scopedBatches.length === 0) {
    showToast(
      targetDateScope === 'N_AND_N1'
        ? 'Tuyệt vời! Ngày N & N-1 hiện đã hết sạch tồn (0 KH chờ duyệt).'
        : 'Tuyệt vời! Toàn bộ các ngày trong tháng hiện đã hết sạch tồn (0 KH chờ duyệt).',
      'success'
    );
    return;
  }

  const totalKh = scopedBatches.reduce((s, b) => s + (b.soKhTon || b.tongSoKh), 0);
  const totalMoney = scopedBatches.reduce((s, b) => s + (b.tienNoTon || b.tongTienNo), 0);
  const scopeLabel =
    targetDateScope === 'N_AND_N1' ? `Ngày N (${serverDayN}) & N-1 (${serverDayNMinus1})` : 'Toàn bộ các ngày trong tháng';

  const confirmOk = confirm(
    `CHẾ ĐỘ DUYỆT VÉT CẠN HẾT SẠCH TỒN ĐỌNG (${scopeLabel}):\n\n` +
      `- Phát hiện còn tồn: ${scopedBatches.length} lô thu hộ chưa duyệt hết\n` +
      `- Tổng số lượng tồn còn lại: ${formatNumber(totalKh)} KH\n` +
      `- Tổng tiền tồn còn lại: ${formatMoney(totalMoney)}\n\n` +
      `Hệ thống sẽ tự động duyệt từng lô, sau đó TỰ ĐỘNG QUÉT KIỂM TRA LẠI KHO NỢ và duyệt bù liên tục cho đến khi số lượng tồn về 0. Bắt đầu ngay?`
  );
  if (!confirmOk) return;

  await executeBatchListApproval(scopedBatches, true, targetDateScope);
};

async function executeBatchListApproval(batchesToRun, autoVerifySweep = true, verifyDateScope = null) {
  const banner = document.getElementById('progressBanner');
  const titleEl = document.getElementById('progressTitleText');
  const stepEl = document.getElementById('progressStepText');
  const fillEl = document.getElementById('progressBarFill');
  const detailEl = document.getElementById('progressDetailText');
  const btnBatch = document.getElementById('btnBatchApproveSelected');

  const gio = document.getElementById('selectGio').value;
  const thang = document.getElementById('selectThang').value;
  const nam = document.getElementById('selectNam').value;
  const onlyExactAmount = document.getElementById('chkOnlyExactAmount').checked;

  banner.style.display = 'block';
  if (btnBatch) btnBatch.disabled = true;

  let grandApproved = 0;
  let grandAmount = 0;
  let grandErrors = 0;

  // Bộ đếm cập nhật tiến trình gói 250 HĐ theo thời gian thực từ server
  const pollTimer = setInterval(async () => {
    try {
      const pRes = await fetch('/api/job-progress');
      const p = await pRes.json();
      if (p && p.active) {
        detailEl.textContent = `Đang gửi gói ${p.currentChunkIndex}/${p.totalChunksInBatch} của ${p.currentBatchName} (${p.currentBatchDate}) · Đã duyệt xong ${formatNumber(p.approvedInCurrentBatch)} / ${formatNumber(p.totalInvoicesInCurrentBatch)} HĐ...`;
      }
    } catch {}
  }, 1200);

  try {
    // Vòng 1: Duyệt từng lô trong danh sách đã chọn (bật drainUntilZero=true để tự vét sạch từng lô)
    for (let i = 0; i < batchesToRun.length; i++) {
      const b = batchesToRun[i];
      const pct = Math.round((i / batchesToRun.length) * 100);
      fillEl.style.width = `${pct}%`;
      stepEl.textContent = `Lô ${i + 1} / ${batchesToRun.length}`;
      titleEl.textContent = `Đang tự động tích & vét tồn lô [${b.categoryLabel}] ${b.tenNganHang} - Ngày ${b.ngayChamNo} (Tồn: ${formatNumber(b.soKhTon || b.tongSoKh)} KH)...`;
      detailEl.textContent = `Đang tải ${formatNumber(b.soKhTon || b.tongSoKh)} hóa đơn tồn từ Kho Nợ và chia gói 250 HĐ đẩy sang CMIS 4.0...`;

      try {
        const res = await fetch('/api/approve-batches', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            batches: [b],
            thang,
            nam,
            gio,
            onlyExactAmount,
            drainUntilZero: true
          })
        });
        const data = await res.json();
        if (res.ok && !data.error) {
          grandApproved += data.grandTotalApprovedInvoices || 0;
          grandAmount += data.grandTotalApprovedAmount || 0;
          grandErrors += data.grandTotalErrors || 0;
        } else {
          grandErrors++;
        }
      } catch (err) {
        grandErrors++;
      }
    }

    // Vòng 2 (Tự động kiểm tra lại Kho Nợ xem có lô nào vừa phát sinh thêm hoặc còn sót không):
    if (autoVerifySweep) {
      const checkScope = verifyDateScope || document.getElementById('selectDateScope')?.value || 'N_AND_N1';
      titleEl.textContent = `Đang quét đối chiếu lại Kho Nợ EVNNPC để kiểm tra số lượng tồn còn sót...`;
      detailEl.textContent = `Kiểm tra chéo isDuyet=0 trên Kho Nợ...`;

      const sweepRes = await fetch('/api/approve-batches', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          batches: null,
          thang,
          nam,
          gio,
          scope: 'ALL',
          dateScope: checkScope,
          onlyExactAmount,
          drainUntilZero: true,
          triggerSource: 'BATCH_AUTO'
        })
      });
      const sweepData = await sweepRes.json();
      if (sweepRes.ok && !sweepData.error) {
        grandApproved += sweepData.grandTotalApprovedInvoices || 0;
        grandAmount += sweepData.grandTotalApprovedAmount || 0;
      }
    }
  } finally {
    clearInterval(pollTimer);
  }

  if (btnBatch) btnBatch.disabled = false;
  await fetchBatches();
  await loadHistory();

  const remainingInScope = allBatches.filter((b) =>
    matchesDateScope(b, verifyDateScope || document.getElementById('selectDateScope')?.value || 'N_AND_N1')
  );
  const remKhCount = remainingInScope.reduce((s, b) => s + (b.soKhTon || b.tongSoKh), 0);

  fillEl.style.width = '100%';
  stepEl.textContent = `Hoàn tất 100% (Tồn còn lại: ${formatNumber(remKhCount)} KH)`;
  titleEl.textContent =
    remKhCount === 0
      ? `🎉 Đã duyệt sạch 100%! Số lượng tồn còn lại trong phạm vi đã chọn = 0 KH!`
      : `Hoàn tất duyệt vét cạn! Đã duyệt ${formatNumber(grandApproved)} HĐ (Còn tồn: ${formatNumber(remKhCount)} KH).`;
  detailEl.textContent = `Tổng đã duyệt trong đợt này: ${formatNumber(grandApproved)} hóa đơn (${formatMoney(grandAmount)}) · Số lượng tồn còn lại: ${formatNumber(remKhCount)} KH`;

  showToast(
    remKhCount === 0
      ? `Đã duyệt vét cạn sạch 100% (${formatNumber(grandApproved)} HĐ · ${formatMoney(grandAmount)}) — Tồn còn lại = 0 KH!`
      : `Đã duyệt thành công ${formatNumber(grandApproved)} HĐ (${formatMoney(grandAmount)}). Tồn còn lại: ${formatNumber(remKhCount)} KH.`,
    remKhCount === 0 ? 'success' : 'info'
  );

  setTimeout(() => {
    banner.style.display = 'none';
  }, 8000);
}

// ============================================================================
// LỊCH SỬ DUYỆT NỢ (AUDIT LOG) & XUẤT EXCEL
// ============================================================================
async function loadHistory(silent = false) {
  try {
    const res = await fetch('/api/history');
    const data = await res.json();
    approvalHistory = data.history || [];

    const totalApprovedInvs = approvalHistory.reduce((s, h) => s + Number(h.approvedCount || 0), 0);
    const totalApprovedAmt = approvalHistory.reduce((s, h) => s + Number(h.approvedAmount || 0), 0);

    document.getElementById('kpiApprovedHistoryCount').textContent = `${formatNumber(totalApprovedInvs)} HĐ`;
    document.getElementById('kpiApprovedHistoryAmount').textContent = `Tổng đã duyệt: ${formatMoney(totalApprovedAmt)}`;
    document.getElementById('tabCountHistory').textContent = formatNumber(approvalHistory.length);

    if (currentTab === 'HISTORY') {
      renderHistoryTable();
    }
  } catch (err) {
    if (!silent) console.error('Lỗi tải lịch sử:', err);
  }
}

function renderHistoryTable() {
  const tbody = document.getElementById('historyTableBody');
  if (!approvalHistory || approvalHistory.length === 0) {
    tbody.innerHTML = `<tr><td colspan="11" class="empty-cell">Chưa có lịch sử duyệt nợ nào.</td></tr>`;
    return;
  }

  let html = '';
  approvalHistory.forEach((h, idx) => {
    const timeStr = new Date(h.timestamp).toLocaleString('vi-VN');
    const modeLabel =
      h.triggerSource === 'AUTOPILOT'
        ? '<span class="badge-cat cat-tctg"><i class="fa-solid fa-robot"></i> Auto-Pilot</span>'
        : h.triggerSource === 'BATCH_AUTO'
        ? '<span class="badge-cat cat-bank"><i class="fa-solid fa-bolt"></i> Hàng loạt</span>'
        : '<span class="badge-cat cat-bank">Thủ công</span>';

    const errText =
      h.errorCount > 0 && Array.isArray(h.cmisErrors) && h.cmisErrors.length > 0
        ? h.cmisErrors.map((e) => `HĐ ${escapeHtml(e.idHoaDon)}: ${escapeHtml(e.err)}`).join(' | ')
        : '<span style="color:#15803d;font-weight:600;"><i class="fa-solid fa-circle-check"></i> Đồng bộ CMIS 4.0 thành công 100%</span>';

    html += `
      <tr>
        <td class="text-center">${idx + 1}</td>
        <td class="font-mono">${escapeHtml(timeStr)}</td>
        <td class="text-center">${modeLabel}</td>
        <td><span class="badge-cat ${h.category === 'BANK' ? 'cat-bank' : 'cat-tctg'}">${escapeHtml(h.categoryLabel)} (${escapeHtml(h.loaiToChuc)})</span></td>
        <td class="font-bold">${escapeHtml(h.tenNganHang)} (${escapeHtml(h.bankId)})</td>
        <td class="text-center font-mono">${escapeHtml(h.ngayChamNo)}</td>
        <td class="text-right">${formatNumber(h.totalInput)}</td>
        <td class="text-right font-bold" style="color:#15803d;">${formatNumber(h.approvedCount)}</td>
        <td class="text-right font-bold" style="color:${h.errorCount > 0 ? '#dc2626' : '#64748b'};">${formatNumber(h.errorCount)}</td>
        <td class="text-right font-bold">${formatMoney(h.approvedAmount)}</td>
        <td style="font-size:12px;">${errText}</td>
      </tr>
    `;
  });

  tbody.innerHTML = html;
}

window.exportBatchesToExcel = function () {
  if (typeof XLSX === 'undefined') {
    showToast('Thư viện xuất Excel chưa sẵn sàng.', 'error');
    return;
  }
  const list = getFilteredBatches();
  if (list.length === 0) {
    showToast('Không có dữ liệu để xuất Excel.', 'error');
    return;
  }

  const rows = list.map((b, i) => ({
    STT: i + 1,
    'Phân Mục Thu Hộ': b.categoryLabel,
    'Mã Loại Tổ Chức': b.loaiToChuc,
    'Mã Đối Tác (BankId)': b.bankId,
    'Tên Ngân Hàng / TCTG': b.tenNganHang,
    'Ngày Chấm Nợ': b.ngayChamNo,
    'Phân Loại Ngày': b.dayTag || '',
    'Số Lượng KH': b.tongSoKh,
    'Tiền Phát Sinh': b.tienPsinh,
    'Thuế GTGT': b.thuePsinh,
    'Tổng Tiền Nợ': b.tongTienNo,
    'Tổng Tiền Nhận': b.tongTienNhan,
    'Chênh Lệch': b.chenhLech
  }));

  const ws = XLSX.utils.json_to_sheet(rows);
  const wb = XLSX.utils.book_new();
  XLSX.utils.book_append_sheet(wb, ws, 'Danh_Sach_Lo_Thu_Ho');
  const thang = document.getElementById('selectThang').value;
  const nam = document.getElementById('selectNam').value;
  XLSX.writeFile(wb, `Tong_Hop_Thu_Ho_PA23PT_T${thang}_${nam}.xlsx`);
};

window.exportModalInvoicesExcel = function () {
  if (typeof XLSX === 'undefined' || !activeModalBatch || modalInvoices.length === 0) {
    showToast('Không có dữ liệu hóa đơn để xuất Excel.', 'error');
    return;
  }

  const rows = modalInvoices.map((inv, i) => ({
    STT: i + 1,
    'Mã Khách Hàng': inv.maKh,
    'Tên Khách Hàng': inv.tenKh,
    'ID Hóa Đơn': inv.idHoaDon,
    Kỳ: inv.ky,
    Tháng: inv.thang,
    Năm: inv.nam,
    'Mã Sổ GCS': inv.masoGcs,
    'Tiền Phát Sinh': Number(inv.tienPSinh || 0),
    'Thuế GTGT': Number(inv.thuePSinh || 0),
    'Tổng Tiền': Number(inv.tongTien || 0),
    'Tiền Nộp': Number(inv.tienNop || 0),
    'Ngày Chấm Nợ': inv.ngayCham,
    'Thu Ngân / Xã': inv.tenThuNgan,
    'Mã Giao Dịch': inv.maGd,
    'Địa Chỉ': inv.diaChi
  }));

  const ws = XLSX.utils.json_to_sheet(rows);
  const wb = XLSX.utils.book_new();
  XLSX.utils.book_append_sheet(wb, ws, 'Chi_Tiet_Hoa_Don');
  XLSX.writeFile(wb, `HoaDon_${activeModalBatch.bankId}_${activeModalBatch.ngayChamNo}.xlsx`);
};

// ============================================================================
// MODAL ĐĂNG NHẬP / ĐỔI TÀI KHOẢN AD KHO NỢ
// ============================================================================
window.openLoginModal = function () {
  document.getElementById('loginModal').style.display = 'flex';
  document.getElementById('loginModalMsg').textContent = '';
  try {
    document.getElementById('inputAdminToken').value = localStorage.getItem('khono_admin_token') || '';
  } catch {}
};

window.closeLoginModal = function () {
  const passEl = document.getElementById('inputAdPassword');
  if (passEl) passEl.value = '';
  document.getElementById('loginModal').style.display = 'none';
};

window.submitLoginModal = async function () {
  const username = document.getElementById('inputAdUsername').value.trim();
  const password = document.getElementById('inputAdPassword').value;
  const adminToken = (document.getElementById('inputAdminToken')?.value || '').trim();
  const msgEl = document.getElementById('loginModalMsg');
  const btn = document.getElementById('btnSaveLogin');

  // Lưu mã xác thực quản trị (nếu có) để các request đổi trạng thái được Backend chấp nhận
  try {
    if (adminToken) localStorage.setItem('khono_admin_token', adminToken);
  } catch {}

  if (!username || !password) {
    msgEl.style.color = '#dc2626';
    msgEl.textContent = 'Vui lòng nhập đầy đủ tài khoản AD và mật khẩu.';
    return;
  }

  btn.disabled = true;
  msgEl.style.color = '#2563eb';
  msgEl.textContent = 'Đang xác thực với máy chủ khono.npc.com.vn...';

  try {
    const res = await fetch('/api/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ username, password })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Đăng nhập thất bại');
    }

    showToast(`Đăng nhập thành công tài khoản ${data.username} (${data.account.hoTen} - ${data.account.maDviQly})!`, 'success');
    closeLoginModal();
    await loadSystemStatus();
    await fetchBatches();
  } catch (err) {
    msgEl.style.color = '#dc2626';
    msgEl.textContent = err.message;
  } finally {
    btn.disabled = false;
  }
};

// ============================================================================
// CHỨC NĂNG: TỰ ĐỘNG ĐỐI SOÁT & GẠCH NỢ EXCEL (XÃ NHẬT TÂN)
// ============================================================================

let recState = {
  currentView: 'AUTO_APPROVE',
  collectors: [],
  selectedCollector: '970438022', // Mặc định Xã Nhật Tân
  liveDebts: [],
  liveDebtStats: { total: 0, totalAmount: 0 },
  selectedFile: null,
  fileName: '',
  fileSize: '',
  fileBase64: null,
  workbook: null,
  sheetNames: [],
  selectedSheet: '',
  rawSheetRows: [],
  headerRowIndex: 0,
  maKhColIndex: -1,
  tenKhColIndex: -1,
  reconciliationResult: null,
  activeFilter: 'ALL', // 'ALL' | 'PAID' | 'UNPAID'
  searchQuery: '',
  currentPage: 1,
  pageSize: 50
};

// Chuyển đổi giữa 2 View chính trên giao diện
window.switchMainView = function (viewName) {
  recState.currentView = viewName;
  const btnAuto = document.getElementById('navBtnAutoApprove');
  const btnRec = document.getElementById('navBtnReconcile');
  const viewAuto = document.getElementById('viewAutoApprove');
  const viewRec = document.getElementById('viewReconcile');

  if (viewName === 'RECONCILE') {
    if (btnAuto) btnAuto.classList.remove('active');
    if (btnRec) btnRec.classList.add('active');
    if (viewAuto) viewAuto.style.display = 'none';
    if (viewRec) viewRec.style.display = 'block';
    window.location.hash = '#gach-no';
    if (recState.collectors.length === 0) {
      loadRecCollectors();
    }
    if (recState.liveDebts.length === 0) {
      loadLiveDebtStats();
    }
  } else {
    if (btnRec) btnRec.classList.remove('active');
    if (btnAuto) btnAuto.classList.add('active');
    if (viewRec) viewRec.style.display = 'none';
    if (viewAuto) viewAuto.style.display = 'block';
    window.location.hash = '#duyet-no';
  }
};

// Khởi tạo các sự kiện và ngày tháng mặc định cho mô-đun Gạch Nợ
window.initReconciliationModule = function () {
  const now = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  const todayStr = `${pad(now.getDate())}-${pad(now.getMonth() + 1)}-${now.getFullYear()}`;
  const firstDayStr = `01-10-${now.getFullYear()}`; // Mặc định từ đầu tháng trước để không bỏ sót HĐ mới phát hành

  const toInput = document.getElementById('recToDateInput');
  const fromInput = document.getElementById('recFromDateInput');
  if (toInput && !toInput.value) toInput.value = todayStr;
  if (fromInput && !fromInput.value) fromInput.value = firstDayStr;

  // Thiết lập kéo thả file Excel
  const dropZone = document.getElementById('recDropZone');
  if (dropZone) {
    dropZone.addEventListener('dragover', (e) => {
      e.preventDefault();
      dropZone.classList.add('dragover');
    });
    dropZone.addEventListener('dragleave', () => {
      dropZone.classList.remove('dragover');
    });
    dropZone.addEventListener('drop', (e) => {
      e.preventDefault();
      dropZone.classList.remove('dragover');
      if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files.length > 0) {
        processInputFile(e.dataTransfer.files[0]);
      }
    });
  }
};

// Tải danh sách Thu ngân viên / Xã của Điện lực Phù Tiên
async function loadRecCollectors() {
  const select = document.getElementById('recCollectorSelect');
  if (!select) return;

  try {
    const res = await fetch('/api/gach-no/collectors?maDviQly=PA23PT');
    const data = await res.json();
    if (data.collectors && Array.isArray(data.collectors)) {
      recState.collectors = data.collectors;
      select.innerHTML = '';

      let nhatTanFound = false;
      data.collectors.forEach((c) => {
        const opt = document.createElement('option');
        opt.value = c.userName;
        const isNT = c.userName === '970438022' || c.isNhatTan;
        opt.textContent = isNT ? `⚡ ${c.hoTen} (${c.userName}) [MẶC ĐỊNH]` : `${c.hoTen} (${c.userName})`;
        if (isNT) {
          opt.selected = true;
          nhatTanFound = true;
          recState.selectedCollector = c.userName;
        }
        select.appendChild(opt);
      });

      if (!nhatTanFound && data.collectors.length > 0) {
        select.value = data.collectors[0].userName;
        recState.selectedCollector = data.collectors[0].userName;
      }
    }
  } catch (err) {
    console.warn('[RECONCILE] Lỗi tải danh sách TNV:', err.message);
  }
}

// Khi thay đổi Xã / Thu ngân viên
window.onRecCollectorChange = function () {
  const select = document.getElementById('recCollectorSelect');
  if (select) {
    recState.selectedCollector = select.value;
    loadLiveDebtStats();
  }
};

// Lấy danh sách nợ thời gian thực từ Kho Nợ EVNNPC
window.loadLiveDebtStats = async function () {
  const countEl = document.getElementById('recLiveDebtCount');
  const amountEl = document.getElementById('recLiveDebtAmount');
  const btn = document.getElementById('btnRecRefreshDebt');

  if (btn) btn.disabled = true;
  if (countEl) countEl.textContent = '...';

  try {
    const fromDate = document.getElementById('recFromDateInput')?.value.trim() || '';
    const toDate = document.getElementById('recToDateInput')?.value.trim() || '';
    const maThuNgan = recState.selectedCollector || '970438022';

    const url = `/api/gach-no/debt-list?maDviQly=PA23PT&maThuNgan=${encodeURIComponent(
      maThuNgan
    )}&fromDate=${encodeURIComponent(fromDate)}&toDate=${encodeURIComponent(toDate)}`;

    const res = await fetch(url);
    const data = await res.json();

    if (!res.ok || data.error) {
      throw new Error(data.error || 'Không lấy được danh sách nợ');
    }

    recState.liveDebts = data.records || [];
    const totalAmount = recState.liveDebts.reduce((sum, item) => sum + Number(item.tongTien || 0), 0);
    recState.liveDebtStats = {
      total: recState.liveDebts.length,
      totalAmount
    };

    if (countEl) countEl.textContent = recState.liveDebts.length;
    if (amountEl) amountEl.textContent = totalAmount.toLocaleString('vi-VN') + ' ₫';
  } catch (err) {
    if (countEl) countEl.textContent = 'Lỗi kết nối';
    showToast('Lỗi lấy dữ liệu Kho Nợ: ' + err.message, 'error');
  } finally {
    if (btn) btn.disabled = false;
  }
};

// Chọn file từ input file
window.handleFileSelect = function (event) {
  const file = event.target.files && event.target.files[0];
  if (file) {
    processInputFile(file);
  }
};

// Đọc và phân tích file Excel
function processInputFile(file) {
  if (!file) return;

  const validExts = ['.xlsx', '.xls', '.csv'];
  const ext = file.name.substring(file.name.lastIndexOf('.')).toLowerCase();
  if (!validExts.includes(ext)) {
    showToast('Vui lòng chọn file định dạng .xlsx, .xls hoặc .csv!', 'warning');
    return;
  }

  recState.selectedFile = file;
  recState.fileName = file.name;
  recState.fileSize = (file.size / 1024).toFixed(1) + ' KB';

  const nameEl = document.getElementById('recLoadedFileName');
  const sizeEl = document.getElementById('recLoadedFileSize');
  if (nameEl) nameEl.textContent = file.name;
  if (sizeEl) sizeEl.textContent = `(${recState.fileSize})`;

  const reader = new FileReader();
  reader.onload = function (e) {
    try {
      const data = new Uint8Array(e.target.result);
      if (typeof XLSX === 'undefined') {
        throw new Error('Thư viện XLSX chưa tải xong, vui lòng thử lại sau 2 giây.');
      }

      recState.workbook = XLSX.read(data, { type: 'array' });
      recState.sheetNames = recState.workbook.SheetNames || [];

      // Lưu fileBase64 để gửi server nếu cần
      let binary = '';
      const len = data.byteLength;
      for (let i = 0; i < len; i++) {
        binary += String.fromCharCode(data[i]);
      }
      recState.fileBase64 = window.btoa(binary);

      // Điền danh sách Sheet vào dropdown
      const sheetSelect = document.getElementById('recSheetSelect');
      if (sheetSelect) {
        sheetSelect.innerHTML = '';
        recState.sheetNames.forEach((sName) => {
          const opt = document.createElement('option');
          opt.value = sName;
          opt.textContent = sName;
          sheetSelect.appendChild(opt);
        });
        recState.selectedSheet = recState.sheetNames[0];
      }

      // Xử lý dữ liệu sheet đầu tiên
      onRecSheetChange();

      document.getElementById('recDropZone').style.display = 'none';
      document.getElementById('recFileConfigPanel').style.display = 'block';
      showToast(`Đã tải file "${file.name}" thành công!`, 'success');
    } catch (err) {
      showToast('Lỗi đọc file Excel: ' + err.message, 'error');
    }
  };
  reader.readAsArrayBuffer(file);
}

// Bỏ chọn file
window.clearSelectedFile = function () {
  recState.selectedFile = null;
  recState.fileBase64 = null;
  recState.workbook = null;
  recState.rawSheetRows = [];
  recState.reconciliationResult = null;

  const fileInput = document.getElementById('recFileInput');
  if (fileInput) fileInput.value = '';

  document.getElementById('recDropZone').style.display = 'block';
  document.getElementById('recFileConfigPanel').style.display = 'none';
  document.getElementById('recResultsSection').style.display = 'none';
};

// Khi người dùng chọn Sheet khác
window.onRecSheetChange = function () {
  const sheetSelect = document.getElementById('recSheetSelect');
  if (!sheetSelect || !recState.workbook) return;

  recState.selectedSheet = sheetSelect.value;
  const ws = recState.workbook.Sheets[recState.selectedSheet];
  if (!ws) return;

  recState.rawSheetRows = XLSX.utils.sheet_to_json(ws, { header: 1 });

  const totalRowsEl = document.getElementById('recTotalRowsDetected');
  if (totalRowsEl) totalRowsEl.textContent = recState.rawSheetRows.length;

  // Tự động nhận diện dòng tiêu đề & các cột
  detectAndPopulateColumns();
  renderSheetPreview();
};

// Nhận diện dòng Header & cột Mã KH, Tên KH
function detectAndPopulateColumns() {
  const rows = recState.rawSheetRows;
  let headerRowIndex = 0;
  let maKhColIndex = -1;
  let tenKhColIndex = -1;

  for (let r = 0; r < Math.min(15, rows.length); r++) {
    const row = rows[r];
    if (!Array.isArray(row)) continue;

    for (let c = 0; c < row.length; c++) {
      const cell = String(row[c] || '').toLowerCase().trim();
      if (
        cell === 'mã kh' ||
        cell === 'ma kh' ||
        cell === 'makh' ||
        cell === 'mã khách hàng' ||
        cell === 'ma khach hang' ||
        cell === 'mã đối tượng'
      ) {
        headerRowIndex = r;
        maKhColIndex = c;
      } else if (
        cell === 'tên kh' ||
        cell === 'ten kh' ||
        cell === 'tên khách hàng' ||
        cell === 'họ tên' ||
        cell === 'khách hàng'
      ) {
        tenKhColIndex = c;
      }
    }
    if (maKhColIndex !== -1) break;
  }

  // Fallback: Tìm cột có giá trị mẫu PA23PT...
  if (maKhColIndex === -1) {
    for (let r = 0; r < Math.min(25, rows.length); r++) {
      const row = rows[r];
      if (!Array.isArray(row)) continue;
      for (let c = 0; c < row.length; c++) {
        if (/^P[A-Z0-9]{10,13}$/i.test(String(row[c] || '').trim())) {
          maKhColIndex = c;
          headerRowIndex = Math.max(0, r - 1);
          break;
        }
      }
      if (maKhColIndex !== -1) break;
    }
  }

  recState.headerRowIndex = headerRowIndex;
  recState.maKhColIndex = maKhColIndex !== -1 ? maKhColIndex : 1;
  recState.tenKhColIndex = tenKhColIndex !== -1 ? tenKhColIndex : 2;

  // Điền dropdown Dòng Header
  const headerSelect = document.getElementById('recHeaderRowSelect');
  if (headerSelect) {
    headerSelect.innerHTML = '';
    for (let r = 0; r < Math.min(15, rows.length); r++) {
      const opt = document.createElement('option');
      opt.value = r;
      opt.textContent = `Dòng ${r + 1}: ${String(rows[r] ? rows[r].slice(0, 4).join(' | ') : '').slice(0, 45)}...`;
      if (r === headerRowIndex) opt.selected = true;
      headerSelect.appendChild(opt);
    }
  }

  populateColumnSelects();
}

function populateColumnSelects() {
  const headerRow = recState.rawSheetRows[recState.headerRowIndex] || [];
  const maKhSelect = document.getElementById('recMaKhColSelect');
  const tenKhSelect = document.getElementById('recTenKhColSelect');

  if (maKhSelect) maKhSelect.innerHTML = '';
  if (tenKhSelect) tenKhSelect.innerHTML = '';

  headerRow.forEach((colName, cIdx) => {
    const colLabel = colName ? String(colName).trim() : `Cột ${cIdx + 1}`;

    if (maKhSelect) {
      const opt = document.createElement('option');
      opt.value = cIdx;
      opt.textContent = `[Cột ${cIdx + 1}] ${colLabel}`;
      if (cIdx === recState.maKhColIndex) opt.selected = true;
      maKhSelect.appendChild(opt);
    }

    if (tenKhSelect) {
      const opt = document.createElement('option');
      opt.value = cIdx;
      opt.textContent = `[Cột ${cIdx + 1}] ${colLabel}`;
      if (cIdx === recState.tenKhColIndex) opt.selected = true;
      tenKhSelect.appendChild(opt);
    }
  });
}

window.onRecHeaderRowChange = function () {
  const select = document.getElementById('recHeaderRowSelect');
  if (select) {
    recState.headerRowIndex = Number(select.value);
    populateColumnSelects();
    renderSheetPreview();
  }
};

// Hiển thị preview 5 dòng đầu tiên
window.renderSheetPreview = function () {
  const maKhSelect = document.getElementById('recMaKhColSelect');
  const tenKhSelect = document.getElementById('recTenKhColSelect');
  if (maKhSelect) recState.maKhColIndex = Number(maKhSelect.value);
  if (tenKhSelect) recState.tenKhColIndex = Number(tenKhSelect.value);

  const headEl = document.getElementById('recPreviewTableHead');
  const bodyEl = document.getElementById('recPreviewTableBody');
  if (!headEl || !bodyEl) return;

  const rows = recState.rawSheetRows;
  const hIdx = recState.headerRowIndex;
  const headerRow = rows[hIdx] || [];

  // Header row
  let headHtml = '<tr><th style="width: 50px;">Dòng</th>';
  headerRow.forEach((col, cIdx) => {
    const isMaKh = cIdx === recState.maKhColIndex;
    const isTenKh = cIdx === recState.tenKhColIndex;
    let badge = '';
    if (isMaKh) badge = ' <span style="color:#2563eb;font-weight:800;">[MÃ KH]</span>';
    if (isTenKh) badge = ' <span style="color:#16a34a;font-weight:800;">[TÊN KH]</span>';

    headHtml += `<th style="${isMaKh ? 'background:#dbeafe;border-bottom:2px solid #2563eb;' : ''}">${escapeHtml(
      String(col || `Cột ${cIdx + 1}`)
    )}${badge}</th>`;
  });
  headHtml += '</tr>';
  headEl.innerHTML = headHtml;

  // Sample data rows (tối đa 5 dòng sau header)
  let bodyHtml = '';
  let count = 0;
  for (let r = hIdx + 1; r < rows.length && count < 5; r++) {
    const row = rows[r];
    if (!row || row.length === 0) continue;
    count++;
    bodyHtml += `<tr><td style="font-weight:700;color:#64748b;">${r + 1}</td>`;
    headerRow.forEach((_, cIdx) => {
      const val = row[cIdx] !== undefined && row[cIdx] !== null ? String(row[cIdx]) : '';
      const isMaKh = cIdx === recState.maKhColIndex;
      bodyHtml += `<td style="${isMaKh ? 'background:#eff6ff;font-weight:700;color:#1e3a8a;' : ''}">${escapeHtml(val)}</td>`;
    });
    bodyHtml += '</tr>';
  }
  bodyEl.innerHTML = bodyHtml;
};

// Bắt đầu thực thi Đối Soát & Gạch Nợ
window.executeReconciliation = async function () {
  const btn = document.getElementById('btnStartReconcile');
  const progressBanner = document.getElementById('recProgressBanner');
  const resultsSection = document.getElementById('recResultsSection');

  if (recState.maKhColIndex === -1) {
    showToast('Vui lòng chọn cột chứa Mã Khách Hàng (Mã KH)!', 'warning');
    return;
  }

  btn.disabled = true;
  progressBanner.style.display = 'block';
  resultsSection.style.display = 'none';

  const stepEl = document.getElementById('recProgressStep');
  const detailEl = document.getElementById('recProgressDetail');
  const fillEl = document.getElementById('recProgressBarFill');

  stepEl.textContent = '20%';
  fillEl.style.width = '20%';
  detailEl.textContent = 'Đang kết nối máy chủ Kho Nợ EVNNPC lấy danh sách khách hàng CÒN NỢ...';

  try {
    const fromDate = document.getElementById('recFromDateInput')?.value.trim() || '';
    const toDate = document.getElementById('recToDateInput')?.value.trim() || '';
    const maThuNgan = recState.selectedCollector || '970438022';

    stepEl.textContent = '50%';
    fillEl.style.width = '50%';
    detailEl.textContent = 'Đang gửi dữ liệu và đối chiếu chéo với 440+ khách hàng còn nợ...';

    const payload = {
      maDviQly: 'PA23PT',
      maThuNgan,
      fromDate,
      toDate,
      sheetName: recState.selectedSheet,
      maKhColIndex: recState.maKhColIndex,
      tenKhColIndex: recState.tenKhColIndex,
      headerRowIndex: recState.headerRowIndex,
      fileBase64: recState.fileBase64,
      rows: recState.rawSheetRows
    };

    const res = await fetch('/api/gach-no/reconcile', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload)
    });

    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Đối soát thất bại');
    }

    stepEl.textContent = '100%';
    fillEl.style.width = '100%';
    detailEl.textContent = 'Đối soát hoàn tất! Đang kết xuất bảng thống kê...';

    recState.reconciliationResult = data;

    // Cập nhật các KPI
    const stats = data.stats;
    document.getElementById('kpiRecTotal').textContent = stats.totalCustomers + ' KH';
    document.getElementById('kpiRecSubtotal').textContent = `File: ${recState.fileName}`;

    document.getElementById('kpiRecPaid').textContent = stats.paidCount + ' KH';
    document.getElementById('kpiRecPaidPercent').textContent = `Tỷ lệ đã nộp: ${stats.paidPercentage}%`;

    document.getElementById('kpiRecUnpaid').textContent = stats.unpaidCount + ' KH';
    document.getElementById('kpiRecUnpaidPercent').textContent = `Tỷ lệ còn nợ: ${stats.unpaidPercentage}%`;

    document.getElementById('kpiRecUnpaidAmount').textContent = stats.totalUnpaidAmountFormatted;

    document.getElementById('recTabCountAll').textContent = stats.totalCustomers;
    document.getElementById('recTabCountPaid').textContent = stats.paidCount;
    document.getElementById('recTabCountUnpaid').textContent = stats.unpaidCount;

    // Hiển thị phần kết quả
    progressBanner.style.display = 'none';
    resultsSection.style.display = 'block';

    recState.currentPage = 1;
    renderRecTable();

    showToast(
      `Đối soát thành công! Đã nộp tiền: ${stats.paidCount} KH (${stats.paidPercentage}%) · Còn nợ: ${stats.unpaidCount} KH`,
      'success'
    );
  } catch (err) {
    progressBanner.style.display = 'none';
    showToast('Lỗi đối soát: ' + err.message, 'error');
  } finally {
    btn.disabled = false;
  }
};

// Chuyển Tab lọc kết quả (Tất cả / Đã nộp / Còn nợ)
window.switchRecTab = function (tabName) {
  recState.activeFilter = tabName;
  recState.currentPage = 1;

  document.querySelectorAll('[data-rectab]').forEach((btn) => {
    btn.classList.toggle('active', btn.getAttribute('data-rectab') === tabName);
  });

  renderRecTable();
};

// Hiển thị bảng chi tiết kết quả đối soát
window.renderRecTable = function () {
  if (!recState.reconciliationResult || !recState.reconciliationResult.resultList) return;

  const rawList = recState.reconciliationResult.resultList;
  const search = (document.getElementById('recSearchInput')?.value || '').toLowerCase().trim();

  // Lọc theo Tab & Từ khóa tìm kiếm
  let filtered = rawList.filter((item) => {
    if (recState.activeFilter === 'PAID' && !item.isPaid) return false;
    if (recState.activeFilter === 'UNPAID' && item.isPaid) return false;

    if (search) {
      const match =
        item.maKh.toLowerCase().includes(search) ||
        (item.tenKh && item.tenKh.toLowerCase().includes(search)) ||
        (item.tramStr && item.tramStr.toLowerCase().includes(search)) ||
        (item.congToStr && item.congToStr.toLowerCase().includes(search)) ||
        (item.hdonStr && item.hdonStr.toLowerCase().includes(search));
      if (!match) return false;
    }
    return true;
  });

  // Phân trang
  const totalItems = filtered.length;
  const totalPages = Math.ceil(totalItems / recState.pageSize) || 1;
  if (recState.currentPage > totalPages) recState.currentPage = totalPages;
  if (recState.currentPage < 1) recState.currentPage = 1;

  const startIdx = (recState.currentPage - 1) * recState.pageSize;
  const pageItems = filtered.slice(startIdx, startIdx + recState.pageSize);

  const tbody = document.getElementById('recResultTableBody');
  if (!tbody) return;

  if (pageItems.length === 0) {
    tbody.innerHTML = `<tr><td colspan="11" class="empty-cell">Không tìm thấy khách hàng nào khớp với bộ lọc.</td></tr>`;
  } else {
    tbody.innerHTML = pageItems
      .map((item, idx) => {
        const isPaid = item.isPaid;
        const statusBadge = isPaid
          ? `<span class="badge-status-paid"><i class="fa-solid fa-check"></i> ĐÃ NỘP TIỀN</span>`
          : `<span class="badge-status-unpaid"><i class="fa-solid fa-triangle-exclamation"></i> CÒN NỢ</span>`;

        const amountStr = isPaid
          ? `<span class="text-success-muted">0 ₫</span>`
          : `<span class="text-danger-bold">${Number(item.remainingAmount || 0).toLocaleString('vi-VN')} ₫</span>`;

        const phoneDisplay = item.soDthoai
          ? `<a href="tel:${escapeHtml(item.soDthoai)}" style="color: #0284c7; font-family: monospace; font-weight: 700; text-decoration: none;"><i class="fa-solid fa-phone" style="font-size: 11px; margin-right: 3px;"></i>${escapeHtml(item.soDthoai)}</a>`
          : `<span style="color: #94a3b8;">-</span>`;

        return `<tr>
          <td class="text-center" style="color: #64748b; font-weight: 600;">${startIdx + idx + 1}</td>
          <td><strong style="color: #1e3a8a; font-family: monospace;">${escapeHtml(item.maKh)}</strong></td>
          <td><b>${escapeHtml(item.tenKh || '-')}</b></td>
          <td>${phoneDisplay}</td>
          <td class="text-center">${statusBadge}</td>
          <td class="text-right">${amountStr}</td>
          <td><span style="font-size: 11.5px; color: #475569;">${escapeHtml(item.kyStr)}</span></td>
          <td><span style="font-size: 11.5px;">${escapeHtml(item.tramStr || '-')}</span></td>
          <td><span style="font-size: 11.5px; font-family: monospace;">${escapeHtml(item.gcsStr || '-')}</span></td>
          <td><span style="font-size: 11.5px; font-family: monospace;">${escapeHtml(item.congToStr || '-')}</span></td>
          <td><span style="font-size: 11.5px; font-family: monospace; color: #64748b;">${escapeHtml(item.hdonStr || '-')}</span></td>
        </tr>`;
      })
      .join('');
  }

  // Cập nhật phân trang
  const pageInfo = document.getElementById('recPaginationInfo');
  const pageNum = document.getElementById('recCurrentPageNum');
  const btnPrev = document.getElementById('btnRecPrevPage');
  const btnNext = document.getElementById('btnRecNextPage');

  if (pageInfo) {
    const fromNum = totalItems > 0 ? startIdx + 1 : 0;
    const toNum = Math.min(startIdx + recState.pageSize, totalItems);
    pageInfo.textContent = `Hiển thị ${fromNum} - ${toNum} trên tổng số ${totalItems} khách hàng`;
  }
  if (pageNum) pageNum.textContent = `${recState.currentPage} / ${totalPages}`;
  if (btnPrev) btnPrev.disabled = recState.currentPage <= 1;
  if (btnNext) btnNext.disabled = recState.currentPage >= totalPages;
};

// Đổi trang
window.changeRecPage = function (delta) {
  recState.currentPage += delta;
  renderRecTable();
};

// Tải file Excel đã đánh dấu gạch nợ về máy tính
window.downloadReconciledExcel = function () {
  if (!recState.reconciliationResult) {
    showToast('Chưa có kết quả đối soát để xuất file!', 'warning');
    return;
  }

  const now = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  const timeSuffix = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}_${pad(now.getHours())}${pad(
    now.getMinutes()
  )}`;

  const cleanName = (recState.fileName || 'Danh_sach_khach_hang').replace(/\.[^/.]+$/, '');
  const outFileName = `[DA_GACH_NO]_${cleanName}_${timeSuffix}.xlsx`;

  // Nếu server đã trả về outputBase64
  if (recState.reconciliationResult.outputBase64) {
    const byteCharacters = window.atob(recState.reconciliationResult.outputBase64);
    const byteNumbers = new Array(byteCharacters.length);
    for (let i = 0; i < byteCharacters.length; i++) {
      byteNumbers[i] = byteCharacters.charCodeAt(i);
    }
    const byteArray = new Uint8Array(byteNumbers);
    const blob = new Blob([byteArray], {
      type: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    });

    const url = window.URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = outFileName;
    document.body.appendChild(a);
    a.click();
    window.URL.revokeObjectURL(url);
    document.body.removeChild(a);

    showToast(`Đã tải xuống file "${outFileName}" thành công!`, 'success');
    return;
  }

  showToast('Không tìm thấy dữ liệu file xuất, vui lòng thử lại.', 'error');
};

// ============================================================================
// CHẾ ĐỘ 1: ĐỐI SOÁT REALTIME TRỰC TIẾP LÊN FILE EXCEL (.XLSX)
// ============================================================================

let excelRealtimeStateUI = {
  enabled: false,
  filePath: '',
  intervalMinutes: 2,
  autoFillEmptySheets: true,
  lastSummary: null,
  reconcileHistory: []
};

// Chuyển đổi giữa 3 chế độ: EXCEL_REALTIME | EXCEL | GSHEET
window.switchRecSubMode = function (mode) {
  const btnRealtime = document.getElementById('btnSubTabExcelRealtime');
  const btnExcel = document.getElementById('btnSubTabExcel');
  const btnGs = document.getElementById('btnSubTabGsheet');
  const viewRealtime = document.getElementById('recModeExcelRealtime');
  const viewExcel = document.getElementById('recModeExcel');
  const viewGs = document.getElementById('recModeGsheet');

  if (btnRealtime) btnRealtime.classList.remove('active');
  if (btnExcel) btnExcel.classList.remove('active');
  if (btnGs) btnGs.classList.remove('active');

  if (viewRealtime) viewRealtime.style.display = 'none';
  if (viewExcel) viewExcel.style.display = 'none';
  if (viewGs) viewGs.style.display = 'none';

  if (mode === 'EXCEL_REALTIME') {
    if (btnRealtime) btnRealtime.classList.add('active');
    if (viewRealtime) viewRealtime.style.display = 'block';
    loadExcelRealtimeConfigFromBackend();
  } else if (mode === 'GSHEET') {
    if (btnGs) btnGs.classList.add('active');
    if (viewGs) viewGs.style.display = 'block';
    loadGsheetConfigFromBackend();
  } else {
    if (btnExcel) btnExcel.classList.add('active');
    if (viewExcel) viewExcel.style.display = 'block';
  }
};

// Tải cấu hình Excel Realtime từ Backend
async function loadExcelRealtimeConfigFromBackend(silent = false) {
  try {
    const res = await fetch('/api/excel-realtime/status');
    const data = await res.json();
    if (!res.ok || !data.success) return;

    const state = data.state;
    excelRealtimeStateUI = state;

    const inputPath = document.getElementById('inputExcelRealtimeFilePath');
    const selectInt = document.getElementById('selectExcelRealtimeInterval');
    const chkAuto = document.getElementById('chkAutoFillEmptySheets');

    if (inputPath && !inputPath.value) inputPath.value = state.filePath || '';
    if (selectInt) selectInt.value = String(state.intervalMinutes || 2);
    if (chkAuto) chkAuto.checked = state.autoFillEmptySheets !== false;

    updateExcelRealtimeUIStatus(state, data.fileExists);

    if (state.lastSummary) {
      renderExcelRealtimeTable(state.lastSummary);
    }
    if (state.reconcileHistory) {
      renderExcelRealtimeHistory(state.reconcileHistory);
    }
  } catch (err) {
    if (!silent) console.warn('[EXCEL-REALTIME] Lỗi tải status:', err.message);
  }
}

function updateExcelRealtimeUIStatus(state, fileExists = true) {
  const badge = document.getElementById('excelRealtimeBadge');
  const btnToggle = document.getElementById('btnToggleExcelRealtime');
  const liveText = document.getElementById('excelRealtimeLiveText');
  const nextSyncText = document.getElementById('excelRealtimeNextSyncText');
  const dot = document.getElementById('excelRealtimeDotPulse');

  if (state.enabled) {
    if (badge) {
      badge.className = 'status-tag tag-on';
      badge.textContent = `🟢 ĐANG BẬT REALTIME (MỖI ${state.intervalMinutes} PHÚT)`;
    }
    if (btnToggle) {
      btnToggle.className = 'btn-secondary';
      btnToggle.innerHTML = '<i class="fa-solid fa-power-off"></i> <span>TẮT TỰ ĐỘNG REALTIME</span>';
    }
    if (liveText) {
      liveText.textContent = `Đang theo dõi tự động ngầm · Chu kỳ quét: mỗi ${state.intervalMinutes} phút`;
    }
    if (dot) dot.style.background = '#16a34a';

    if (nextSyncText && state.nextReconcileAt) {
      const d = new Date(state.nextReconcileAt);
      nextSyncText.innerHTML = `<i class="fa-regular fa-clock"></i> Lần đối soát tiếp theo dự kiến: <b>${d.toLocaleTimeString('vi-VN')}</b>`;
    }
  } else {
    if (badge) {
      badge.className = 'status-tag tag-off';
      badge.textContent = '⚪ ĐANG TẮT';
    }
    if (btnToggle) {
      btnToggle.className = 'btn-primary-green';
      btnToggle.innerHTML = '<i class="fa-solid fa-power-off"></i> <span>BẬT TỰ ĐỘNG REALTIME</span>';
    }
    if (liveText) {
      liveText.textContent = 'Chưa kích hoạt tự động đối soát';
    }
    if (dot) dot.style.background = '#94a3b8';
    if (nextSyncText) nextSyncText.innerHTML = '<i class="fa-regular fa-clock"></i> Lần đối soát tiếp theo: --:--:--';
  }
}

// Lưu cấu hình từ UI
window.saveExcelRealtimeConfigFromUI = async function () {
  const filePath = document.getElementById('inputExcelRealtimeFilePath')?.value.trim() || '';
  const intervalMinutes = Number(document.getElementById('selectExcelRealtimeInterval')?.value || 2);
  const autoFillEmptySheets = document.getElementById('chkAutoFillEmptySheets')?.checked !== false;

  try {
    const res = await fetch('/api/excel-realtime/configure', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        filePath,
        intervalMinutes,
        autoFillEmptySheets
      })
    });
    const data = await res.json();
    if (data.success) {
      showToast('Đã lưu cấu hình đối soát Excel!', 'success');
      loadExcelRealtimeConfigFromBackend(true);
    }
  } catch (err) {
    showToast('Lỗi lưu cấu hình: ' + err.message, 'error');
  }
};

// Bật / Tắt Realtime
window.toggleExcelRealtime = async function () {
  const newEnabled = !excelRealtimeStateUI.enabled;
  const filePath = document.getElementById('inputExcelRealtimeFilePath')?.value.trim() || '';
  const intervalMinutes = Number(document.getElementById('selectExcelRealtimeInterval')?.value || 2);
  const autoFillEmptySheets = document.getElementById('chkAutoFillEmptySheets')?.checked !== false;

  const btn = document.getElementById('btnToggleExcelRealtime');
  if (btn) btn.disabled = true;

  try {
    const res = await fetch('/api/excel-realtime/configure', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        enabled: newEnabled,
        filePath,
        intervalMinutes,
        autoFillEmptySheets
      })
    });
    const data = await res.json();
    if (data.success) {
      excelRealtimeStateUI = data.state;
      updateExcelRealtimeUIStatus(data.state, data.fileExists);
      showToast(
        newEnabled
          ? `🟢 Đã BẬT tự động đối soát Realtime (mỗi ${intervalMinutes} phút) trên file Excel!`
          : '⚪ Đã TẮT tự động đối soát Realtime.',
        newEnabled ? 'success' : 'info'
      );
    }
  } catch (err) {
    showToast('Lỗi bật tắt Realtime: ' + err.message, 'error');
  } finally {
    if (btn) btn.disabled = false;
  }
};

// Thực thi đối soát ngay lập tức (Sync Now)
window.syncExcelRealtimeNow = async function () {
  const btn = document.getElementById('btnSyncExcelRealtimeNow');
  const filePath = document.getElementById('inputExcelRealtimeFilePath')?.value.trim() || '';
  if (btn) {
    btn.disabled = true;
    btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG ĐỐI SOÁT REALTIME...</span>';
  }

  showToast('Đang kết nối Kho Nợ và đối soát tất cả các sheet trong file Excel...', 'info');

  try {
    const res = await fetch('/api/excel-realtime/sync-now', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ filePath })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Đối soát thất bại');
    }

    const sm = data.summary;
    renderExcelRealtimeTable(sm);
    await loadExcelRealtimeConfigFromBackend(true);

    showToast(
      `Hoàn tất đối soát ${sm.totalSheetsProcessed} xã: Đã gạch nợ ${sm.grandPaidCount} KH, còn nợ ${sm.grandUnpaidCount} KH!`,
      'success'
    );
  } catch (err) {
    showToast('Lỗi đối soát: ' + err.message, 'error');
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = '<i class="fa-solid fa-bolt"></i> <span>ĐỐI SOÁT NGAY LẬP TỨC</span>';
    }
  }
};

// Tải file Excel đối soát mới nhất
window.downloadExcelRealtimeFile = function () {
  window.location.href = '/api/excel-realtime/download';
  showToast('Đang tải file Excel đã đối soát mới nhất về máy...', 'info');
};

// Chọn file mẫu 26 xã
window.selectFullDistrictSampleFile = async function () {
  try {
    showToast('Đang tạo và liên kết file mẫu 26 xã toàn huyện...', 'info');
    const res = await fetch('/api/gach-no/export-all-communes', { method: 'POST' });
    const data = await res.json();
    if (data.success && data.filePath) {
      const input = document.getElementById('inputExcelRealtimeFilePath');
      if (input) input.value = data.filePath;
      await saveExcelRealtimeConfigFromUI();
      showToast('Đã chọn file mẫu toàn huyện 26 xã làm file đối soát Realtime!', 'success');
      syncExcelRealtimeNow();
    }
  } catch (err) {
    showToast('Lỗi chọn file mẫu: ' + err.message, 'error');
  }
};

// Render bảng chi tiết các xã
function renderExcelRealtimeTable(summary) {
  if (!summary) return;

  // Cập nhật 4 KPI Cards
  const kpiTotal = document.getElementById('kpiExcelTotal');
  const kpiPaid = document.getElementById('kpiExcelPaid');
  const kpiUnpaid = document.getElementById('kpiExcelUnpaid');
  const kpiAmount = document.getElementById('kpiExcelUnpaidAmount');
  const kpiSheetCount = document.getElementById('kpiExcelSheetCount');
  const kpiPaidPct = document.getElementById('kpiExcelPaidPercent');
  const kpiUnpaidPct = document.getElementById('kpiExcelUnpaidPercent');
  const kpiTime = document.getElementById('kpiExcelLastReconciledTime');
  const summaryText = document.getElementById('lblExcelLiveSummaryText');

  if (kpiTotal) kpiTotal.textContent = `${(summary.grandTotalCustomers || 0).toLocaleString('vi-VN')} KH`;
  if (kpiPaid) kpiPaid.textContent = `${(summary.grandPaidCount || 0).toLocaleString('vi-VN')} KH`;
  if (kpiUnpaid) kpiUnpaid.textContent = `${(summary.grandUnpaidCount || 0).toLocaleString('vi-VN')} KH`;
  if (kpiAmount) kpiAmount.textContent = summary.grandUnpaidAmountFormatted || `${(summary.grandUnpaidAmount || 0).toLocaleString('vi-VN')} ₫`;
  if (kpiSheetCount) kpiSheetCount.textContent = `Số sheet đã đối soát: ${summary.totalSheetsProcessed || 0}`;
  if (kpiPaidPct) kpiPaidPct.textContent = `Tỷ lệ đã thu: ${summary.grandPaidPct || '0.0'}%`;
  if (kpiUnpaidPct) {
    const unPct = summary.grandTotalCustomers > 0 ? ((summary.grandUnpaidCount / summary.grandTotalCustomers) * 100).toFixed(1) : '0.0';
    kpiUnpaidPct.textContent = `Tỷ lệ còn nợ: ${unPct}%`;
  }
  if (kpiTime) kpiTime.textContent = `Đối soát lúc: ${summary.timestamp || 'Vừa xong'}`;
  if (summaryText) {
    const savedName = summary.savedPath ? String(summary.savedPath).split(/[\\/]/).pop() : '';
    summaryText.innerHTML = `Đã đối soát <b>${Number(summary.totalSheetsProcessed || 0)} xã</b> · File lưu: <code>${escapeHtml(savedName)}</code>`;
  }

  // Render Table Rows
  const tbody = document.getElementById('tblExcelRealtimeBody');
  if (!tbody) return;

  const sheets = summary.sheets || [];
  if (sheets.length === 0) {
    tbody.innerHTML = `<tr><td colspan="11" style="padding: 20px; text-align: center; color: #94a3b8;">Không có sheet nào được đối soát</td></tr>`;
    return;
  }

  tbody.innerHTML = sheets
    .map((s, idx) => {
      const pct = parseFloat(s.paidPct) || 0;
      const barColor = pct >= 80 ? '#16a34a' : pct >= 40 ? '#0284c7' : '#ea580c';
      const actionBadge =
        s.action === 'POPULATED'
          ? `<span class="badge-status-unpaid" style="background:#eff6ff;color:#1d4ed8;border:1px solid #bfdbfe;"><i class="fa-solid fa-plus"></i> Đã Nạp Nợ</span>`
          : `<span class="badge-status-paid" style="background:#f0fdf4;color:#15803d;border:1px solid #bbf7d0;"><i class="fa-solid fa-check-double"></i> Đã Đối Soát</span>`;

      return `<tr>
        <td style="text-align: center; color: #64748b; font-weight: 600;">${idx + 1}</td>
        <td><strong style="color: #1e3a8a; font-family: monospace;">${escapeHtml(s.code || '-')}</strong></td>
        <td><strong style="color: #0f172a;">${escapeHtml(s.collector || '-')}</strong></td>
        <td><span style="font-family: monospace; font-size: 12px; color: #475569;">${escapeHtml(s.sheetName || '-')}</span></td>
        <td style="text-align: right; font-weight: 600;">${(s.totalCustomers || 0).toLocaleString('vi-VN')}</td>
        <td style="text-align: right; font-weight: 700; color: #16a34a;">${(s.paidCount || 0).toLocaleString('vi-VN')}</td>
        <td style="text-align: right; font-weight: 700; color: #dc2626;">${(s.unpaidCount || 0).toLocaleString('vi-VN')}</td>
        <td>
          <div style="display: flex; align-items: center; gap: 8px;">
            <div style="flex: 1; height: 8px; background: #e2e8f0; border-radius: 4px; overflow: hidden;">
              <div style="width: ${Math.min(100, pct)}%; height: 100%; background: ${barColor}; border-radius: 4px; transition: width 0.3s;"></div>
            </div>
            <span style="font-size: 11.5px; font-weight: 700; color: ${barColor}; min-width: 42px; text-align: right;">${pct.toFixed(1)}%</span>
          </div>
        </td>
        <td style="text-align: right; font-weight: 700; color: #dc2626;">${escapeHtml(s.unpaidAmountFormatted || (Number(s.unpaidAmount || 0)).toLocaleString('vi-VN') + ' ₫')}</td>
        <td style="text-align: center;">${actionBadge}</td>
        <td style="font-size: 11px; color: #64748b;">${escapeHtml(s.reconciledAt || '-')}</td>
      </tr>`;
    })
    .join('');
}

// Render Lịch Sử
function renderExcelRealtimeHistory(history) {
  const tbody = document.getElementById('tblExcelRealtimeHistoryBody');
  if (!tbody || !Array.isArray(history) || history.length === 0) return;

  tbody.innerHTML = history
    .slice(0, 15)
    .map((h) => {
      return `<tr>
        <td style="padding: 6px 12px; font-weight: 600; color: #334155;">${escapeHtml(h.time)}</td>
        <td style="padding: 6px 12px; font-family: monospace; font-size: 11.5px; color: #1e40af;">${escapeHtml(h.targetFile || '-')}</td>
        <td style="padding: 6px 12px; text-align: right;">${h.sheets || 0}</td>
        <td style="padding: 6px 12px; text-align: right; font-weight: 700; color: #16a34a;">${(h.paid || 0).toLocaleString('vi-VN')}</td>
        <td style="padding: 6px 12px; text-align: right; font-weight: 700; color: #dc2626;">${(h.unpaid || 0).toLocaleString('vi-VN')}</td>
        <td style="padding: 6px 12px; text-align: right; font-weight: 700; color: #0284c7;">${h.pct || 0}%</td>
        <td style="padding: 6px 12px; text-align: right; font-weight: 600; color: #dc2626;">${Number(h.amount || 0).toLocaleString('vi-VN')} ₫</td>
      </tr>`;
    })
    .join('');
}

// ============================================================================
// CHẾ ĐỘ 2: ĐỒNG BỘ REALTIME TRỰC TIẾP GOOGLE SHEET
// ============================================================================

let gsheetState = {
  subMode: 'EXCEL_REALTIME', // 'EXCEL_REALTIME' | 'EXCEL' | 'GSHEET'
  enabled: false,
  webAppUrl: '',
  intervalMinutes: 5,
  maThuNgan: '970438022',
  scriptCode: '',
  syncHistory: []
};

// Tải cấu hình Google Sheet từ Backend
async function loadGsheetConfigFromBackend() {
  try {
    const res = await fetch('/api/gach-no/gsheet-config');
    const data = await res.json();
    if (!res.ok || !data.success) return;

    const cfg = data.config;
    gsheetState.enabled = cfg.enabled;
    gsheetState.webAppUrl = cfg.webAppUrl || '';
    gsheetState.intervalMinutes = cfg.intervalMinutes || 5;
    gsheetState.maThuNgan = cfg.maThuNgan || '970438022';
    gsheetState.scriptCode = data.scriptCode || '';
    gsheetState.syncHistory = cfg.syncHistory || [];

    const inputUrl = document.getElementById('inputGsheetWebAppUrl');
    const selectInt = document.getElementById('selectGsheetInterval');
    const selectCol = document.getElementById('selectGsheetCollector');
    const codeBlock = document.getElementById('codeAppsScriptBlock');

    if (inputUrl && !inputUrl.value) inputUrl.value = cfg.webAppUrl || '';
    if (selectInt) selectInt.value = String(cfg.intervalMinutes || 5);
    if (codeBlock) codeBlock.textContent = gsheetState.scriptCode;

    // Cập nhật danh sách xã
    if (selectCol && recState.collectors && recState.collectors.length > 0) {
      selectCol.innerHTML = '';
      recState.collectors.forEach((c) => {
        const opt = document.createElement('option');
        opt.value = c.userName;
        const isNT = c.userName === '970438022' || c.isNhatTan;
        opt.textContent = isNT ? `⚡ ${c.hoTen} (${c.userName}) [MẶC ĐỊNH]` : `${c.hoTen} (${c.userName})`;
        if (c.userName === gsheetState.maThuNgan) opt.selected = true;
        selectCol.appendChild(opt);
      });
    }

    // Cập nhật thẻ trạng thái Realtime
    updateGsheetUIStatus(cfg);

    // Render nhật ký lịch sử
    renderGsheetHistoryTable();
  } catch (err) {
    console.warn('[GSHEET] Lỗi tải cấu hình:', err.message);
  }
}

function updateGsheetUIStatus(cfg) {
  const badge = document.getElementById('gsheetStatusBadge');
  const btnToggle = document.getElementById('btnToggleGsheetRealtime');
  const liveText = document.getElementById('gsheetLiveText');
  const nextSyncText = document.getElementById('gsheetNextSyncText');
  const dot = document.getElementById('gsheetDotPulse');

  if (cfg.enabled) {
    if (badge) {
      badge.className = 'status-tag tag-on';
      badge.textContent = `🟢 ĐANG BẬT REALTIME (MỖI ${cfg.intervalMinutes} PHÚT)`;
    }
    if (btnToggle) {
      btnToggle.className = 'btn-secondary';
      btnToggle.innerHTML = '<i class="fa-solid fa-power-off"></i> <span>TẮT TỰ ĐỘNG REALTIME</span>';
    }
    if (liveText) {
      liveText.textContent = `Đang chạy tự động ngầm · Chu kỳ quét: mỗi ${cfg.intervalMinutes} phút`;
    }
    if (dot) dot.style.background = '#16a34a';

    if (nextSyncText && cfg.nextSyncAt) {
      const d = new Date(cfg.nextSyncAt);
      nextSyncText.innerHTML = `<i class="fa-regular fa-clock"></i> Lần đồng bộ tiếp theo dự kiến: <b>${d.toLocaleTimeString(
        'vi-VN'
      )}</b>`;
    }
  } else {
    if (badge) {
      badge.className = 'status-tag tag-off';
      badge.textContent = 'ĐANG TẮT TỰ ĐỘNG';
    }
    if (btnToggle) {
      btnToggle.className = 'btn-primary-green';
      btnToggle.innerHTML = '<i class="fa-solid fa-power-off"></i> <span>BẬT TỰ ĐỘNG REALTIME</span>';
    }
    if (liveText) {
      liveText.textContent = 'Chế độ tự động đang tắt · Bạn có thể bấm "Đồng Bộ Ngay" bất kỳ lúc nào';
    }
    if (dot) dot.style.background = '#94a3b8';
    if (nextSyncText) {
      nextSyncText.innerHTML = '<i class="fa-regular fa-clock"></i> Lần đồng bộ tiếp theo: --:--:--';
    }
  }

  // Cập nhật KPI nếu có summary lần cuối
  if (cfg.lastSummary) {
    const s = cfg.lastSummary;
    const elTot = document.getElementById('kpiGsTotal');
    const elPaid = document.getElementById('kpiGsPaid');
    const elPaidPct = document.getElementById('kpiGsPaidPercent');
    const elUnpaid = document.getElementById('kpiGsUnpaid');
    const elUnpaidPct = document.getElementById('kpiGsUnpaidPercent');
    const elAmt = document.getElementById('kpiGsUnpaidAmount');
    const elSheet = document.getElementById('kpiGsSheetName');

    if (s.totalSheetsProcessed !== undefined) {
      if (elTot) elTot.textContent = `${s.totalSheetsProcessed} TAB SHEET`;
      if (elPaid) elPaid.textContent = `${s.grandPaidCount || 0} KH`;
      if (elPaidPct) elPaidPct.textContent = `Đã điền ${s.populatedSheets?.length || 0} sheet trắng`;
      if (elUnpaid) elUnpaid.textContent = `${s.grandUnpaidCount || 0} KH`;
      if (elUnpaidPct) elUnpaidPct.textContent = `Đã đối soát ${s.reconciledSheets?.length || 0} sheet có sẵn`;
      if (elAmt) elAmt.textContent = s.grandUnpaidAmountFormatted || '0 ₫';
      if (elSheet) elSheet.textContent = `Tự nhận diện đa sheet (${s.timestamp})`;
    } else {
      if (elTot) elTot.textContent = s.totalCustomers + ' KH';
      if (elPaid) elPaid.textContent = s.paidCount + ' KH';
      if (elPaidPct) elPaidPct.textContent = `Tỷ lệ đã nộp: ${s.paidPercentage}%`;
      if (elUnpaid) elUnpaid.textContent = s.unpaidCount + ' KH';
      if (elUnpaidPct) elUnpaidPct.textContent = `Tỷ lệ còn nợ: ${s.unpaidPercentage}%`;
      if (elAmt) elAmt.textContent = s.totalUnpaidAmountFormatted;
      if (elSheet) elSheet.textContent = `Sheet: ${s.sheetName} (${s.timestamp})`;
    }
  }
}

// Lưu cấu hình từ UI
window.saveGsheetConfigFromUI = async function () {
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value.trim() || '';
  const intervalMinutes = Number(document.getElementById('selectGsheetInterval')?.value) || 5;
  const maThuNgan = document.getElementById('selectGsheetCollector')?.value || '970438022';

  gsheetState.webAppUrl = webAppUrl;
  gsheetState.intervalMinutes = intervalMinutes;
  gsheetState.maThuNgan = maThuNgan;

  try {
    await fetch('/api/gach-no/gsheet-config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        webAppUrl,
        intervalMinutes,
        maThuNgan,
        enabled: gsheetState.enabled
      })
    });
  } catch {}
};

// Bật / Tắt Tự Động Realtime Google Sheet
window.toggleGsheetRealtime = async function () {
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value.trim() || '';
  if (!gsheetState.enabled && (!webAppUrl || !webAppUrl.startsWith('http'))) {
    showToast('Vui lòng dán đường link Web App Google Sheet trước khi bật!', 'warning');
    document.getElementById('inputGsheetWebAppUrl')?.focus();
    return;
  }

  const newState = !gsheetState.enabled;
  gsheetState.enabled = newState;
  gsheetState.webAppUrl = webAppUrl;
  gsheetState.intervalMinutes = Number(document.getElementById('selectGsheetInterval')?.value) || 5;
  gsheetState.maThuNgan = document.getElementById('selectGsheetCollector')?.value || '970438022';

  try {
    const res = await fetch('/api/gach-no/gsheet-config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        enabled: newState,
        webAppUrl: gsheetState.webAppUrl,
        intervalMinutes: gsheetState.intervalMinutes,
        maThuNgan: gsheetState.maThuNgan
      })
    });
    const data = await res.json();
    updateGsheetUIStatus(data.config);

    if (newState) {
      showToast(`Đã BẬT tự động cập nhật Google Sheet Realtime mỗi ${gsheetState.intervalMinutes} phút!`, 'success');
      // Chạy 1 lần đầu ngay lập tức
      syncGsheetNow();
    } else {
      showToast('Đã TẮT tự động cập nhật Google Sheet.', 'info');
    }
  } catch (err) {
    showToast('Lỗi lưu cấu hình: ' + err.message, 'error');
  }
};

// Bấm Đồng Bộ Ngay Lập Tức (Sync Now)
window.syncGsheetNow = async function () {
  const btn = document.getElementById('btnSyncGsheetNow');
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value.trim() || gsheetState.webAppUrl;
  const maThuNgan = document.getElementById('selectGsheetCollector')?.value || gsheetState.maThuNgan || '970438022';

  if (!webAppUrl || !webAppUrl.startsWith('http')) {
    showToast('Vui lòng dán đường link Web App Google Apps Script trước!', 'warning');
    document.getElementById('inputGsheetWebAppUrl')?.focus();
    return;
  }

  btn.disabled = true;
  const originalHtml = btn.innerHTML;
  btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG ĐỒNG BỘ...</span>';

  try {
    const res = await fetch('/api/gach-no/gsheet-sync-now', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ webAppUrl, maThuNgan })
    });
    const data = await res.json();

    if (!res.ok || data.error) {
      throw new Error(data.error || 'Đồng bộ thất bại');
    }

    if (data.summary && data.summary.running) {
      showToast('Hệ thống đang thực hiện một đợt đồng bộ khác dở dang, vui lòng chờ trong giây lát...', 'info');
      return;
    }

    const s = data.summary;
    updateGsheetUIStatus(data.config);
    renderGsheetHistoryTable();

    if (s && s.totalSheetsProcessed !== undefined) {
      const popCount = s.populatedSheets ? s.populatedSheets.length : 0;
      const recCount = s.reconciledSheets ? s.reconciledSheets.length : 0;
      showToast(
        `🎉 Tự nhận diện & đối soát thành công ${s.totalSheetsProcessed} sheet! (Đã điền ${popCount} sheet trắng · Đã đối soát ${recCount} sheet có sẵn) · Còn nợ: ${s.grandUnpaidCount} KH (${s.grandUnpaidAmountFormatted})`,
        'success'
      );
    } else if (s && s.totalCustomers !== undefined) {
      showToast(
        `Đồng bộ Google Sheet thành công! Đã cập nhật ${s.totalCustomers} khách hàng: ${s.paidCount} ĐÃ NỘP (${s.paidPercentage}%) · ${s.unpaidCount} CÒN NỢ`,
        'success'
      );
    } else {
      showToast('Đồng bộ Google Sheet thành công!', 'success');
    }
  } catch (err) {
    if (err.message && err.message.includes('Failed to fetch')) {
      showToast('Không kết nối được tới máy chủ dịch vụ (Port 3344). Hãy kiểm tra file Chay_Tu_Dong_Duyet_No.bat đang chạy và truy cập bằng đường dẫn http://localhost:3344 hoặc http://10.47.17.73:3344!', 'error');
    } else {
      showToast('Lỗi đồng bộ Google Sheet: ' + err.message, 'error');
    }
  } finally {
    btn.disabled = false;
    btn.innerHTML = originalHtml;
  }
};

// Yêu cầu máy chủ thiết kế và tô màu cho TẤT CẢ CÁC XÃ trong Google Sheet
window.redesignAllGsheetUI = async function () {
  const btn = document.getElementById('btnRedesignAllSheets');
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value?.trim();

  if (!webAppUrl || !webAppUrl.startsWith('http')) {
    showToast('Vui lòng dán link Web App Google Sheet trước khi thiết kế!', 'warning');
    return;
  }

  if (btn) {
    btn.disabled = true;
    btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG FORMAT TOÀN BỘ CÁC XÃ...</span>';
  }

  showToast('⏳ Đang thiết kế, tạo thẻ Card KPI và tô màu đỏ/xanh cho tất cả các xã...', 'info');

  try {
    const res = await fetch('/api/gach-no/gsheet-redesign-all', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ webAppUrl })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Thiết kế tất cả thất bại');
    }

    showToast(`🎉 HOÀN THÀNH! ${data.result?.message || 'Đã định dạng và đánh dấu màu nợ cho toàn bộ các xã!'}`, 'success');
  } catch (err) {
    if (err.message && err.message.includes('Action không hợp lệ')) {
      showToast('Apps Script hiện tại của bạn chưa có chức năng này. Hãy bấm "Sao Chép Mã Google Apps Script" ở dưới, dán vào Apps Script và Triển khai New Version nhé!', 'warning');
    } else {
      showToast('Lỗi thiết kế toàn bộ: ' + err.message, 'error');
    }
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = '<i class="fa-solid fa-wand-magic-sparkles"></i> <span>ĐÁNH DẤU MÀU TẤT CẢ CÁC XÃ</span>';
    }
  }
};

// Yêu cầu máy chủ thiết kế lại toàn bộ giao diện Google Sheet chuyên nghiệp
window.redesignGsheetUI = async function () {
  const btn = document.getElementById('btnRedesignSheet');
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value?.trim();

  if (!webAppUrl || !webAppUrl.startsWith('http')) {
    showToast('Vui lòng dán link Web App Google Sheet trước khi thiết kế!', 'warning');
    return;
  }

  if (btn) {
    btn.disabled = true;
    btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG THIẾT KẾ LẠI...</span>';
  }

  try {
    const res = await fetch('/api/gach-no/gsheet-redesign', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ webAppUrl })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Thiết kế lại thất bại');
    }

    showToast('🎉 ĐÃ THIẾT KẾ LẠI SHEET THÀNH CÔNG! Đã đóng băng tiêu đề, tô màu dòng, căn lề và tạo Card KPI!', 'success');
  } catch (err) {
    if (err.message && err.message.includes('Action không hợp lệ')) {
      showToast('Apps Script hiện tại của bạn là phiên bản cũ. Hãy bấm "Sao Chép Mã Apps Script Mới", dán đè vào Apps Script và Triển khai New Version nhé!', 'warning');
    } else if (err.message && err.message.includes('Failed to fetch')) {
      showToast('Không kết nối được server (Port 3344)! Hãy kiểm tra server đang chạy.', 'error');
    } else {
      showToast('Lỗi thiết kế sheet: ' + err.message, 'error');
    }
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = '<i class="fa-solid fa-palette"></i> <span>THIẾT KẾ LẠI SHEET ĐẸP</span>';
    }
  }
};

// Yêu cầu tạo riêng 1 Tab/Form theo dõi độc lập 100%
window.createIsolatedTabUI = async function () {
  const btn = document.getElementById('btnCreateIsolatedTab');
  const webAppUrl = document.getElementById('inputGsheetWebAppUrl')?.value?.trim();

  if (!webAppUrl || !webAppUrl.startsWith('http')) {
    showToast('Vui lòng dán link Web App Google Sheet trước khi tạo tab!', 'warning');
    return;
  }

  if (btn) {
    btn.disabled = true;
    btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG TẠO TAB ĐỘC LẬP...</span>';
  }

  try {
    const res = await fetch('/api/gach-no/gsheet-create-tab', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ webAppUrl })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Tạo tab thất bại');
    }

    showToast('🎉 ĐÃ TẠO TAB "TheoDoi_GachNo_Realtime" THÀNH CÔNG! Từ bây giờ bot chỉ cập nhật vào tab này, sheet bạn đang làm việc được giữ nguyên 100% độc lập!', 'success');
    // Kích hoạt đồng bộ ngay vào tab mới
    setTimeout(() => {
      syncGsheetNow();
    }, 1000);
  } catch (err) {
    if (err.message && (err.message.includes('phiên bản cũ') || err.message.includes('Action không hợp lệ') || err.message.includes('Tập lệnh đã hoàn thành'))) {
      showToast(err.message, 'warning', 10000);
    } else {
      showToast('Lỗi tạo tab: ' + err.message, 'error');
    }
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = '<i class="fa-solid fa-layer-group"></i> <span>TẠO FORM / TAB ĐỘC LẬP</span>';
    }
  }
};

// Sao chép mã Google Apps Script 1 chạm
window.copyGoogleAppsScriptCode = function () {
  if (!gsheetState.scriptCode) return;
  navigator.clipboard.writeText(gsheetState.scriptCode).then(() => {
    showToast('Đã sao chép toàn bộ mã Google Apps Script vào bộ nhớ tạm (Clipboard)!', 'success');
  }).catch(() => {
    // Fallback
    const textarea = document.createElement('textarea');
    textarea.value = gsheetState.scriptCode;
    document.body.appendChild(textarea);
    textarea.select();
    document.execCommand('copy');
    document.body.removeChild(textarea);
    showToast('Đã sao chép mã Google Apps Script thành công!', 'success');
  });
};

// Hiển thị bảng nhật ký lịch sử đồng bộ Google Sheet
function renderGsheetHistoryTable() {
  const tbody = document.getElementById('gsheetHistoryTableBody');
  if (!tbody) return;

  const history = gsheetState.syncHistory || [];
  if (history.length === 0) {
    tbody.innerHTML = `<tr><td colspan="7" class="empty-cell">Chưa có lượt đồng bộ Google Sheet nào được ghi nhận. Bấm "Đồng Bộ Ngay Bây Giờ" để kích hoạt lần đầu.</td></tr>`;
    return;
  }

  tbody.innerHTML = history
    .slice(0, 15)
    .map((item, idx) => {
      const amountStr = Number(item.amount || 0).toLocaleString('vi-VN') + ' ₫';
      const isMulti = item.type === 'SMART_AUTO_DETECT' || item.processedSheets !== undefined;
      const totalCol = isMulti
        ? `<b>${item.processedSheets || item.total || 0}</b> Sheet`
        : `<b>${item.total || 0}</b> KH`;
      const noteCol = isMulti
        ? `<span style="color:#2563eb;font-weight:700;"><i class="fa-solid fa-robot"></i> Điền ${item.populated || 0} · Đối soát ${item.reconciled || 0}</span>`
        : `<span style="color:#16a34a;font-weight:700;"><i class="fa-solid fa-circle-check"></i> Thành công</span>`;

      return `<tr>
        <td class="text-center" style="font-weight:700;color:#64748b;">${idx + 1}</td>
        <td><b>${escapeHtml(item.time)}</b></td>
        <td class="text-center">${totalCol}</td>
        <td class="text-center"><span class="badge-status-paid"><i class="fa-solid fa-check"></i> ${item.paid || 0} KH</span></td>
        <td class="text-center"><span class="badge-status-unpaid"><i class="fa-solid fa-triangle-exclamation"></i> ${item.unpaid || 0} KH</span></td>
        <td class="text-right text-danger-bold">${amountStr}</td>
        <td>${noteCol}</td>
      </tr>`;
    })
    .join('');
}

// Lấy dữ liệu trực tiếp từ đường link Google Sheet và đối soát ngay
window.syncDirectSheetUrl = async function () {
  const inputEl = document.getElementById('inputDirectSheetUrl');
  const btn = document.getElementById('btnSyncDirectSheetUrl');
  const sheetUrl = inputEl ? inputEl.value.trim() : '';

  if (!sheetUrl || !sheetUrl.startsWith('http')) {
    showToast('Vui lòng nhập đường link Google Sheet hợp lệ!', 'warning');
    if (inputEl) inputEl.focus();
    return;
  }

  btn.disabled = true;
  const originalHtml = btn.innerHTML;
  btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>Đang kéo Google Sheet & Đối soát...</span>';

  try {
    const maThuNgan = recState.selectedCollector || '970438022';
    const res = await fetch('/api/gach-no/sync-by-sheet-url', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        sheetUrl,
        maThuNgan,
        maDviQly: 'PA23PT'
      })
    });

    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Đối soát qua link Google Sheet thất bại');
    }

    recState.reconciliationResult = data;
    recState.fileName = `${data.sheetName || 'GoogleSheet'}.xlsx`;

    const stats = data.stats;
    document.getElementById('kpiRecTotal').textContent = stats.totalCustomers + ' KH';
    document.getElementById('kpiRecSubtotal').textContent = `Google Sheet: ${data.sheetName || 'Trực tiếp'}`;

    document.getElementById('kpiRecPaid').textContent = stats.paidCount + ' KH';
    document.getElementById('kpiRecPaidPercent').textContent = `Tỷ lệ đã nộp: ${stats.paidPercentage}%`;

    document.getElementById('kpiRecUnpaid').textContent = stats.unpaidCount + ' KH';
    document.getElementById('kpiRecUnpaidPercent').textContent = `Tỷ lệ còn nợ: ${stats.unpaidPercentage}%`;

    document.getElementById('kpiRecUnpaidAmount').textContent = stats.totalUnpaidAmountFormatted;

    document.getElementById('recTabCountAll').textContent = stats.totalCustomers;
    document.getElementById('recTabCountPaid').textContent = stats.paidCount;
    document.getElementById('recTabCountUnpaid').textContent = stats.unpaidCount;

    document.getElementById('recResultsSection').style.display = 'block';

    recState.currentPage = 1;
    renderRecTable();

    showToast(
      `Đã lấy Google Sheet thành công! ${stats.totalCustomers} KH: ${stats.paidCount} ĐÃ NỘP TIỀN (${stats.paidPercentage}%) · ${stats.unpaidCount} CÒN NỢ`,
      'success'
    );
  } catch (err) {
    if (err.message && err.message.includes('Failed to fetch')) {
      showToast('Không kết nối được tới máy chủ dịch vụ (Port 3344). Hãy kiểm tra file Chay_Tu_Dong_Duyet_No.bat đang chạy và truy cập bằng đường dẫn http://localhost:3344 hoặc http://10.47.17.73:3344!', 'error');
    } else {
      showToast('Lỗi đối soát link Google Sheet: ' + err.message, 'error');
    }
  } finally {
    btn.disabled = false;
    btn.innerHTML = originalHtml;
  }
};

// ============================================================================
// TRÍCH XUẤT NỢ TOÀN BỘ CÁC XÃ (ĐA SHEET TOÀN HUYỆN PHÙ TIÊN)
// ============================================================================

window.exportAllCommunesExcel = async function () {
  const btn = document.getElementById('btnExportAllCommunes');
  const originalHtml = btn ? btn.innerHTML : '';
  if (btn) {
    btn.disabled = true;
    btn.innerHTML = '<i class="fa-solid fa-spinner fa-spin"></i> <span>ĐANG QUÉT 45 XÃ KHO NỢ & TẠO FILE...</span>';
  }

  showToast('⏳ Đang kết nối Kho Nợ EVNNPC để quét dữ liệu toàn bộ các xã Phù Tiên (mất khoảng 8-10 giây)...', 'info');

  try {
    const res = await fetch('/api/gach-no/export-all-communes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ maDviQly: 'PA23PT' })
    });
    const data = await res.json();
    if (!res.ok || data.error) {
      throw new Error(data.error || 'Trích xuất thất bại');
    }

    showToast(`🎉 THÀNH CÔNG! Đã trích xuất ${data.totalCommunesWithDebt} xã có nợ (${data.totalCustomers} KH, tổng nợ: ${data.totalAmountFormatted}). Đang tự động tải file về máy...`, 'success');

    // Tự động tải file
    const downloadLink = document.createElement('a');
    downloadLink.href = data.downloadUrl;
    downloadLink.download = data.fileName;
    document.body.appendChild(downloadLink);
    downloadLink.click();
    document.body.removeChild(downloadLink);

    // Cập nhật bảng xếp hạng nếu đang mở
    renderCommunesRankingUI(data);
  } catch (err) {
    showToast('Lỗi trích xuất tất cả các xã: ' + err.message, 'error');
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.innerHTML = originalHtml;
    }
  }
};

let cachedCommunesRankingData = null;

window.toggleCommunesRankingTable = async function () {
  const panel = document.getElementById('communesRankingPanel');
  if (!panel) return;

  if (panel.style.display === 'none') {
    panel.style.display = 'block';
    if (!cachedCommunesRankingData) {
      await loadCommunesRanking();
    }
  } else {
    panel.style.display = 'none';
  }
};

async function loadCommunesRanking() {
  const tbody = document.getElementById('tblCommunesRankingBody');
  const lblSummary = document.getElementById('lblCommunesTotalSummary');
  if (tbody) tbody.innerHTML = `<tr><td colspan="7" style="padding: 16px; text-align: center; color: #cbd5e1;"><i class="fa-solid fa-spinner fa-spin"></i> Đang tải dữ liệu 45 xã từ Kho Nợ...</td></tr>`;

  try {
    const res = await fetch('/api/gach-no/export-all-communes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ maDviQly: 'PA23PT' })
    });
    const data = await res.json();
    if (!res.ok || data.error) throw new Error(data.error);

    cachedCommunesRankingData = data;
    renderCommunesRankingUI(data);
  } catch (err) {
    if (tbody) tbody.innerHTML = `<tr><td colspan="7" style="padding: 16px; text-align: center; color: #fca5a5;">Lỗi tải danh sách: ${escapeHtml(err.message)}</td></tr>`;
  }
}

function renderCommunesRankingUI(data) {
  const tbody = document.getElementById('tblCommunesRankingBody');
  const lblSummary = document.getElementById('lblCommunesTotalSummary');
  if (!tbody || !data) return;

  if (lblSummary) {
    lblSummary.textContent = `Tổng cộng: ${data.totalCommunesWithDebt} xã có nợ · ${data.totalCustomers} KH · ${data.totalAmountFormatted}`;
  }

  const list = (data.communesSummary || []).filter(c => c.invoices > 0);
  if (list.length === 0) {
    tbody.innerHTML = `<tr><td colspan="7" style="padding: 16px; text-align: center; color: #86efac;">Hiện không có xã nào còn nợ!</td></tr>`;
    return;
  }

  let html = '';
  list.forEach((item, idx) => {
    const safeCode = escapeHtml(item.code || '');
    const safeName = escapeHtml(item.name || '');
    const safeAmount = escapeHtml(item.amountFormatted || '');
    html += `
      <tr style="border-bottom: 1px solid rgba(255,255,255,0.08); transition: background 0.2s;" onmouseover="this.style.background='rgba(255,255,255,0.08)'" onmouseout="this.style.background='transparent'">
        <td style="padding: 9px 12px; text-align: center; font-weight: 700; color: #94a3b8;">${idx + 1}</td>
        <td style="padding: 9px 12px; font-family: monospace; color: #93c5fd;">${safeCode}</td>
        <td style="padding: 9px 12px; font-weight: 700; color: #ffffff;">${safeName}</td>
        <td style="padding: 9px 12px; text-align: right; color: #f8fafc;">${Number(item.customers || 0).toLocaleString('vi-VN')} KH</td>
        <td style="padding: 9px 12px; text-align: right; color: #f8fafc;">${Number(item.invoices || 0).toLocaleString('vi-VN')} HĐ</td>
        <td style="padding: 9px 12px; text-align: right; font-weight: 700; color: #fca5a5;">${safeAmount}</td>
        <td style="padding: 9px 12px; text-align: center;">
          <button data-commune-code="${safeCode}" data-commune-name="${safeName}" style="background: rgba(37, 99, 235, 0.35); border: 1px solid rgba(59, 130, 246, 0.5); color: #bfdbfe; padding: 4px 10px; border-radius: 6px; font-size: 11.5px; cursor: pointer;">
            <i class="fa-solid fa-arrows-rotate"></i> Chọn Đối Soát
          </button>
        </td>
      </tr>
    `;
  });

  tbody.innerHTML = html;
  tbody.querySelectorAll('button[data-commune-code]').forEach((btn) => {
    btn.addEventListener('click', () => {
      selectCommuneForGsheet(btn.dataset.communeCode || '', btn.dataset.communeName || '');
    });
  });
}

window.selectCommuneForGsheet = function (code, name) {
  const selectCol = document.getElementById('selectGsheetCollector');
  if (selectCol) {
    let opt = Array.from(selectCol.options).find(o => o.value === code);
    if (!opt) {
      opt = document.createElement('option');
      opt.value = code;
      opt.textContent = `${name} (${code})`;
      selectCol.appendChild(opt);
    }
    selectCol.value = code;
    saveGsheetConfigFromUI();
    showToast(`Đã chuyển xã đối soát sang "${name}" (${code})!`, 'success');
    switchRecSubMode('GSHEET');
    document.getElementById('recModeGsheet')?.scrollIntoView({ behavior: 'smooth' });
  }
};

import { getAdminToken, resetApiBaseUrl, resolveApiBaseUrl, setAdminToken, setApiBaseUrl } from '../config.js';
import { dashboardApi } from './api.js';
import { invalidateRenderCaches, renderApiPill, renderJobsTable, renderQuickMap, renderState } from './render.js';
import { showToast } from './utils.js';

let currentState = null;
let quickMapOpen = false;
let settingsOpen = false;
let logsOpen = false;
let statusFilter = 'ALL';
let searchQuery = '';
let activeMenuJobId = null;

function renderCurrentView() {
  if (!currentState) return;
  renderState(currentState, { quickMapOpen, statusFilter, searchQuery });
}

async function loadState() {
  try {
    const data = await dashboardApi.getState();
    currentState = data;
    renderCurrentView();
  } catch (err) {
    renderApiPill({ connected: false, errorMessage: err.message });
    console.error(err);
  }
}

function closeAllModals() {
  for (const id of ['loginModal', 'editModal', 'apiModal', 'stateCustomerModal', 'addJobModal']) {
    document.getElementById(id)?.classList.remove('open');
  }
  quickMapOpen = false;
}

function openAddModal(openQuickMap = false) {
  document.getElementById('addJobModal').classList.add('open');
  setAddModalMode(openQuickMap);
}

function closeAddModal() {
  document.getElementById('addJobModal').classList.remove('open');
  quickMapOpen = false;
}

function setAddModalMode(showQuickMap) {
  quickMapOpen = Boolean(showQuickMap);
  document.getElementById('singleAddPane').style.display = quickMapOpen ? 'none' : 'block';
  document.getElementById('quickMapPanel').classList.toggle('open', quickMapOpen);
  document.getElementById('tabAddSingle').classList.toggle('active', !quickMapOpen);
  document.getElementById('btnToggleQuickMap').classList.toggle('active', quickMapOpen);
  if (quickMapOpen && currentState) {
    invalidateRenderCaches();
    renderQuickMap(currentState.collectors || [], currentState.jobs || [], true);
  }
}

function toggleSettingsDrawer() {
  settingsOpen = !settingsOpen;
  document.getElementById('settingsDrawer').classList.toggle('open', settingsOpen);
  const btn = document.getElementById('btnToggleSettings');
  btn.classList.toggle('active', settingsOpen);
  btn.setAttribute('aria-expanded', String(settingsOpen));
}

function toggleLogsDrawer() {
  logsOpen = !logsOpen;
  document.getElementById('logDrawer').classList.toggle('open', logsOpen);
  const btn = document.getElementById('btnToggleLogs');
  btn.setAttribute('aria-expanded', String(logsOpen));
  document.getElementById('logToggleLabel').textContent = logsOpen ? 'Thu gọn ▴' : 'Mở rộng ▾';
}

function openRowMenu(jobId, anchorEl) {
  const menu = document.getElementById('rowActionMenu');
  if (!menu) return;

  if (activeMenuJobId === jobId && menu.classList.contains('open')) {
    closeRowMenu();
    return;
  }

  const job = (currentState?.jobs || []).find((j) => j.id === jobId);
  if (!job) return;

  activeMenuJobId = jobId;
  const toggleBtn = document.getElementById('menuItemToggle');
  if (toggleBtn) {
    toggleBtn.textContent = job.enabled ? 'Tạm tắt tự động' : 'Bật lại tự động';
  }
  const resetBtn = menu.querySelector('[data-menu-action="reset"]');
  if (resetBtn) {
    resetBtn.disabled = Boolean(currentState?.isSyncing);
  }

  menu.classList.add('open');
  menu.setAttribute('aria-hidden', 'false');

  const rect = anchorEl.getBoundingClientRect();
  const menuW = menu.offsetWidth || 170;
  const menuH = menu.offsetHeight || 150;
  const left = Math.max(8, Math.min(rect.right - menuW, window.innerWidth - menuW - 8));
  const top =
    rect.bottom + 6 + menuH <= window.innerHeight
      ? rect.bottom + 6
      : Math.max(8, rect.top - menuH - 6);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
}

function closeRowMenu() {
  const menu = document.getElementById('rowActionMenu');
  if (!menu) return;
  menu.classList.remove('open');
  menu.setAttribute('aria-hidden', 'true');
  activeMenuJobId = null;
}

function openLoginModal() {
  if (currentState?.khonoSession?.username) {
    document.getElementById('inpLoginUser').value = currentState.khonoSession.username;
  }
  document.getElementById('inpLoginPass').value = '';
  document.getElementById('loginModal').classList.add('open');
}

function closeLoginModal() {
  document.getElementById('loginModal').classList.remove('open');
}

async function doKhonoLogin() {
  const username = document.getElementById('inpLoginUser').value.trim();
  const password = document.getElementById('inpLoginPass').value;
  const btn = document.getElementById('btnDoLogin');
  btn.disabled = true;
  btn.textContent = 'Đang đăng nhập...';
  try {
    await dashboardApi.loginKhono(username, password);
    closeLoginModal();
    showToast('Đăng nhập Kho Nợ thành công!');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Đăng nhập';
  }
}

function openApiModal() {
  document.getElementById('inpApiBase').value = resolveApiBaseUrl();
  document.getElementById('inpAdminToken').value = getAdminToken();
  document.getElementById('apiModal').classList.add('open');
}

function closeApiModal() {
  document.getElementById('apiModal').classList.remove('open');
}

async function saveApiBase() {
  const raw = document.getElementById('inpApiBase').value;
  try {
    setApiBaseUrl(raw);
    setAdminToken(document.getElementById('inpAdminToken').value);
    closeApiModal();
    invalidateRenderCaches();
    showToast('Đã cập nhật địa chỉ Backend API.');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  }
}

async function useSameOriginApi() {
  resetApiBaseUrl();
  document.getElementById('inpApiBase').value = '';
  closeApiModal();
  invalidateRenderCaches();
  showToast('Đã chuyển sang API cùng nguồn.');
  await loadState();
}

async function launchChrome() {
  try {
    await dashboardApi.launchChrome();
    showToast('Đã khởi động Chromium CDP (cổng 9223).');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  }
}

function onSelectCollector() {
  const sel = document.getElementById('selCollector');
  const code = sel.value;
  if (!code) return;
  document.getElementById('inpMaThuNgan').value = code;
  const label = sel.options[sel.selectedIndex]?.dataset?.name || '';
  if (label) document.getElementById('inpName').value = label;
}

function openStateCustomerModal() {
  const cfg = currentState?.config || {};
  document.getElementById('inpStateCustomerCodes').value = (cfg.stateCustomerCodes || []).join('\n');
  document.getElementById('inpStateKeywords').value = (cfg.stateKeywords || []).join('\n');
  document.getElementById('inpStateExcludedCodes').value = (cfg.stateExcludedCodes || []).join('\n');
  document.getElementById('stateCustomerModal').classList.add('open');
}

function closeStateCustomerModal() {
  document.getElementById('stateCustomerModal').classList.remove('open');
}

function parseRuleInputLines(value) {
  return String(value || '')
    .split(/[\r\n,;]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

async function saveStateCustomerRules() {
  const btn = document.getElementById('btnSaveStateRules');
  btn.disabled = true;
  try {
    await dashboardApi.saveSettings({
      stateCustomerCodes: parseRuleInputLines(document.getElementById('inpStateCustomerCodes').value),
      stateKeywords: parseRuleInputLines(document.getElementById('inpStateKeywords').value),
      stateExcludedCodes: parseRuleInputLines(document.getElementById('inpStateExcludedCodes').value)
    });
    closeStateCustomerModal();
    showToast('Đã lưu bộ lọc khách hàng Nhà nước / Kho bạc.');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  } finally {
    btn.disabled = false;
  }
}

async function saveSettings() {
  try {
    await dashboardApi.saveSettings({
      autoSyncEnabled: document.getElementById('chkAutoSync').checked,
      intervalSeconds: Number(document.getElementById('selInterval').value),
      stateOnlyIntervalMinutes: Number(document.getElementById('selStateOnlyInterval').value),
      chromeWorkers: Number(document.getElementById('selChromeWorkers').value),
      alwaysUpdate: document.getElementById('chkAlwaysUpdate').checked
    });
    showToast('Đã lưu cấu hình đồng bộ.');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  }
}

async function addJob(syncImmediately) {
  const maThuNgan = document.getElementById('inpMaThuNgan').value.trim();
  const name = document.getElementById('inpName').value.trim();
  const sheetUrl = document.getElementById('inpSheetUrl').value.trim();
  const sheetName = document.getElementById('inpSheetName').value.trim();

  if (!maThuNgan || !sheetUrl) {
    return showToast('Vui lòng nhập Mã thu ngân viên và Link Google Sheet!', true);
  }
  try {
    const res = await dashboardApi.addOrUpsertJob({
      maThuNgan,
      name,
      sheetUrl,
      sheetName,
      enabled: true
    });
    document.getElementById('inpSheetUrl').value = '';
    document.getElementById('inpSheetName').value = '';
    closeAddModal();
    showToast(`Đã thêm "${res.job.name}"!`);
    await loadState();
    if (syncImmediately && res.job?.id) {
      await syncJob(res.job.id, false);
    }
  } catch (err) {
    showToast(err.message, true);
  }
}

async function syncJob(id, forceRewriteBlank = false) {
  if (forceRewriteBlank && !confirm('Xóa sạch tab và nạp lại toàn bộ danh sách CÒN NỢ mới nhất từ Kho Nợ?')) {
    return;
  }
  showToast(forceRewriteBlank ? 'Đang nạp lại dữ liệu từ đầu...' : 'Đang đồng bộ Google Sheet...');
  try {
    const res = await dashboardApi.syncJob(id, { forceRewriteBlank, alwaysUpdate: true });
    const waitMin = Number(currentState?.config?.stateOnlyIntervalMinutes ?? 30);
    const act =
      res.job?.lastStatus === 'ZERO_DEBT'
        ? 'Xã đã hết nợ (= 0) — đã tạm dừng (sẽ tự chạy lại khi phát sinh nợ mới)!'
        : res.job?.lastStatus === 'STATE_ONLY'
          ? waitMin === 0
            ? 'Xã chỉ còn khách hàng Nhà nước/Kho bạc — đã tạm dừng (chờ bấm tay)!'
            : `Xã chỉ còn khách hàng Nhà nước/Kho bạc — chuyển sang chờ dài ${waitMin} phút/lượt!`
          : res.result?.action === 'POPULATED_BLANK'
            ? 'Đã kéo dữ liệu vào Sheet trắng!'
            : 'Đồng bộ thành công!';
    showToast(act);
  } catch (err) {
    showToast(err.message, true);
  } finally {
    await loadState();
  }
}

async function toggleJob(id, enabled) {
  try {
    await dashboardApi.updateJob(id, { enabled });
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  }
}

async function deleteJob(id, name) {
  if (!confirm(`Xóa "${name}" khỏi danh sách theo dõi? (File Google Sheet của bạn vẫn giữ nguyên)`)) return;
  try {
    await dashboardApi.deleteJob(id);
    showToast('Đã xóa khỏi danh sách.');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  }
}

async function syncAllNow() {
  const btn = document.getElementById('btnSyncAll');
  btn.disabled = true;
  showToast('Đang đồng bộ tất cả các xã đang bật...');
  try {
    const res = await dashboardApi.syncAll({ alwaysUpdate: false });
    const s = res.summary || {};
    if (s.total === 0) {
      showToast('Chưa có xã nào đang bật tự động.');
    } else if (s.resumedFromZeroDebt > 0 || s.resumedFromStateOnly > 0) {
      const resumed = (s.resumedFromZeroDebt || 0) + (s.resumedFromStateOnly || 0);
      showToast(`Hoàn tất: ${s.ok || 0}/${s.total || 0} xã (${resumed} xã có biến động nợ mới đã tự chạy lại).`);
    } else if (s.allZeroDebt) {
      showToast(`Tất cả ${s.total} xã đang bật đều hết nợ (= 0) — đang chờ phát sinh nợ mới.`);
    } else if (s.stoppedZeroDebt > 0 || s.stoppedStateOnly > 0) {
      const parts = [];
      if (s.stoppedZeroDebt > 0) parts.push(`${s.stoppedZeroDebt} xã hết nợ (= 0)`);
      if (s.stoppedStateOnly > 0) parts.push(`${s.stoppedStateOnly} xã chỉ còn KH Nhà nước/Kho bạc`);
      showToast(`Hoàn tất: ${s.ok || 0}/${s.total || 0} xã (${parts.join(', ')} đã chuyển sang tạm dừng/chờ dài).`);
    } else {
      showToast(`Hoàn tất: ${s.ok || 0}/${s.total || 0} xã thành công.`);
    }
  } catch (err) {
    showToast(err.message, true);
  } finally {
    btn.disabled = false;
    await loadState();
  }
}

function openEditModal(jobId) {
  const job = (currentState?.jobs || []).find((j) => j.id === jobId);
  if (!job) return;
  document.getElementById('editJobId').value = job.id;
  document.getElementById('editName').value = job.name || '';
  document.getElementById('editMaThuNgan').value = job.maThuNgan || '';
  document.getElementById('editSheetUrl').value = job.sheetUrl || '';
  document.getElementById('editSheetName').value = job.sheetName || '';
  document.getElementById('editModal').classList.add('open');
}

function closeEditModal() {
  document.getElementById('editModal').classList.remove('open');
}

async function saveEditJob() {
  const id = document.getElementById('editJobId').value;
  const name = document.getElementById('editName').value.trim();
  const maThuNgan = document.getElementById('editMaThuNgan').value.trim();
  const sheetUrl = document.getElementById('editSheetUrl').value.trim();
  const sheetName = document.getElementById('editSheetName').value.trim();
  if (!maThuNgan || !sheetUrl) {
    return showToast('Vui lòng nhập đầy đủ Mã thu ngân viên và Link Google Sheet!', true);
  }
  const btn = document.getElementById('btnSaveEdit');
  btn.disabled = true;
  try {
    await dashboardApi.updateJob(id, { name, maThuNgan, sheetUrl, sheetName });
    closeEditModal();
    showToast('Đã cập nhật link Google Sheet!');
    await loadState();
  } catch (err) {
    showToast(err.message, true);
  } finally {
    btn.disabled = false;
  }
}

async function quickAssignCommune(maThuNgan, syncNow) {
  const col = (currentState?.collectors || []).find((c) => c.userName === maThuNgan);
  const name = col?.hoTen || `Xã ${maThuNgan}`;
  const inputEl = document.getElementById(`qm_url_${maThuNgan}`);
  const sheetUrl = (inputEl?.value || '').trim();
  if (!sheetUrl) {
    return showToast(`Vui lòng dán link Google Sheet cho ${name}!`, true);
  }
  try {
    const res = await dashboardApi.addOrUpsertJob({
      maThuNgan,
      name,
      sheetUrl,
      sheetName: '',
      enabled: true,
      upsertByCollector: true
    });
    showToast(res.updated ? `Đã cập nhật link sheet cho ${name}!` : `Đã gắn sheet riêng cho ${name}!`);
    invalidateRenderCaches();
    await loadState();
    if (syncNow && res.job?.id) {
      await syncJob(res.job.id, false);
    }
  } catch (err) {
    showToast(err.message, true);
  }
}

function bindEvents() {
  document.getElementById('btnKhonoStatus').addEventListener('click', openLoginModal);
  document.getElementById('btnChromeStatus').addEventListener('click', launchChrome);
  document.getElementById('btnApiConfig').addEventListener('click', openApiModal);

  document.getElementById('chkAutoSync').addEventListener('change', saveSettings);
  document.getElementById('selInterval').addEventListener('change', saveSettings);
  document.getElementById('selStateOnlyInterval').addEventListener('change', saveSettings);
  document.getElementById('btnStateCustomerConfig').addEventListener('click', openStateCustomerModal);
  document.getElementById('selChromeWorkers').addEventListener('change', saveSettings);
  document.getElementById('chkAlwaysUpdate').addEventListener('change', saveSettings);
  document.getElementById('btnSyncAll').addEventListener('click', syncAllNow);
  document.getElementById('btnRefreshState').addEventListener('click', loadState);

  document.getElementById('btnToggleSettings').addEventListener('click', toggleSettingsDrawer);
  document.getElementById('btnToggleLogs').addEventListener('click', toggleLogsDrawer);

  document.getElementById('btnOpenAddModal').addEventListener('click', () => openAddModal(false));
  document.getElementById('btnCloseAddModal').addEventListener('click', closeAddModal);
  document.getElementById('tabAddSingle').addEventListener('click', () => setAddModalMode(false));
  document.getElementById('btnToggleQuickMap').addEventListener('click', () => setAddModalMode(true));

  document.getElementById('selCollector').addEventListener('change', onSelectCollector);
  document.getElementById('btnAddJobOnly').addEventListener('click', () => addJob(false));
  document.getElementById('btnAddJobAndSync').addEventListener('click', () => addJob(true));

  document.getElementById('btnCloseLoginModal').addEventListener('click', closeLoginModal);
  document.getElementById('btnCancelLoginModal').addEventListener('click', closeLoginModal);
  document.getElementById('btnDoLogin').addEventListener('click', doKhonoLogin);

  document.getElementById('btnCloseEditModal').addEventListener('click', closeEditModal);
  document.getElementById('btnCancelEditModal').addEventListener('click', closeEditModal);
  document.getElementById('btnSaveEdit').addEventListener('click', saveEditJob);

  document.getElementById('btnCloseApiModal').addEventListener('click', closeApiModal);
  document.getElementById('btnSameOriginApi').addEventListener('click', useSameOriginApi);
  document.getElementById('btnSaveApiBase').addEventListener('click', saveApiBase);

  document.getElementById('btnCloseStateModal').addEventListener('click', closeStateCustomerModal);
  document.getElementById('btnCancelStateModal').addEventListener('click', closeStateCustomerModal);
  document.getElementById('btnSaveStateRules').addEventListener('click', saveStateCustomerRules);

  document.getElementById('inpSearchJobs').addEventListener('input', (e) => {
    searchQuery = e.target.value;
    if (currentState) renderJobsTable(currentState, { statusFilter, searchQuery });
  });

  document.getElementById('statusFilterGroup').addEventListener('click', (e) => {
    const tab = e.target.closest('button[data-filter]');
    if (!tab) return;
    statusFilter = tab.dataset.filter || 'ALL';
    for (const el of document.querySelectorAll('#statusFilterGroup .filter-tab')) {
      el.classList.toggle('active', el === tab);
    }
    if (currentState) renderJobsTable(currentState, { statusFilter, searchQuery });
  });

  document.getElementById('jobsTbody').addEventListener('click', (e) => {
    const menuBtn = e.target.closest('button[data-job-menu]');
    if (menuBtn) {
      e.stopPropagation();
      openRowMenu(menuBtn.dataset.jobMenu, menuBtn);
      return;
    }
    const btn = e.target.closest('button[data-job-action]');
    if (!btn) return;
    const action = btn.dataset.jobAction;
    const id = btn.dataset.id;
    if (action === 'sync') syncJob(id, false);
  });

  document.getElementById('rowActionMenu').addEventListener('click', (e) => {
    const item = e.target.closest('button[data-menu-action]');
    if (!item || !activeMenuJobId) return;
    const id = activeMenuJobId;
    const action = item.dataset.menuAction;
    const job = (currentState?.jobs || []).find((j) => j.id === id);
    closeRowMenu();
    if (!job) return;
    if (action === 'edit') openEditModal(id);
    else if (action === 'toggle') toggleJob(id, !job.enabled);
    else if (action === 'reset') syncJob(id, true);
    else if (action === 'delete') deleteJob(id, job.name || id);
  });

  document.getElementById('quickMapTbody').addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-qm-action]');
    if (!btn) return;
    const action = btn.dataset.qmAction;
    const code = btn.dataset.code;
    quickAssignCommune(code, action === 'save-sync');
  });

  // Đóng menu nổi khi bấm ra ngoài, cuộn hoặc nhấn Escape
  document.addEventListener('click', (e) => {
    const menu = document.getElementById('rowActionMenu');
    if (menu && menu.classList.contains('open') && !menu.contains(e.target)) {
      closeRowMenu();
    }
  });
  window.addEventListener('scroll', closeRowMenu, true);
  window.addEventListener('resize', closeRowMenu);

  // Đóng modal khi bấm nền mờ hoặc nhấn Escape
  for (const backdrop of document.querySelectorAll('.modal-backdrop')) {
    backdrop.addEventListener('click', (e) => {
      if (e.target === backdrop) {
        backdrop.classList.remove('open');
        if (backdrop.id === 'addJobModal') quickMapOpen = false;
      }
    });
  }
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closeRowMenu();
      closeAllModals();
    }
  });
}

bindEvents();
renderApiPill({ connected: true });
loadState();
setInterval(loadState, 3000);

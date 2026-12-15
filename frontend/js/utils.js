let toastTimer = null;

export function showToast(msg, isErr = false) {
  const el = document.getElementById('toast');
  if (!el) return;
  el.textContent = msg;
  el.style.background = isErr ? '#991b1b' : '#0f172a';
  el.classList.add('show');
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 3800);
}

export function escapeHtml(s) {
  return String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatMoney(v) {
  return Number(v || 0).toLocaleString('vi-VN') + ' ₫';
}

export function formatApiLabel(baseUrl) {
  if (!baseUrl) return 'API: Cùng nguồn';
  try {
    const u = new URL(baseUrl);
    return `API: ${u.host}`;
  } catch {
    return `API: ${baseUrl}`;
  }
}

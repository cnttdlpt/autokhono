export const API_STORAGE_KEY = 'khono_dashboard_api_base';
export const ADMIN_TOKEN_STORAGE_KEY = 'khono_admin_token';

export function getAdminToken() {
  try {
    return localStorage.getItem(ADMIN_TOKEN_STORAGE_KEY) || '';
  } catch {
    return '';
  }
}

export function setAdminToken(raw) {
  try {
    localStorage.setItem(ADMIN_TOKEN_STORAGE_KEY, String(raw || '').trim());
  } catch {}
}

export function resetAdminToken() {
  try {
    localStorage.removeItem(ADMIN_TOKEN_STORAGE_KEY);
  } catch {}
}

function normalizeBaseUrl(raw) {
  const val = String(raw || '').trim().replace(/\/+$/, '');
  if (!val) return '';
  try {
    const u = new URL(val);
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return '';
    if (u.username || u.password) return '';
    return u.origin;
  } catch {
    return '';
  }
}

export function resolveApiBaseUrl() {
  // Khong tu dong luu ?api= tu URL ngoai vao localStorage (tranh URL/storage poisoning).
  // Chi ho tro ?api=reset de khoi phuc goi cung nguon.
  try {
    const params = new URLSearchParams(window.location.search);
    const paramApi = params.get('api');
    if (paramApi !== null) {
      const lowered = paramApi.trim().toLowerCase();
      if (lowered === 'same' || lowered === 'reset' || lowered === '') {
        localStorage.removeItem(API_STORAGE_KEY);
      }
    }
  } catch {}

  if (typeof window !== 'undefined' && window.__API_BASE__) {
    const injected = normalizeBaseUrl(window.__API_BASE__);
    if (injected) return injected;
  }

  try {
    const stored = normalizeBaseUrl(localStorage.getItem(API_STORAGE_KEY));
    if (stored) return stored;
  } catch {}

  if (typeof window !== 'undefined' && window.location.protocol === 'file:') {
    return 'http://127.0.0.1:3355';
  }

  // Mac dinh goi cung origin (/api/...), hoat dong ca qua :3355 lan Nginx reverse proxy
  return '';
}

export function setApiBaseUrl(rawUrl) {
  const trimmed = String(rawUrl || '').trim();
  if (!trimmed) {
    resetApiBaseUrl();
    return '';
  }
  const normalized = normalizeBaseUrl(trimmed);
  if (!normalized) {
    throw new Error('URL Backend khong hop le (vi du: http://10.47.17.180:3355).');
  }
  localStorage.setItem(API_STORAGE_KEY, normalized);
  return normalized;
}

export function resetApiBaseUrl() {
  try {
    localStorage.removeItem(API_STORAGE_KEY);
  } catch {}
}

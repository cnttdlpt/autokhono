import { getAdminToken, resolveApiBaseUrl } from '../config.js';

export function buildApiUrl(pathname) {
  const base = resolveApiBaseUrl();
  if (!base) return pathname;
  return `${base}${pathname.startsWith('/') ? pathname : '/' + pathname}`;
}

export async function apiRequest(pathname, opts = {}) {
  const url = buildApiUrl(pathname);
  const adminToken = getAdminToken();
  const res = await fetch(url, {
    ...opts,
    headers: {
      'Content-Type': 'application/json',
      ...(adminToken ? { 'X-Admin-Token': adminToken } : {}),
      ...(opts.headers || {})
    }
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const hint = res.status === 401 ? ' (Kiểm tra lại Mã xác thực quản trị trong mục Cấu hình API)' : '';
    throw new Error((data.error || `HTTP ${res.status}`) + hint);
  }
  return data;
}

export const dashboardApi = {
  health: () => apiRequest('/api/health'),
  getState: () => apiRequest('/api/dashboard/state'),
  loginKhono: (username, password) =>
    apiRequest('/api/dashboard/khono-login', {
      method: 'POST',
      body: JSON.stringify({ username, password })
    }),
  launchChrome: () =>
    apiRequest('/api/dashboard/chrome/launch', {
      method: 'POST',
      body: '{}'
    }),
  saveSettings: (settings) =>
    apiRequest('/api/dashboard/settings', {
      method: 'POST',
      body: JSON.stringify(settings)
    }),
  addOrUpsertJob: (payload) =>
    apiRequest('/api/dashboard/jobs', {
      method: 'POST',
      body: JSON.stringify(payload)
    }),
  updateJob: (id, payload) =>
    apiRequest(`/api/dashboard/jobs/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload)
    }),
  deleteJob: (id) =>
    apiRequest(`/api/dashboard/jobs/${encodeURIComponent(id)}`, {
      method: 'DELETE'
    }),
  syncJob: (id, { forceRewriteBlank = false, alwaysUpdate = true } = {}) =>
    apiRequest(`/api/dashboard/jobs/${encodeURIComponent(id)}/sync`, {
      method: 'POST',
      body: JSON.stringify({ forceRewriteBlank, alwaysUpdate })
    }),
  syncAll: ({ alwaysUpdate = false } = {}) =>
    apiRequest('/api/dashboard/sync-all', {
      method: 'POST',
      body: JSON.stringify({ alwaysUpdate })
    })
};

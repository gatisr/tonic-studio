// Shared helpers: DOM lookup, escaping, storage, the API call, formatting.
export const $ = (sel, root = document) => root.querySelector(sel);
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
export const store = {
  get(k) { try { return localStorage.getItem(k); } catch { return null; } },
  set(k, v) { try { localStorage.setItem(k, v); } catch { /* storage disabled (private mode / iframe) */ } },
  del(k) { try { localStorage.removeItem(k); } catch { /* storage disabled */ } },
};

// ---------- API ----------
export async function api(path, { method = 'GET', json, form } = {}) {
  const opts = { method, headers: {} };
  if (json !== undefined) { opts.body = JSON.stringify(json); opts.headers['Content-Type'] = 'application/json'; }
  if (form) opts.body = form;
  let res;
  try { res = await fetch(path, opts); } catch { throw new Error('Can\'t reach the server. Check that it is running.'); }
  if (!res.ok) {
    let msg = `${res.status} ${res.statusText}`;
    try { msg = (await res.json()).error?.message || msg; } catch { /* non-JSON error body */ }
    throw new Error(msg);
  }
  const type = res.headers.get('Content-Type') || '';
  if (res.status === 204) return null;
  if (type.includes('application/json')) return res.json();
  return res.blob();
}

export function setStatus(el, msg, kind = '') { el.textContent = msg; el.className = `status ${kind}`; }

// ---------- formatting ----------
export function fmtDur(ms) {
  const s = Math.round((ms || 0) / 1000), h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h ? `${h}h ${m}m` : m ? `${m}m ${s % 60}s` : `${s}s`;
}
export const fmtMs = (ms) => (ms < 1000 ? `${ms} ms` : ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : fmtDur(ms));
// Audio length per second of work, e.g. "48×"; '' when unknown.
export const fmtSpeed = (audioMs, workMs) => (workMs > 0 && audioMs > 0 ? `${(audioMs / workMs).toFixed(audioMs < 10 * workMs ? 1 : 0)}×` : '');
export const fmtBytes = (n) => (n >= 1e9 ? `${(n / 1e9).toFixed(2)} GB` : n >= 1e6 ? `${(n / 1e6).toFixed(1)} MB` : n > 0 ? `${Math.max(1, Math.round(n / 1e3))} kB` : '0 kB');

// Autoplay after an await can be blocked (iOS, iframes): say so instead of staying silent.
export function playOr(el, onBlocked) { el.play().catch((e) => { if (e.name === 'NotAllowedError') onBlocked(); }); }

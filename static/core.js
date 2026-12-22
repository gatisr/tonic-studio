// Shared helpers: DOM lookup, escaping, storage, the API call, formatting.
export const $ = (sel, root = document) => root.querySelector(sel);
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
// Resolves once the engines, config and voices are loaded (app.js): every page entry waits for it, so none reads defaults too early.
let bootDone;
export const booted = new Promise((r) => { bootDone = r; });
export const finishBoot = () => bootDone();
// The one writer of form values that survive a reload: user input and programmatic changes both use it.
export const remember = (id, v) => store.set(`form:${id}`, v);
export const store = {
  get(k) { try { return localStorage.getItem(k); } catch (e) { unexpected(known(e)); return null; } },
  set(k, v) { try { localStorage.setItem(k, v); } catch (e) { unexpected(known(e)); /* storage disabled (private mode / iframe) */ } },
  del(k) { try { localStorage.removeItem(k); } catch (e) { unexpected(known(e)); /* storage disabled */ } },
};

// One voice at a time: starting any audio element pauses the others (play does not bubble: capture).
document.addEventListener('play', (e) => document.querySelectorAll('audio').forEach((a) => { if (a !== e.target) a.pause(); }), true);

// ---------- API ----------
// UserError: a message meant for the user (handled). ApiError: a failed API call (also handled).
export class UserError extends Error {}
export class ApiError extends UserError {}
// ROOT RULE: unexpected() logs only PROGRAMMING errors. Code that EXPECTS bad input or a limited environment (a non-audio file, a denied
// microphone, no Clipboard API, disabled storage, a malformed %-escape in server data, an odd-shaped import) checks it explicitly,
// or turns the browser's known error into a UserError with a visible message: known(e, msg). SyntaxError = the user's own JSON/regex.
// EVERY catch handles or rethrows through unexpected() (e2e/static-catch.spec.js enforces it); the e2e guard fails on anything logged.
const EXPECTED = new Set(['EncodingError', 'NotAllowedError', 'NotSupportedError', 'NotFoundError', 'NotReadableError', 'OverconstrainedError', 'SecurityError', 'QuotaExceededError', 'URIError']);
export const known = (e, msg) => (EXPECTED.has(e?.name) ? new UserError(msg ?? e.message) : e);
export function unexpected(e) { if (!(e instanceof UserError) && e?.name !== 'AbortError' && !(e instanceof SyntaxError)) console.error(e); }
const OFFLINE = 'Can\'t reach the server. Check that it is running.';
const BAD_ANSWER = 'The server sent an answer the page cannot read.';
export async function api(path, { method = 'GET', json, form } = {}) {
  const opts = { method, headers: {} };
  if (json !== undefined) { opts.body = JSON.stringify(json); opts.headers['Content-Type'] = 'application/json'; }
  if (form) opts.body = form;
  new Request(path, opts); // validates the call outside the try: a malformed one (a GET with a body) is a programming error, not "offline"
  let res;
  try { res = await fetch(path, opts); } catch (e) { throw new ApiError(OFFLINE, { cause: e }); } // fetch rejects only on a network failure
  try { // the connection can also drop while the body is being read: same "offline" outcome
    if (!res.ok) {
      let msg = `${res.status} ${res.statusText}`;
      try { msg = (await res.json())?.error?.message || msg; } catch (e) { if (e instanceof TypeError) throw e; unexpected(e); /* non-JSON error body (SyntaxError): keep the status text */ }
      throw new ApiError(msg);
    }
    const type = res.headers.get('Content-Type') || '';
    if (res.status === 204) return null;
    if (!type.includes('application/json')) return await res.blob();
    try { return await res.json(); } catch (e) { throw e instanceof SyntaxError ? new ApiError(BAD_ANSWER, { cause: e }) : e; } // a server fault, not the user's own JSON
  } catch (e) { throw e instanceof TypeError ? new ApiError(OFFLINE, { cause: e }) : e; }
}

// The ONE writer of a list the reloader (enginesChanged) redraws: identical markup is not written at all; changed markup carries over
// the focused control, what was typed (into a field whose own value did not change), a chosen file and the open <details>.
// e2e/static-catch.spec.js keeps the other innerHTML writers out of the reloader's files.
const attr = (n) => Object.entries(n.dataset).map(([k, v]) => `[data-${k.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}="${CSS.escape(v)}"]`).join('');
const ROW = 'li[data-id],li[data-name],tr[data-name],details[data-id]';
const owner = (n) => { const r = n.closest(ROW); return r ? `${r.localName}${attr(r)}` : ''; }; // which row a field belongs to: twins in two rows must not swap input
// State is carried by element identity, never by position: id, else the data-* keys inside the row. An element without one gets nothing
// (e2e/both-c34.spec.js fails when a focusable element, <details>, <select> or <input> of a patched container has no unique key).
export const idKey = (a) => (a.id ? `${owner(a)} #${CSS.escape(a.id)}`.trim() : Object.keys(a.dataset).length ? `${owner(a)} ${a.tagName}${attr(a)}`.trim() : '');
const FIELDS = 'input:not([type=file]),textarea,select';
const dflt = (f) => (f.tagName === 'SELECT' ? ([...f.options].find((o) => o.defaultSelected) ?? f.options[0])?.value : f.defaultValue); // what the markup says: a choice differs from it
// Locks the scope(s) (inert + aria-busy: dimmed, no typing) while fn runs, so the answer is never judged against, or written over, input made during the request.
// The ONLY writer of inert/aria-busy: a per-element count, so overlapping requests on one element lift the lock only when the last one ends.
// The focused control is focused again by identity afterwards (inert drops the focus); a control that is gone, disabled or still inert gives the focus to `gone` (an element, or a function finding it after the catch-up redraws), never to body.
const held = new WeakMap();
const later = new WeakMap(); // locked element -> catch-up functions of the renders/reloads that were skipped meanwhile; run once when the lock ends
// isLocked(scope, catchUp): a skipped render passes itself, so it is not lost (it runs once, after the last request on the element ends).
export function isLocked(scope, catchUp) {
  const el = [].concat(scope).find((x) => held.get(x));
  if (el && catchUp) later.set(el, (later.get(el) ?? new Set()).add(catchUp));
  return !!el;
}
export async function locked(scope, fn, gone) {
  const els = [].concat(scope), a = document.activeElement, key = idKey(a), [from, to] = [a.selectionStart, a.selectionEnd];
  for (const el of els) { if (!held.get(el)) { el.inert = true; el.setAttribute('aria-busy', 'true'); } held.set(el, (held.get(el) ?? 0) + 1); }
  if (els.some((el) => el.contains(a))) a.blur(); // not left to the browser: a key typed before it drops the focus would still reach the control; focus outside the scope is never touched
  try { return await fn(); } finally {
    const catchUp = new Set();
    for (const el of els) { const n = held.get(el) - 1; held.set(el, n); if (!n) { el.inert = false; el.removeAttribute('aria-busy'); (later.get(el) ?? []).forEach((f) => catchUp.add(f)); later.delete(el); } }
    const refocus = () => {
      const found = key ? document.querySelectorAll(key) : [], back = a.isConnected ? a : found.length === 1 ? found[0] : null; // a redraw meanwhile made new elements: found by id/data-*, only if the key is unambiguous
      const ok = (x) => x && !x.disabled && !x.closest('[inert]') && x.getClientRects().length > 0; // visible
      if (a !== document.body && document.activeElement === document.body) {
        if (ok(back)) { back.focus(); if (from != null && back.setSelectionRange) back.setSelectionRange(from, to); } else { const g = typeof gone === 'function' ? gone() : gone; if (ok(g)) g.focus(); }
      }
    };
    refocus(); // first: a catch-up redraw that keeps the focus itself (keepFocus) finds it in place
    for (const f of catchUp) { try { Promise.resolve(f()).catch(unexpected); } catch (e) { unexpected(e); } } // S11: the skipped renders run synchronously, each in its own try/catch
    refocus(); // then again: a control the catch-up removed leaves the focus on the page, and `gone` takes it
  }
}
// Latest-wins: a load takes a token first (`issued`); an answer is applied only if no NEWER answer has been applied already (applies() marks it), so a newer
// request that fails never costs an older good answer. A failure checks isNewer() (shown only if nothing newer was applied) and never advances `applied`.
const issued = new Map(), applied = new Map();
export const latest = (name) => { const n = (issued.get(name) ?? 0) + 1; issued.set(name, n); return n; };
export const isNewer = (name, n) => n > (applied.get(name) ?? 0);
export const applies = (name, n) => isNewer(name, n) && !!applied.set(name, n);
export function patch(el, html) {
  el.dataset.patched = ''; // marks the containers the e2e identity audit walks
  if (el._html === html) return false;
  const a = document.activeElement, key = a !== el && el.contains(a) ? idKey(a) : null, [from, to] = [a.selectionStart, a.selectionEnd];
  const typed = new Map([...el.querySelectorAll(FIELDS)].map((f) => [idKey(f), [f.value, dflt(f)]]).filter(([k, [v, d]]) => k && v !== d));
  const files = [...el.querySelectorAll('input[type=file]')], own = files.map(owner);
  const open = new Map([...el.querySelectorAll('details')].map((d) => [idKey(d), d.open]).filter(([k]) => k));
  el.innerHTML = html; el._html = html;
  for (const f of el.querySelectorAll(FIELDS)) { const o = typed.get(idKey(f)); if (o && o[1] === dflt(f) && (f.tagName !== 'SELECT' || [...f.options].some((x) => x.value === o[0]))) f.value = o[0]; }
  files.forEach((f, i) => { const n = f.id && $(`#${CSS.escape(f.id)}`, el); if (n && owner(n) === own[i]) n.replaceWith(f); });
  for (const d of el.querySelectorAll('details')) if (open.has(idKey(d))) d.open = open.get(idKey(d));
  const back = key && $(key, el);
  if (back) { back.focus(); if (from != null && back.setSelectionRange) back.setSelectionRange(from, to); }
  return true;
}

// <select> options through patch(): unchanged options are not rewritten (an open list stays open); the markup's `selected` is applied again, so a caller's `keep` wins over what was chosen since.
export function setOptions(sel, html) {
  patch(sel, html);
  const on = [...sel.options].find((o) => o.defaultSelected);
  if (on) sel.value = on.value;
}
const bgOwner = new WeakMap(); // status element -> the background owner of its current text (none: a user action wrote it)
export const setText = (el, t) => { if (el.textContent !== t) el.textContent = t; }; // role="status" re-announces any write: write only what changed
export function setStatus(el, msg, kind = '') {
  setText(el, msg);
  if (el.className !== `status ${kind}`) el.className = `status ${kind}`;
  bgOwner.delete(el);
}
// Messages of background work (polls, followers, reloads, retry loops): an owner's next success clears only its own text, never a user action's.
export function bgSay(el, owner, msg, kind = '') { setStatus(el, msg, kind); bgOwner.set(el, owner); }
export const bgOwns = (el) => bgOwner.has(el);
export function bgClear(el, owner) { if (bgOwner.get(el) === owner) setStatus(el, ''); }
export function bgClearAll(el) { if (bgOwner.has(el)) setStatus(el, ''); } // a view's successful load: every background message about its data is out of date, whoever wrote it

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
// Any playback the browser refuses (autoplay block, a file that is gone or unplayable) is reported through onBlocked.
export function playOr(el, onBlocked) { el.play().catch((e) => { const k = known(e); unexpected(k); if (k instanceof UserError) onBlocked(); }); }

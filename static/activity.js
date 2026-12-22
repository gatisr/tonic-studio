import { $, api, unexpected, known, esc, patch, fmtDur, fmtMs, fmtSpeed, setStatus, bgSay, bgClearAll } from './core.js';
import { jobs } from './jobs.js';
import { view } from './router.js';
import { engineLabel } from './engine.js';

// ---------- activity log ----------
const actView = $('[data-view="activity"]'), actList = $('#activity-list');
const activity = { entries: [], capacity: 0, top: 0, open: new Set(), live: true, show: 'all', timer: null, busy: false, failed: false, status: '', loaded: false };
const clientName = (ua) => (!ua ? 'Unknown' : ua.includes('HomeAssistant') ? 'Home Assistant' : ua.includes('Mozilla') ? 'Browser' : ua.split(/[/\s]/)[0] || 'Unknown');
const docName = (id) => { const t = jobs.get(id)?.title; return t ? `“${t}”` : 'a document'; };
// What each logged call did, in words. Keep in sync with the routes in src/api/mod.rs (chunk idx is 0-based).
const ACT_ROUTES = [
  ['POST', /^\/v1\/tts$/, () => 'Synthesized speech'],
  ['POST', /^\/v1\/audio\/speech$/, () => 'Synthesized speech (OpenAI API)'],
  ['POST', /^\/v1\/tts\/batch$/, () => 'Synthesized a batch'],
  ['GET', /^\/v1\/styles$/, () => 'Listed voices'],
  ['POST', /^\/v1\/styles\/import$/, () => 'Imported a voice'],
  ['POST', /^\/v1\/styles\/mix$/, () => 'Mixed a voice'],
  ['DELETE', /^\/api\/voices\/([^/]+)$/, (n) => `Deleted voice “${n}”`],
  ['POST', /^\/api\/preview$/, () => 'Previewed a voice'],
  ['POST', /^\/api\/parse$/, () => 'Read an uploaded file'],
  ['POST', /^\/api\/jobs$/, () => 'Created a document'],
  ['PATCH', /^\/api\/jobs\/([^/]+)$/, (id) => `Changed settings of ${docName(id)}`],
  ['DELETE', /^\/api\/jobs\/([^/]+)$/, (id) => `Deleted ${docName(id)}`],
  ['POST', /^\/api\/jobs\/([^/]+)\/pause$/, (id) => `Paused ${docName(id)}`],
  ['POST', /^\/api\/jobs\/([^/]+)\/resume$/, (id) => `Resumed ${docName(id)}`],
  ['POST', /^\/api\/jobs\/([^/]+)\/finish-partial$/, (id) => `Saved an MP3 of ${docName(id)} so far`],
  ['POST', /^\/api\/jobs\/([^/]+)\/move-to-front$/, (id) => `Moved ${docName(id)} to the front of the queue`],
  ['PATCH', /^\/api\/jobs\/([^/]+)\/chunks\/(\d+)$/, (id, i) => `Edited chunk ${+i + 1} of ${docName(id)}`],
  ['POST', /^\/api\/jobs\/([^/]+)\/chunks\/(\d+)\/skip$/, (id, i) => `Skipped chunk ${+i + 1} of ${docName(id)}`],
  ['DELETE', /^\/api\/files\/([^/]+)$/, (n) => `Deleted file ${n}`],
  ['PATCH', /^\/api\/models\/([^/]+)$/, (n) => `Changed settings of the ${engineLabel(n)} engine`],
  ['DELETE', /^\/api\/models\/([^/]+)\/files$/, (n) => `Removed the downloaded files of the ${engineLabel(n)} engine`],
  ['POST', /^\/api\/models\/([^/]+)\/(load|unload)$/, (n, a) => `${a === 'load' ? 'Loaded' : 'Unloaded'} the ${engineLabel(n)} engine`],
  ['POST', /^\/api\/voices$/, () => 'Cloned a voice'],
  ['PATCH', /^\/api\/voices\/([^/]+)$/, (n) => `Edited voice “${n}”`],
  ['PUT', /^\/api\/voices\/([^/]+)\/audio$/, (n) => `Replaced the audio of voice “${n}”`],
  ['POST', /^\/api\/transcribe$/, () => 'Recognized speech'],
  ['PATCH', /^\/api\/settings$/, () => 'Changed settings'],
  ['PUT', /^\/api\/normalizers$/, () => 'Saved text rules'],
  ['DELETE', /^\/api\/normalizers$/, () => 'Reset text rules to built-in'],
  ['POST', /^\/api\/normalizers\/test$/, () => 'Tested text rules'],
];
const STATUS_TEXT = { 200: 'OK', 201: 'Created', 202: 'Accepted', 204: 'No content', 400: 'Bad request', 404: 'Not found', 405: 'Method not allowed',
  409: 'Conflict', 413: 'Too large', 415: 'Unsupported media type', 416: 'Range not satisfiable', 422: 'Invalid request', 429: 'Too many requests',
  500: 'Server error', 503: 'Unavailable', 504: 'Timed out' };
const decode = (s) => { try { return decodeURIComponent(s); } catch (e) { unexpected(known(e)); return s; } }; // a malformed escape in a logged path: show it as is
function describe(e) {
  for (const [m, re, label] of ACT_ROUTES) {
    const hit = e.method === m && e.path.match(re);
    if (hit) return label(...hit.slice(1).map(decode));
  }
  return e.status >= 400 ? 'Rejected request' : 'API call';
}
function ago(ts, now) {
  const s = (now - ts) / 1000;
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.max(1, Math.floor(s / 60))} min ago`;
  return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}
function dayLabel(ts, now) {
  const d = new Date(ts), days = Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(ts).setHours(0, 0, 0, 0)) / 864e5);
  if (days === 0) return 'Today';
  if (days === 1) return 'Yesterday';
  return d.toLocaleDateString([], { weekday: 'short', day: 'numeric', month: 'short', year: d.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric' });
}
const actMatches = (e, q, src) => (activity.show === 'all' || e.status >= 400)
  && (!src || (src === 'other' ? !['Home Assistant', 'Browser'].includes(clientName(e.client)) : clientName(e.client) === src))
  && (!q || [describe(e), e.method, e.path, e.status, e.client, e.error].join(' ').toLowerCase().includes(q));

function actRow(e, now, isNew) {
  const speed = e.audio_ms ? fmtSpeed(e.audio_ms, e.duration_ms) : '';
  const d = new Date(e.ts_ms), err = e.status >= 400, text = STATUS_TEXT[e.status] || '';
  return `<details class="act${err ? ' err' : ''}${isNew ? ' new' : ''}" data-id="${e.id}"${activity.open.has(e.id) ? ' open' : ''}>
    <summary data-key="summary">
      <span class="act-main"><span class="act-what">${esc(describe(e))}</span>
        <span class="act-path">${esc(e.method)} ${esc(e.path)}</span>${e.error ? `<span class="act-err">${esc(e.error)}</span>` : ''}</span>
      <span class="act-status s${Math.floor(e.status / 100)}" title="${esc(text)}"><span aria-hidden="true">${err ? '✕' : '✓'}</span> ${e.status}</span>
      <span class="act-dur${e.duration_ms >= 5000 ? ' slow' : ''}">${fmtMs(e.duration_ms)}${speed ? `<small title="Audio length ÷ duration">${esc(speed)}</small>` : ''}</span>
      <time class="act-time" datetime="${d.toISOString()}" data-ts="${e.ts_ms}" title="${esc(d.toLocaleString())}">${ago(e.ts_ms, now)}</time>
      <span class="act-client">${esc(clientName(e.client))}</span>
    </summary>
    <dl class="act-detail">
      <dt>Time</dt><dd>${esc(d.toLocaleString([], { dateStyle: 'full', timeStyle: 'medium' }))}</dd>
      <dt>Request</dt><dd><code>${esc(e.method)} ${esc(e.path)}</code></dd>
      <dt>Status</dt><dd>${e.status} ${esc(text)}</dd>
      ${e.error ? `<dt>Error</dt><dd class="e">${esc(e.error)}</dd>` : ''}
      <dt>Duration</dt><dd>${fmtMs(e.duration_ms)} <span class="muted">until the response started</span></dd>
      ${e.audio_ms ? `<dt>Audio</dt><dd>${fmtMs(e.audio_ms)}${speed ? ` · ${speed} real time <span class="muted">audio length ÷ duration</span>` : ''}</dd>` : ''}
      <dt>Client</dt><dd>${esc(e.client || 'No User-Agent sent')}</dd>
    </dl>
  </details>`;
}

function actStatus() {
  const n = activity.entries.length, errs = activity.entries.filter((e) => e.status >= 400).length;
  $('#act-err-count').textContent = errs || '';
  if (activity.failed) return;
  const shown = actList.querySelectorAll('.act').length;
  const msg = (shown < n ? `${shown} of ${n} calls shown` : `${n} call${n === 1 ? '' : 's'} since the server started`)
    + ` · keeps the newest ${activity.capacity}${activity.live ? '' : ' · paused'}`;
  // role="status" re-announces any write, so only write on change.
  if (msg !== activity.status) { activity.status = msg; setStatus($('#activity-status'), msg); }
}

function renderActivity(fresh = null) {
  const now = Date.now(), q = $('#act-q').value.trim().toLowerCase(), src = $('#act-source').value;
  let day = '', html = '';
  for (const e of activity.entries) {
    if (!actMatches(e, q, src)) continue;
    const d = dayLabel(e.ts_ms, now);
    if (d !== day) { html += `<h3 class="act-day">${esc(d)}</h3>`; day = d; }
    html += actRow(e, now, fresh?.has(e.id));
  }
  const filtered = q || src || activity.show !== 'all';
  const focusId = document.activeElement?.closest?.('.act')?.dataset.id;
  const before = actList.offsetHeight, scrolledPast = actList.getBoundingClientRect().top < 0;
  patch(actList, html || (filtered
    ? '<div class="act-empty"><strong>No matching calls</strong>Try another search or filter.<br><button type="button" class="btn tiny" data-act-clear>Clear filters</button></div>'
    : `<div class="act-empty"><strong>No API calls yet</strong>Calls from Home Assistant, scripts and this page show up here as they happen —
        for example <code>POST ${esc(new URL('v1/tts', location.href).href)}</code>.</div>`));
  // New rows land on top: keep what the reader is looking at in place.
  if (fresh?.size && scrolledPast) scrollBy(0, actList.offsetHeight - before);
  if (focusId) $(`.act[data-id="${focusId}"] > summary`, actList)?.focus();
  actStatus();
}

async function loadActivity() {
  if (activity.busy) return;
  activity.busy = true;
  try {
    const { entries = [], capacity = 0 } = await api('api/logs');
    const top = entries[0]?.id || 0, wasFailed = activity.failed;
    const changed = top !== activity.top || entries.length !== activity.entries.length || wasFailed || !activity.loaded; // the first answer replaces "Loading…" even when the log is empty
    // Highlight what arrived since the last look (none on the very first load).
    const fresh = new Set(activity.top ? entries.filter((e) => e.id > activity.top).map((e) => e.id) : []);
    Object.assign(activity, { entries, capacity, top, failed: false, loaded: true });
    if (wasFailed) activity.status = '';
    bgClearAll($('#activity-status'));
    if (changed) renderActivity(fresh);
    else for (const t of actList.querySelectorAll('time[data-ts]')) t.textContent = ago(+t.dataset.ts, Date.now());
  } catch (err) {
    unexpected(err);
    activity.failed = true;
    activity.status = '';
    bgSay($('#activity-status'), 'activity', `Couldn't refresh: ${err.message.replace(/\.$/, '')}.${activity.live ? ' Retrying…' : ''}`, 'error');
    if (!activity.loaded) patch(actList, '<div class="act-empty">Nothing loaded yet.</div>');
  } finally { activity.busy = false; }
}
function scheduleActivity() {
  clearTimeout(activity.timer);
  activity.timer = activity.live && view === 'activity'
    ? setTimeout(async () => { if (!document.hidden) await loadActivity(); scheduleActivity(); }, 5000) : null;
}

export function openActivity() {
  if (!activity.loaded) patch(actList, '<div class="act-empty">Loading…</div>'); // state, not count: an empty log that was loaded is not "Loading" again
  loadActivity().then(scheduleActivity);
}
export function closeActivity() { clearTimeout(activity.timer); activity.timer = null; }
document.addEventListener('visibilitychange', () => { if (!document.hidden && view === 'activity' && activity.live) loadActivity(); });
$('#activity-live').addEventListener('click', (e) => {
  activity.live = !activity.live;
  e.currentTarget.setAttribute('aria-pressed', activity.live);
  if (activity.live) loadActivity();
  scheduleActivity();
  actStatus();
});
$('.act-toolbar .seg', actView).addEventListener('click', (e) => {
  const btn = e.target.closest('[data-act-show]');
  if (!btn) return;
  activity.show = btn.dataset.actShow;
  for (const b of $('.act-toolbar .seg', actView).children) b.setAttribute('aria-pressed', b === btn);
  renderActivity();
});
$('#act-source').addEventListener('change', () => renderActivity());
$('#act-q').addEventListener('input', () => renderActivity());
actList.addEventListener('click', (e) => {
  if (!e.target.closest('[data-act-clear]')) return;
  $('#act-q').value = ''; $('#act-source').value = '';
  $('[data-act-show="all"]', actView).click();
  $('#act-q').focus(); // the clicked button is gone after the re-render
});
// `toggle` doesn't bubble: capture it to remember open rows across live re-renders.
actList.addEventListener('toggle', (e) => {
  const id = +e.target.dataset.id;
  if (e.target.open) activity.open.add(id); else activity.open.delete(id);
}, true);

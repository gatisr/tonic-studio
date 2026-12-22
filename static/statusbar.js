import { $, api, unexpected, esc, patch, bgSay } from './core.js';
import { engineLabel, engines } from './engine.js';
import { enginesChanged, RELOAD, stale } from './engines-changed.js';
import { paintBadges } from './voice-sections.js';
import { paintStates, pending as acting } from './settings-power.js';

// CPU/RAM bar shown on every page: the server and, per engine, its worker, model and last speed.
// Polls only while the page is visible.
const FAST_X = 10, POLL_MS = 2000, SEC_PER_MIN = 60;
let timer = null, last = null, focusEngine = null, running = false; // last: the latest (stats, models), to re-render on a click
const pending = new Set(); // engines with a Load/Unload request in flight
const mmss = (s) => `${Math.floor(s / SEC_PER_MIN)}:${String(s % SEC_PER_MIN).padStart(2, '0')}`;
const proc = (label, p) => `<span class="muted">${label}</span> <b>${p.cpu_pct.toFixed(0)}%</b> CPU · <b>${Math.round(p.footprint_mb)}</b> MB`;
const BUSY_NOTE = 'Available once the model has finished loading';
const INFO_BUSY = `<span class="info" data-key="busy" tabindex="0" role="img" aria-label="${BUSY_NOTE}" title="${BUSY_NOTE}">ⓘ</span>`;
const ACTIONS = { ready: ['unload', 'Unload model'], busy: ['unload', 'Unload model'], unloaded: ['load', 'Load model'], error: ['load', 'Load model'] };

const OFF_TEXT = { disabled: 'Off' }; // enabled:false while the model is still up or starting: not off yet
const DOTS = { ready: '●', busy: '●', loading: '◐' }; // anything else: ○
const MODE_TEXT = { pinned: () => 'pinned', idle: (m) => `unloads after ${m.idle_minutes} min idle`, on_demand: () => 'loaded only while working' };
const WIDE_PX = 600; // the same width as the CSS media query in engine.css
const wide = matchMedia(`(min-width: ${WIDE_PX}px)`);
// The part of a chip that a narrow screen folds into a <details>.
const realTime = (e) => {
  const x = e.last && e.last.rtf > 0 ? 1 / e.last.rtf : 0;
  return x ? `<span class="sb-item"><b>${x.toFixed(x < FAST_X ? 1 : 0)}×</b> ${x >= 1 ? 'faster' : 'slower'} than real time</span>` : '';
};

const sr = (n) => `<span class="sr-only"> ${esc(engineLabel(n))}</span>`; // the buttons of the engines must differ by name
function engineItem(e, m) {
  if (m.state === 'disabled' || m.enabled === false) return `<b>${esc(engineLabel(e.name))}</b> <span class="sb-item muted">${OFF_TEXT[m.state] ?? 'Turning off'} — <a data-key="turn-on" href="#settings">turn on in Settings<span class="sr-only"> — ${esc(engineLabel(e.name))}</span></a></span>`;
  const worker = e.child ? proc('Worker', e.child) : '';
  const pct = m.download_pct != null ? ` ${m.download_pct}%` : '';
  const left = m.idle_left_s != null ? ` · in <b>${mmss(m.idle_left_s)}</b>` : '';
  const [act, label] = ACTIONS[m.state] || [];
  // `disabled` is part of the markup (busy model, or a request in flight), so a change re-renders the block.
  const off = !act ? ` disabled title="${BUSY_NOTE}"` : pending.has(e.name) ? ' disabled' : '';
  const mode = (MODE_TEXT[m.mode] || (() => m.mode))(m);
  return `<b>${esc(engineLabel(e.name))}</b>
    <span class="sb-item sb-state">${DOTS[m.state] || '○'} ${esc(m.state)}${pct}</span>
    <details class="sb-more" data-key="more"${wide.matches ? ' open' : ''}><summary data-key="more-summary">Details${sr(e.name)}</summary>
    <span class="sb-item muted">${esc(mode)}${left}</span>${realTime(e)}${worker}${m.error ? `<span class="sb-item sb-error">${esc(m.error)}</span>` : ''}</details>
    <button type="button" class="btn tiny" id="sb-btn-${esc(e.name)}" data-act="${act || ''}"${off}>${label || 'Model busy'}${sr(e.name)}</button>${act ? '' : INFO_BUSY}`;
}
// Same markup apart from its text (CPU, MB, countdown change every poll): copy only the changed text, so buttons are never replaced.
function sync(dst, src) {
  src.childNodes.forEach((n, i) => {
    if (n.nodeType === Node.TEXT_NODE) { if (dst.childNodes[i].nodeValue !== n.nodeValue) dst.childNodes[i].nodeValue = n.nodeValue; } else sync(dst.childNodes[i], n);
  });
}
// One element per chip, patched on its own: a change in one engine never rebuilds (and never takes the focus from) another's.
function paint(items) {
  const box = $('#sb-items');
  const chips = items.map(([key, cls, html]) => {
    let el = [...box.children].find((c) => c.dataset.key === key);
    if (!el) { el = Object.assign(document.createElement('div'), { className: cls }); el.dataset.key = key; if (cls === 'sb-engine') el.dataset.engine = key; }
    const shape = html.replace(/>[^<]*</g, '><');
    if (el._shape === shape) { const next = document.createElement('div'); next.innerHTML = html; sync(el, next); } else { patch(el, html); el._shape = shape; }
    return el;
  });
  [...box.children].filter((c) => !chips.includes(c)).forEach((c) => c.remove());
  chips.forEach((c, i) => { if (box.children[i] !== c) box.insertBefore(c, box.children[i] || null); }); // only a chip out of place moves (a new one at the end moves nothing else)
}
const items = (stats, models) => [...stats.engines.map((e) => [e.name, 'sb-engine', engineItem(e, models.find((m) => m.engine === e.name))]), ['server', 'sb-item', proc('Server', stats.server)]];
function render(stats, models) {
  last = [stats, models];
  paint(items(stats, models));
  const box = $('#sb-items');
  const ours = document.activeElement === document.body || box.contains(document.activeElement); // else the user moved on
  const again = focusEngine && ours && box.querySelector(`[data-engine="${focusEngine}"] button:not([disabled])`); // the bar was rebuilt under the focus
  if (again) again.focus();
  if (!ours || (again && !running)) focusEngine = null; // kept while the button is still disabled (a slow load)
}

// The set of turned-on engines changed (the menu bar, another tab): reload through the one reloader. Not while Settings runs its own action: that calls it when done.
async function followEngines(models) {
  const on = (list) => list.map((x) => x.engine ?? x.name).sort().join();
  if (!engines.length || acting.size || (!stale && on(models.filter((m) => m.enabled !== false)) === on(engines))) return; // not booted yet, or nothing changed
  try { await enginesChanged(); } // a success clears the page's background messages (Settings' redraw)
  catch (err) { unexpected(err); if (location.hash === '#settings') bgSay($('#set-status'), RELOAD, `Couldn't refresh the page: ${err.message}`, 'error'); } // the next poll tries again
}
async function tick() { // a failed poll keeps the chips (it says nothing about the engines) and adds a keyed error line
  try { const [stats, models] = await Promise.all([api('api/stats'), api('api/models')]); render(stats, models); paintBadges(models); paintStates(models, stats); await followEngines(models); }
  catch (err) { unexpected(err); paint([...(last ? items(...last) : []), ['error', 'sb-item muted', 'Resource usage unavailable']]); }
}
function schedule() {
  clearTimeout(timer);
  if (document.visibilityState === 'visible') timer = setTimeout(async () => { await tick(); schedule(); }, POLL_MS);
}
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible') tick().then(schedule); else clearTimeout(timer);
});
$('#statusbar').addEventListener('click', async (e) => {
  const b = e.target.closest('button[data-act]');
  const engine = b?.closest('.sb-engine').dataset.engine;
  if (!b?.dataset.act || pending.has(engine)) return;
  pending.add(engine);
  focusEngine = engine; running = true;
  render(...last);
  try { await api(`api/models/${engine}/${b.dataset.act}`, { method: 'POST' }); } catch (e) { unexpected(e); /* the next poll shows the real state */ }
  pending.delete(engine);
  render(...last);
  await tick();
  running = false;
  if (!$(`#statusbar [data-engine="${engine}"] button`)?.disabled) focusEngine = null; // else the poll that enables it gives the focus back
});
wide.addEventListener('change', () => $('#sb-items').querySelectorAll('details').forEach((d) => { d.open = wide.matches; })); // the folded parts open or close with the width
tick().then(schedule);

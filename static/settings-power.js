import { api, bgSay, esc, fmtBytes, patch, unexpected, UserError } from './core.js';
import { explain } from './why.js';
import { allEngines, engineLabel, engines } from './engine.js';
import { styles } from './voices.js';
export const pending = new Map(); // engine -> kind ('on' | 'off' | 'remove') of its running power action: the block stays locked, even after Settings is entered again

// ---------- Settings: turning an engine on or off, removing its files ----------
const POLL_MS = 500; // how often a starting engine's progress is read
const BUSY = {
  on: 'Locked while this runs. When it is done, turn the engine off again to undo it; leaving this page does not stop it.',
  off: 'Locked while the engine is turning off. Wait for it to finish; leaving this page does not stop it.',
  remove: 'Locked while the files are deleted. This cannot be undone; wait for it to finish.',
};
// The explanation lines are part of this markup (empty, with stable ids): explain() only fills them, so a redraw never has to insert anything.
// What is unavailable stays visible, with the reason: the last engine cannot be turned off or removed, nothing downloaded or managed elsewhere cannot be removed.
export function powerRows(m) {
  const e = allEngines.find((x) => x.name === m.engine), n = esc(m.engine);
  if (!e || allEngines.length < 2) return '';
  const label = esc(engineLabel(m.engine)), size = fmtBytes(e.disk_bytes ?? 0), sized = e.removable ? ` (${size})` : ''; // a managed-elsewhere engine has no size to show
  const kept = Math.max(e.cloned_voices, styles.filter((s) => s.engine === m.engine && s.kind !== 'builtin').length); // cloned voices, or a styles engine's own
  const sure = `${engineLabel(m.engine)} turns off and its downloaded files (${size}) are deleted.${kept ? ` ${kept} voice${kept === 1 ? ' is' : 's are'} kept — they come back when you turn the engine on again.` : ''}`;
  const why = (id) => `<p id="${id}-why" class="hint why" hidden></p>`;
  return `<div class="field"><label class="check"><input type="checkbox" role="switch" id="set-on-${n}" data-f="enabled"><span class="sr-only">${label} — </span> On</label>${why(`set-on-${n}`)}</div>
    <div class="field set-remove"><button type="button" class="btn" id="set-rm-${n}" data-act="remove">Remove downloaded files${sized}<span class="sr-only"> of ${label}</span></button>${why(`set-rm-${n}`)}</div>
    <div class="field set-confirm" role="group" aria-label="Remove ${label} files" aria-describedby="set-sure-${n}" hidden><p id="set-sure-${n}">${esc(sure)}</p>
      <button type="button" class="btn danger solid" data-act="remove-yes" aria-describedby="set-sure-${n}">Remove files</button> <button type="button" class="btn" data-act="remove-no">Keep the files</button></div>`;
}
// Redraws a block's switch and remove rows only when their markup changed (then an open "Remove" confirm and the focused control carry over); the switch state and the explanations are set on what is there.
export function paintPower(fs, m) {
  const box = fs.querySelector('[data-f="power"]'), html = powerRows(m);
  const show = (ask) => { const c = box.querySelector('.set-confirm'); if (c) { c.hidden = !ask; box.querySelector('.set-remove').hidden = ask; } };
  let key = null; // the focused control of a box that is rewritten: refocused once the explanations are filled in
  if (box._html !== html) {
    const ask = !fs.querySelector('.set-confirm')?.hidden, at = box.contains(document.activeElement) ? document.activeElement : null;
    key = at && (at.id ? `#${at.id}` : at.dataset.act ? `[data-act="${at.dataset.act}"]` : at.closest('.why') && `#${at.closest('.why').id} .info`);
    patch(box, html);
    if (ask) show(true);
  }
  const sw = box.querySelector('[data-f="enabled"]'), rm = box.querySelector('[data-act="remove"]'), e = allEngines.find((x) => x.name === m.engine);
  if (!sw) return;
  const last = !!m.enabled && engines.length === 1, busy = pending.has(m.engine) ? BUSY[pending.get(m.engine)] : last ? 'The last engine that is turned on cannot be turned off.' : '';
  sw.checked = !!m.enabled; // a refused toggle leaves the box flipped: the real state wins
  sw.disabled = last;
  explain(sw, busy, undefined, sw.closest('.field'));
  const gone = !e.removable ? 'This engine\'s files are managed outside Tonic Studio, so they cannot be removed here.' : !e.disk_bytes ? 'Nothing is downloaded yet.' : last ? 'The last engine that is turned on cannot be removed.' : '';
  rm.disabled = !!gone;
  explain(rm, gone, undefined, rm.closest('.field'));
  if (gone) show(false); // an open confirm cannot stay once Remove is unavailable
  if (key) box.querySelector(key)?.focus();
}
let stats = null; // /api/stats as last read (RAM beside each engine)
export const setStats = (s) => { stats = s; };
const ram = (n) => { const w = stats?.engines.find((e) => e.name === n)?.child; return w ? ` · ${Math.round(w.footprint_mb)} MB` : ''; }; // only a worker process has its own RAM
const winding = (m) => m.enabled === false && (m.state === 'loading' || m.state === 'downloading'); // switched off while still starting
export const stateText = (m) => `${winding(m) ? `turning off · ${m.state}` : m.enabled === false ? 'off' : m.state}${m.download_pct != null ? ` ${m.download_pct}%` : ''}${m.state === 'error' && m.error && m.enabled !== false ? ` — ${engineLabel(m.engine)} reported: ${m.error}` : ''}${ram(m.engine)}`;
// The status bar's poll keeps the state line (and RAM) of every Settings block with no action running current.
export function paintStates(models, s) {
  setStats(s);
  for (const m of models) {
    const el = document.querySelector(`.set-engine[data-engine="${m.engine}"] .set-state`), t = stateText(m);
    if (el && !pending.has(m.engine) && el.textContent !== t) el.textContent = t;
  }
}
const followers = new Map(); // engine -> its running follow(): one each, however often Settings is entered
const inSettings = () => location.hash === '#settings';
// Reads the engine's progress (`text(m)` shows it) while it downloads or loads; resolves with the model when it is ready (or off), throws its error.
// It also stops (with the model as last read) once the page is not Settings any more.
export async function follow(name, text) {
  for (;;) {
    const m = (await api('api/models')).find((x) => x.engine === name);
    const el = document.querySelector(`[data-engine="${name}"] .set-state`);
    if (el) el.textContent = text(m);
    if (m.state === 'error') throw new UserError(m.error || 'The model could not start.');
    if ((m.state !== 'loading' && m.state !== 'downloading') || !inSettings()) return m;
    await new Promise((r) => setTimeout(r, POLL_MS));
  }
}
// Follows a start that is already running, once per engine; `done(name)` redraws the page afterwards.
export function watch(name, text, done) {
  if (followers.has(name)) return;
  const say = (err, pre = '') => bgSay(document.querySelector('#set-status'), 'watch', pre + err.message, 'error'); // the next successful load of the page clears it
  const p = follow(name, text).catch((err) => { unexpected(err); if (err.constructor !== UserError) say(err); }) // an engine's own error is state: its block shows it
    .then(async () => { if (inSettings()) await done(name); }).catch((err) => { unexpected(err); say(err, 'Couldn\'t refresh the page: '); }).finally(() => followers.delete(name));
  followers.set(name, p);
}

// An engine just turned on runs the mode saved for it: show that and make it the baseline Save compares with.
export function adoptMode(fs, m, o) {
  const f = (k) => fs.querySelector(`[data-f="${k}"]`);
  f('mode').value = m.mode; f('idle').value = m.idle_minutes;
  if (!o) return;
  o.mode = m.mode;
  if (m.mode === 'idle') o.idle_minutes = m.idle_minutes; else delete o.idle_minutes;
}

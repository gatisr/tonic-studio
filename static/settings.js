import { $, api, unexpected, UserError, esc, setOptions, setStatus, bgSay, bgClearAll, locked, isLocked, latest, applies } from './core.js';
import { explain } from './why.js';
import { allEngines, lastModels, engineLabel, engineOf, langCodes, poorNote } from './engine.js';
import { config, langName } from './status.js';
import { enginesChanged } from './engines-changed.js';
import { adoptMode, follow, paintPower, pending, setStats, stateText, watch } from './settings-power.js';
import { fillVoices, meanwhile } from './settings-voice.js';
import { whisperHint } from './settings-whisper.js';
import { pause } from './settings-retry.js';
import { engineBlock, IDLE_MAX, IDLE_MIN } from './settings-block.js';

// ---------- Settings page: models (per engine), defaults and the Whisper server ----------
const PLACEHOLDERS = { wyoming: 'tcp://127.0.0.1:10300', openai: 'http://127.0.0.1:8000/v1/audio/transcriptions', off: '' };
const FIELDS = { whisper_kind: '#set-wkind', whisper_url: '#set-wurl', whisper_model: '#set-wmodel', whisper_language: '#set-wlang' };
let eff = {}; // the settings as last read (stored and effective defaults)
let saved = '', original = new Map(), loaded = {}, ready = false; // the saved default voice; each engine's model fields; the settings, as loaded; a full load has run (Save sends a diff against `loaded`)
const say = (msg, kind) => st().textContent !== msg && !bgSay(st(), 'settings-load', msg, kind); // role="status" re-announces any write: only write on change
const st = () => $('#set-status');
const block = (n) => document.querySelector(`.set-engine[data-engine="${n}"]`);
const part = (fs, f) => fs.querySelector(`[data-f="${f}"]`);

function show(s, models) {
  const a = document.activeElement, fs0 = a.closest?.('#set-engines fieldset'), at = fs0 && (a.id ? `#${CSS.escape(a.id)}` : a.dataset.act && `[data-engine="${fs0.dataset.engine}"] [data-act="${a.dataset.act}"]`); // Save/Enter redraws the blocks: the focus goes back
  $('#set-engines').innerHTML = models.map(engineBlock).join('');
  for (const [k, sel] of Object.entries(FIELDS)) $(sel).value = s[k] ?? '';
  eff = s; saved = s.default_voice ?? '';
  fillVoices(saved, eff);
  fillLangs(s.default_lang ?? '');
  for (const m of models) { const fs = block(m.engine); if (fs) paintPower(fs, m); }
  for (const n of pending.keys()) { const fs = block(n); if (fs) fs.disabled = true; } // an action is still running for it
  update();
  if (at) $(`#set-engines ${at}`)?.focus();
  loaded = body(); ready = true; bgClearAll(st()); // a full successful load: background messages about the data are out of date
  original = new Map([...$('#set-engines').children].map((fs) => [fs.dataset.engine, modelBody(fs)]));
}
// The languages of the default voice's engine; Automatic is the effective default (with no saved voice) or the first engine's.
// A chosen language that engine lacks stays chosen and says so: neither a voice change nor Save clears it silently.
function fillLangs(keep) {
  const eng = engineOf($('#set-voice').value || (saved ? '' : config.default_voice)), codes = langCodes(eng);
  const other = keep && !codes.includes(keep) ? `<option value="${esc(keep)}">${esc(langName(keep))} (${keep === eff.default_lang && eff.effective_default_lang !== keep ? meanwhile(langName(eff.effective_default_lang) || '') : 'not a language of this voice'})</option>` : '';
  setOptions($('#set-lang'), `<option value="">Automatic</option>${codes.map((l) => `<option value="${esc(l)}">${esc(langName(l))}</option>`).join('')}${other}`);
  $('#set-lang').value = keep;
}
function update() {
  const kind = $('#set-wkind').value, off = kind === 'off';
  for (const fs of $('#set-engines').children) {
    const e = allEngines.find((x) => x.name === fs.dataset.engine), box = part(fs, 'rules');
    paintPower(fs, { engine: fs.dataset.engine, enabled: part(fs, 'enabled')?.checked }); // the explanations are part of its markup
    part(fs, 'idle').closest('.field').hidden = part(fs, 'mode').value !== 'idle'; // hidden, not disabled: it only matters for this mode
    box.disabled = !e?.rules_optional;
    const short = 'This engine always applies the text rules.';
    const note = box.disabled ? short : box.checked ? '' : poorNote(e).trim(); // off: say what that costs
    explain(box, note, box.disabled ? `${short} They cannot be switched off for it.` : note, box.closest('.field'));
  }
  for (const id of ['#set-wurl', '#set-wmodel', '#set-wlang']) $(id).disabled = off;
  $('#set-wmodel').disabled = kind !== 'openai';
  explain($('#set-wmodel'), kind === 'openai' || off ? '' : 'Only used by OpenAI-compatible servers.');
  $('#set-wurl').placeholder = PLACEHOLDERS[kind];
  $('#set-wtest').disabled = off || !ready;
  $('#set-save').disabled = !ready; // never loaded: a diff against nothing would overwrite every stored field
  explain($('#set-save'), ready ? '' : 'Settings could not be loaded — retrying…', 'Save is available once the settings have been read from the server.', $('#set-save').parentElement);
}
// Redraws what depends on the engines (every block's state and switches, the option lists, the Whisper hint); the rest of the form keeps its unsaved edits.
export async function redrawSettings() {
  if (isLocked($('#settings-form'), redrawSettings)) return; // the running request's own completion draws the final state
  if (!ready) return; // the first entry's loop is still loading (or the page was left): the next entry loads it all
  const mine = latest('settings');
  const [s, models] = await Promise.all([api('api/settings'), lastModels() ?? api('api/models')]); // the reload's own snapshot: the same read that defined `engines`
  if (!applies('settings', mine)) return;
  eff = s;
  let v = $('#set-voice').value, l = $('#set-lang').value;
  if (v === loaded.default_voice) saved = v = loaded.default_voice = s.default_voice ?? '';
  if (l === loaded.default_lang) l = loaded.default_lang = s.default_lang ?? '';
  for (const m of models) {
    const fs = block(m.engine);
    if (!fs || pending.has(m.engine)) continue; // a block with an action running is redrawn when that ends
    if (m.enabled && part(fs, 'memory').hidden) adoptMode(fs, m, original.get(m.engine)); // just turned on: the server's mode is the truth
    fs.querySelector('.set-state').textContent = stateText(m);
    paintPower(fs, m);
    part(fs, 'memory').hidden = !m.enabled;
  }
  fillVoices(v, eff);
  fillLangs(l);
  update();
  whisperHint(); bgClearAll(st());
  followRunning(models);
}
const followRunning = (models) => { for (const x of models) if (x.state === 'loading' || x.state === 'downloading') watch(x.engine, stateText, enginesChanged); }; // a start that is already running keeps moving here too
async function act(fs, call, doing, done, power) {
  const name = fs.dataset.engine, on = power === 'on';
  let msg = done, kind = 'ok';
  const mine = fs.contains(document.activeElement) || document.activeElement === document.body; // where the focus was BEFORE: only then is it ours to give back
  pending.set(name, power);
  update(); // the locked switch says why (redrawn while the fieldset is still enabled: a disabled one cannot take the focus back)
  fs.disabled = true;
  setStatus(st(), doing);
  try {
    await call();
    const m = await follow(name, stateText);
    if (on && m.enabled === false) msg = `${engineLabel(name)} was turned off meanwhile.`;
  } catch (err) { unexpected(err); msg = on ? `${engineLabel(name)}: ${err.message}` : err.message; kind = 'error'; }
  pending.delete(name);
  fs.disabled = false;
  if (block(name)) block(name).disabled = false; // Settings may have been entered again meanwhile: that block is the one on the page
  try { await enginesChanged(); } // the switch shows the real state again
  catch (err) { unexpected(err); if (kind === 'ok') { msg = `Couldn't refresh the page: ${err.message}`; kind = 'error'; } } // a failed action keeps its own message
  if (location.hash === '#settings') setStatus(st(), msg, kind); // not into the hidden page after leaving
  if (mine && document.activeElement === document.body) (block(name) ?? fs).querySelector('[data-f="enabled"]')?.focus(); // it was here and the redraw lost it
}
$('#set-engines').addEventListener('change', (e) => {
  if (e.target.dataset.f !== 'enabled') return;
  const fs = e.target.closest('fieldset'), on = e.target.checked, name = engineLabel(fs.dataset.engine);
  act(fs, () => api(`api/models/${fs.dataset.engine}`, { method: 'PATCH', json: { enabled: on } }), `${on ? 'Turning on' : 'Turning off'} ${name}…`, `${name} is ${on ? 'on' : 'off'}.`, on ? 'on' : 'off');
});
$('#set-engines').addEventListener('click', (e) => {
  const b = e.target.closest('button[data-act]'), fs = b?.closest('fieldset');
  if (!b) return;
  const ask = b.dataset.act === 'remove';
  if (b.dataset.act !== 'remove-yes') { // remove: ask first; keep: back
    fs.querySelector('.set-confirm').hidden = !ask;
    fs.querySelector('.set-remove').hidden = ask;
    return (ask ? fs.querySelector('[data-act="remove-no"]') : fs.querySelector('[data-act="remove"]')).focus();
  }
  act(fs, () => api(`api/models/${fs.dataset.engine}/files`, { method: 'DELETE' }), 'Removing the files…', `Removed the files of ${engineLabel(fs.dataset.engine)}.`, 'remove');
});
const modelBody = (fs) => {
  const body = { mode: part(fs, 'mode').value };
  const raw = part(fs, 'idle').value.trim(), idle = Number(raw);
  if (body.mode === 'idle' && raw !== '') { // an empty field is unchanged; a hidden field is never sent
    if (!Number.isInteger(idle)) throw new UserError(`Idle minutes must be a whole number (${IDLE_MIN}-${IDLE_MAX}).`);
    body.idle_minutes = idle;
  }
  if (!part(fs, 'rules').disabled) body.text_rules = part(fs, 'rules').checked;
  return body;
};
// Only what differs from the loaded values is sent: a stale or untouched field never overwrites the server's.
const changed = (now, was) => Object.fromEntries(Object.entries(now).filter(([k, v]) => v !== was[k]));
const body = () => ({
  whisper_kind: $('#set-wkind').value, whisper_url: $('#set-wurl').value.trim(),
  whisper_model: $('#set-wmodel').value.trim(), whisper_language: $('#set-wlang').value.trim(),
  default_voice: $('#set-voice').value, default_lang: $('#set-lang').value,
});
async function save() { // runs locked (see the handlers): the answer then simply shows what the server has
  try {
    const jobs = [...$('#set-engines').children].map((fs) => [fs.dataset.engine, original.get(fs.dataset.engine), changed(modelBody(fs), original.get(fs.dataset.engine))]); // the whole payload is read before the first await
    const json = changed(body(), loaded);
    for (const [name, was, j] of jobs) {
      if (Object.keys(j).length) { await api(`api/models/${name}`, { method: 'PATCH', json: j }); Object.assign(was, j); } // the baseline is what the server now has
    }
    const s = Object.keys(json).length ? await api('api/settings', { method: 'PATCH', json }) : await api('api/settings');
    Object.assign(loaded, json);
    await enginesChanged(); // the ONE reloader: config, engine set, voice lists, hint (its Settings redraw catches up after the unlock)
    show(s, lastModels() ?? await api('api/models'));
    return true;
  }
  catch (err) { unexpected(err); setStatus(st(), err.message, 'error'); return false; } // the server's 400 text says what is wrong
}
const lock = (fn) => locked($('#settings-form'), fn, st);

$('#settings-form').addEventListener('input', update);
$('#set-whisper-hint').addEventListener('click', (e) => e.target.dataset.focus && document.getElementById(e.target.dataset.focus).focus());
$('#set-voice').addEventListener('change', () => fillLangs($('#set-lang').value));
$('#settings-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  await lock(async () => { setStatus(st(), 'Saving…'); if (await save()) setStatus(st(), 'Saved.', 'ok'); });
});
$('#set-wtest').addEventListener('click', () => lock(async () => {
  setStatus(st(), 'Testing…');
  if (!await save()) return;
  try {
    const r = await api('api/transcribe/status');
    setStatus(st(), `${r.reachable ? `Whisper answers: ${r.detail}` : `Whisper is not reachable: ${r.detail}`}`, r.reachable ? 'ok' : 'error');
  } catch (err) { unexpected(err); setStatus(st(), err.message, 'error'); }
}));

// Never loaded: the form stays locked (nothing to edit yet) and the FULL load is repeated inside the same lock until it succeeds or the page is left.
async function loadAll() {
  setStats(await api('api/stats').catch((err) => { unexpected(err); return null; }));
  const mine = latest('settings');
  await enginesChanged(); // config, engines, then the voice lists; an engine may have been turned on or off elsewhere since the page loaded
  const [s, m] = await Promise.all([api('api/settings'), lastModels() ?? api('api/models')]);
  if (!applies('settings', mine)) return;
  show(s, m);
  whisperHint();
  followRunning(m);
}
export const enterSettings = () => isLocked($('#settings-form'), redrawSettings) || lock(async () => {
  setStatus(st(), 'Loading settings…');
  $('#set-whisper').open = false;
  whisperHint();
  for (;;) {
    try { await loadAll(); say(''); return; } catch (err) {
      unexpected(err);
      if (say(`Couldn't load the settings: ${err.message}`, 'error')) update();
      if (ready || location.hash !== '#settings') return;
    }
    await pause();
    if (location.hash !== '#settings') return;
  }
});

import { $, api, unexpected, esc, patch, remember, setOptions, setStatus, locked, store, latest, applies, isNewer } from './core.js';
import { fillAbout } from './about.js';
import { config, langName, loadOk, loadFailed } from './status.js';
import { view } from './router.js';
import { fillDefaults } from './form.js';
import { applyEngine, engineByName, firstEngines, engineLabel, engines, kindOf, noteVoice, stylesEngine, voiceByName, voiceEngine } from './engine.js';
import { builtinLabel, langOf, renderBuiltin } from './voices-builtin.js';
import { stopPlayer } from './clone-audio.js';
import { enterClone, savingEngine, setCloneEngine } from './clone.js';
import { defaultVoiceId, loadClones, setDefault, tryVoice } from './clone-list.js';
import { setMixNames } from './style-mix.js';
import { renderSections } from './voice-sections.js';

// ---------- voices ----------
export const seen = new Map(); // every voice id this page has ever listed -> its entry, to name a voice whose engine went off
export let styles = []; // every voice of every engine: {name, engine, kind, label?}
const NAME_TAIL = 4; // the last characters of a voice id, to tell two voices of one label apart
const isStyle = (s) => kindOf(s.engine) === 'styles';
const byLabel = (a, b) => a.label.localeCompare(b.label);
const group = (title, vs) => (vs.length ? `<optgroup label="${esc(title)}">${vs.map((s) => `<option value="${esc(s.name)}">${esc(s.label)}</option>`).join('')}</optgroup>` : '');

// <option>s of a voice <select>: "Your voices" (cloned and custom, of every engine) first, then one group per engine
// with its built-in voices; a big list (VoXtream) puts the voices of `lang` (the form's language) ahead of the rest.
export function voiceOptions(list, lang = '') {
  const multi = engines.length > 1, mine = list.filter((s) => s.kind !== 'builtin');
  const yours = group('Your voices', mine.map((s) => ({ ...s, label: multi ? `${s.label} · ${engineLabel(s.engine)}` : s.label })));
  return yours + [...new Set(list.map((s) => s.engine))].map((eng) => {
    const all = list.filter((s) => s.engine === eng && s.kind === 'builtin').sort(byLabel), name = engineLabel(eng);
    const here = kindOf(eng) === 'builtin' && lang ? all.filter((s) => langOf(s.name) === lang) : [];
    return here.length ? group(`${name} · ${langName(lang)}`, here) + group(`${name} · other languages`, all.filter((s) => !here.includes(s))) : group(name, all);
  }).join('');
}
// Rebuilds the form's voice list for its current language, keeping the choice.
function fillVoices() {
  const sel = $('#voice'), v = sel.value;
  if (!styles.length) return;
  setOptions(sel, voiceOptions(styles, $('#lang').value));
  sel.value = v;
}
$('#lang').addEventListener('change', fillVoices);
$('#lang').addEventListener('langswitch', fillVoices); // set by code, not the user

export async function loadStyles() {
  const had = styles.length; // the user's pick counts only if real voices were shown
  const shown = had && styles.find((s) => s.name === $('#voice').value); // the voice on the form, to say if it vanished
  const mine = latest('styles');
  try {
    const got = ((await api('v1/styles')).styles || []).map((s) => ({ ...s, label: s.label ?? builtinLabel(s.name) })); // older servers send no label
    if (!applies('styles', mine)) return false; // overtaken
    styles = got;
  } catch (err) { unexpected(err); if (!isNewer('styles', mine)) return false; loadFailed('voices', 'Could not load the voices.', err, loadStyles); return; } // keep the last list
  styles = styles.map((s, _, all) => (all.some((x) => x !== s && x.engine === s.engine && x.label === s.label) ? { ...s, label: `${s.label} · ${s.name.slice(-NAME_TAIL)}` } : s)); // same name twice on one engine: tell them apart
  loadOk('voices');
  voiceEngine.clear(); voiceByName.clear();
  for (const s of styles) { voiceEngine.set(s.name, s.engine); voiceByName.set(s.name, s); seen.set(s.name, s); }
  const sel = $('#voice'), was = had && sel.value;
  setOptions(sel, styles.length ? voiceOptions(styles, $('#lang').value)
    : `<option value="" disabled selected>${config.engine_status === 'loading' ? 'Loading voices…' : 'No voices available'}</option>`);
  // A remembered voice that was deleted falls back to the default.
  const pick = [was, store.get('form:voice'), config.default_voice].find((v) => v && styles.some((s) => s.name === v));
  if (pick) sel.value = pick;
  if (shown && !styles.some((s) => s.name === shown.name)) noteVoice(`${shown.label} (${engineLabel(shown.engine)}) is not available any more; switched to ${$('#voice').selectedOptions[0]?.textContent ?? 'another voice'}.`);
  if (firstEngines() || !had) fillDefaults(); else applyEngine($('#lang').value); // first real list: the form's init picks voice, engine, language
  if (shown && sel.value !== shown.name && !styles.some((s) => s.name === shown.name) && sel.value) remember('voice', sel.value); // after applyEngine (its defaults), so the stored steps/language belong to the new voice
  fillVoices(); // the language is known now
  if (had) document.dispatchEvent(new Event('voiceschanged')); // the document cards name their voices from this list
  renderVoices();
  if (view === 'about') fillAbout();
}
let voiceConfirm = null; // custom voice showing the inline delete confirmation
const sr = (n) => `<span class="sr-only"> ${esc(n)}</span>`;
const vbtn = (a, label, extra = '') => `<button type="button" class="btn tiny${extra}" data-voice="${a}">${label}</button>`;
function renderVoices() {
  const def = defaultVoiceId(), eng = stylesEngine(), list = styles.filter((s) => isStyle(s) && s.engine === eng?.name);
  const builtin = list.filter((s) => s.kind === 'builtin'), custom = list.filter((s) => s.kind !== 'builtin');
  const main = (s, n) => `${vbtn('try', `▶ Try${sr(n)}`)}${s.name === def ? '' : vbtn('default', `Set as default${sr(n)}`)}`;
  const badge = (s) => (s.name === def ? ' <span class="badge completed">Default</span>' : '');
  const del = (s) => (voiceConfirm === s.name
    ? `<span>Delete “${esc(s.name)}”?</span>${vbtn('delete-yes', 'Delete voice', ' danger solid')}${vbtn('delete-no', 'Don\'t delete')}`
    : vbtn('delete', `Delete${sr(s.name)}`, ' danger'));
  if ($('#voice-list')) patch($('#voice-list'), `<h4>Built-in <span class="muted">${builtin.length}</span></h4>
    <ul class="voice-list">${builtin.map((s) => `<li data-name="${esc(s.name)}">${esc(s.name)}${badge(s)} ${main(s, s.name)}</li>`).join('')}</ul>
    <h4>Your styles <span class="muted">${custom.length}</span></h4>
    ${custom.length ? `<ul class="voice-rows">${custom.map((s) => `<li data-name="${esc(s.name)}"><span class="name">${esc(s.name)}${badge(s)}</span><span class="actions">${main(s, s.name)}${del(s)}</span></li>`).join('')}</ul>`
      : '<p class="muted small">No styles of your own yet. Mix one or import a .json file below.</p>'}`);
  const cur = styles.find((s) => s.name === def);
  patch($('#voice-default'), cur ? `Default voice: <b>${esc(cur.label || cur.name)}</b> (${esc(engineLabel(cur.engine))}) · <a data-key="settings" href="#settings">change in Settings</a>` : '');
  renderBuiltin(styles);
  setMixNames(list.map((s) => s.name), custom.map((s) => s.name));
}
$('#voice-sections').addEventListener('click', async (e) => {
  const btn = e.target.closest('#voice-list button[data-voice]'), name = btn?.closest('li').dataset.name;
  if (!btn) return;
  const action = btn.dataset.voice, st = $('#style-status'), keep = () => $(`#voice-list li[data-name="${CSS.escape(name)}"] [data-voice="try"]`)?.focus();
  voiceConfirm = action === 'delete' ? name : null;
  setStatus(st, '');
  if (action === 'try') return tryVoice({ id: name, name, engine: voiceEngine.get(name) }, st);
  if (action === 'default') {
    setStatus(st, ...await setDefault(name, name));
    return keep();
  }
  if (action === 'delete-yes') {
    let out = [`Deleted “${name}”.`, 'ok'];
    await locked(btn.closest('li'), async () => {
      try { await api(`api/voices/${encodeURIComponent(name)}`, { method: 'DELETE' }); } catch (err) { unexpected(err); out = [err.message, 'error']; }
      await loadStyles();
    }, () => $(`#voice-list li[data-name="${CSS.escape(name)}"] [data-voice="delete"]`) ?? $('#voice-list [data-voice="try"]')); // this row's Delete; gone with the row
    setStatus(st, ...out);
    return;
  }
  renderVoices();
  const row = $(`#voice-list li[data-name="${CSS.escape(name)}"]`);
  $(`[data-voice="${action === 'delete' ? 'delete-no' : 'delete'}"]`, row)?.focus();
});

$('#import-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const st = $('#imp-status'), file = $('#imp-file').files[0];
  if (!file) return setStatus(st, 'Choose a .json style file.', 'error');
  const form = new FormData();
  form.append('file', file);
  // Default from the file name, made valid ("My Voice (2).json" -> "My_Voice__2_").
  const name = $('#imp-name').value.trim() || file.name.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 64);
  if (name) form.append('name', name);
  setStatus(st, 'Importing…');
  try {
    const r = await locked(e.target, () => api(`v1/styles/import${$('#imp-overwrite').checked ? '?overwrite=true' : ''}`, { method: 'POST', form }));
    setStatus(st, `Imported “${r.name}”.`, 'ok');
    e.target.reset();
    loadStyles();
  } catch (err) { unexpected(err); setStatus(st, err.message, 'error'); }
});

let builds = 0;
async function buildSections() {
  const mine = ++builds;
  let models = [];
  try { models = await api('api/models'); } catch (e) { unexpected(e); /* the state badge is optional */ }
  if (mine !== builds || !engines.length) return false; // a newer call wins; app.js calls again once the engines are known
  renderSections(models, loadStyles);
  return true;
}

// One clone form for all cloning engines: it moves into the section whose details are opened.
$('#voice-sections').addEventListener('toggle', (e) => {
  const slot = e.target.open && e.target.querySelector?.('[data-slot="clone"]');
  if (!slot) return;
  if (savingEngine() && !e.target.contains($('#clone-form'))) { // the form is busy saving a voice: it stays where it is
    e.target.open = false;
    setStatus(e.target.closest('.vsec').querySelector('[data-clone-status]'), 'A voice is being saved. Wait until it is done.');
    return;
  }
  for (const d of document.querySelectorAll('details.vd[open]')) if (d !== e.target && d.querySelector('[data-slot="clone"]')) d.open = false;
  slot.append($('#clone-form'));
  setCloneEngine(slot.dataset.engine);
}, true);

// The reloader redraws the page without resetting what the user has open (a delete confirmation, a status message).
export async function refreshVoices() {
  if (!(await buildSections())) return;
  await loadClones(); // also loads the styles; the clone form's first-voice note needs the list
  enterClone();
}
export function enterVoices() {
  voiceConfirm = null; setStatus($('#voices-status'), '');
  stopPlayer();
  return refreshVoices();
}

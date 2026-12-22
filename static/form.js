import { $, api, locked, unexpected, playOr, remember, setOptions, setStatus, store } from './core.js';
import { config, langName } from './status.js';
import { applyEngine, defaultSteps, engine, engineLabel, engines, fillLangs, initLang, langCodes } from './engine.js';
import { explain } from './why.js';
import { upsert } from './jobs.js';
import { view } from './router.js';
import { audio } from './player.js';
import { advSummary } from './form-hints.js';

// ---------- new document form: settings, preview, source tabs, submit ----------
export const THROTTLE_PRESETS = [['Turbo', 0], ['Balanced', 1500], ['Quiet', 4000]];
let selectedFile = null, creating = false; // creating: Create is in flight and will clear the form, so a drop is refused

// The single init path (re-run when the server or the voice list first arrives): voice -> engine -> language, steps; touched fields stay.
export function fillDefaults() {
  const touched = (s) => $(s).dataset.touched, was = $('#lang').value;
  if (!touched('#voice')) { const pick = [store.get('form:voice'), config.default_voice].find((x) => x && $(`#voice option[value="${CSS.escape(x)}"]`)); if (pick) $('#voice').value = pick; }
  // Voice-dependent values (lang, steps, speed) were stored for the remembered voice: they apply only to that voice.
  const remembered = store.get('form:voice'), mine = remembered === $('#voice').value;
  applyEngine(null, true); initLang(touched('#lang') && was, mine);
  if (!touched('#steps')) { $('#steps').value = defaultSteps(); if (mine) restore($('#steps')); }
  if (!touched('#speed') && engine.supports_speed) { $('#speed').value = config.default_speed; if (mine) restore($('#speed')); $('#speed').dispatchEvent(new Event('input')); }
  if (engines.length && remembered !== null && !mine && $('#voice').value) for (const id of ['voice', 'lang', 'steps', 'speed']) if (!$(`#${id}`).disabled) remember(id, $(`#${id}`).value); // storage describes the form again
  if (!touched('#bitrate')) restore($('#bitrate'));
  const ms = parseInt(store.get('form:throttle'), 10);
  if (!touched('#throttle') && !touched('#throttle-custom')) fillThrottle($('#throttle'), $('#throttle-custom'), ms >= 0 && ms <= +$('#throttle-custom').max ? ms : config.default_throttle_ms);
  advSummary();
}
// The user's last choice (saved below) beats the server default while it is still valid.
function restore(el) {
  const v = store.get(`form:${el.id}`), was = el.value;
  if (v === null || el.disabled) return; // a disabled field keeps the engine's fixed value
  el.value = v;
  if (!el.value || !el.checkValidity()) el.value = was; // e.g. a language the server no longer has
}
const REMEMBER = ['voice', 'lang', 'steps', 'speed', 'bitrate', 'throttle'];
$('#job-form').addEventListener('input', (e) => { if (e.isTrusted) e.target.dataset.touched = '1'; e.target.removeAttribute('aria-invalid'); });
$('#job-form').addEventListener('change', (e) => {
  if (!e.isTrusted) return;
  e.target.dataset.touched = '1';
  e.target.removeAttribute('aria-invalid');
  const id = e.target.id === 'throttle-custom' ? 'throttle' : e.target.id;
  if (REMEMBER.includes(id)) remember(id, id === 'throttle' ? throttleValue($('#throttle'), $('#throttle-custom')) : e.target.value);
});
export function throttleOptions(ms) {
  const preset = THROTTLE_PRESETS.some(([, v]) => v === ms);
  return THROTTLE_PRESETS.map(([n, v]) => `<option value="${v}"${v === ms ? ' selected' : ''}>${n} (${v} ms)</option>`).join('')
    + `<option value="custom"${preset ? '' : ' selected'}>Custom…</option>`;
}
export function fillThrottle(sel, custom, ms) {
  setOptions(sel, throttleOptions(ms));
  custom.value = custom.defaultValue = ms;
  custom.hidden = sel.value !== 'custom';
}
// NaN for a blank custom pause: callers check validity instead of silently sending 0 (Turbo).
export const throttleValue = (sel, custom) => parseInt(sel.value === 'custom' ? custom.value : sel.value, 10);
$('#throttle').addEventListener('change', (e) => {
  const custom = $('#throttle-custom');
  custom.hidden = e.target.value !== 'custom';
  if (!custom.hidden) custom.focus();
});

// Visible player for voice previews, so a preview can be paused, replayed or stopped.
export const previewAudio = $('#preview-audio');
function playPreview(url) {
  audio.pause(); // one voice at a time, however long the synthesis took
  if (previewAudio.src.startsWith('blob:')) URL.revokeObjectURL(previewAudio.src);
  previewAudio.src = url; previewAudio.hidden = false;
  playOr(previewAudio, () => setStatus($('#form-status'), 'The browser blocked playback. Tap Preview again to play.', 'error'));
}

$('#preview-btn').addEventListener('click', async (e) => {
  const btn = e.target, st = $('#form-status');
  btn.textContent = 'Synthesizing…';
  try {
    const blob = await locked(btn, () => api('api/preview', { method: 'POST', json: { // the answer writes no field: only the button is locked
      voice: $('#voice').value, lang: $('#lang').value,
      steps: parseInt($('#steps').value, 10) || config.default_steps, speed: parseFloat($('#speed').value),
    } }));
    playPreview(URL.createObjectURL(blob));
    setStatus(st, '');
  } catch (err) { unexpected(err); setStatus(st, `Preview failed: ${err.message}`, 'error'); }
  btn.textContent = 'Preview';
});

$('#speed').addEventListener('input', (e) => { $('#speed-out').textContent = `${Number(e.target.value).toFixed(2)}×`; });

const tabs = [$('#tab-paste'), $('#tab-file')];
function selectTab(tab) {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute('aria-selected', on);
    t.tabIndex = on ? 0 : -1;
    $(`#${t.getAttribute('aria-controls')}`).hidden = !on;
  }
  fillFromFile();
  tab.focus();
}
tabs.forEach((t, i) => {
  t.addEventListener('click', () => selectTab(t));
  t.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') selectTab(tabs[(i + 1) % 2]);
  });
});
const fileMode = () => $('#tab-file').getAttribute('aria-selected') === 'true';

// Fills title/author from the file unless the user typed one; a file without it clears the last file's.
function autofill(input, value) {
  if (!input.dataset.auto && input.value) return;
  input.value = value || '';
  if (value) input.dataset.auto = '1'; else delete input.dataset.auto;
}
['#title', '#author'].forEach((s) => $(s).addEventListener('input', (e) => delete e.target.dataset.auto));
// Title/author parsed from the picked file; only the Upload tab uses them, not pasted text.
let fileMeta = {};
let fileLang = null; // { lang, was }: the file's own language (EPUB metadata) and the pick it replaced
function fillFromFile() {
  const m = fileMode() ? fileMeta : {}, sel = $('#lang');
  autofill($('#title'), m.title);
  autofill($('#author'), m.author);
  // The book's language describes this text while the file is used; leaving it (Paste tab, another
  // file) restores the earlier pick. Either only if the user didn't change it meanwhile.
  if (fileLang) {
    const [from, to] = m.lang ? [fileLang.was, fileLang.lang] : [fileLang.lang, fileLang.was];
    const ok = langCodes(engine).includes(to);
    if (sel.value === from) { if (ok) { fillLangs(sel, to); sel.dataset.touched = '1'; sel.dispatchEvent(new Event('langswitch')); } explain(sel, ok ? '' : `${langName(to)} (the file's language) is not available for ${engineLabel(engine.name)}; kept ${langName(from)}.`); }
  }
}

async function pickFile(file) {
  const info = $('#file-info');
  selectedFile = file || null;
  $('#file').removeAttribute('aria-invalid'); // also a dropped file, which fires no change
  info.classList.remove('error');
  fileMeta = {};
  fillFromFile(); // drops the last file's title, author and language
  fileLang = null;
  if (!file) { info.textContent = ''; return; }
  info.textContent = `${file.name} — reading…`;
  const form = new FormData();
  form.append('file', file);
  const langWas = $('#lang').value; let done; // done: written once unlocked (a live region inside an inert scope is not announced)
  try { await locked($('#job-form'), async () => { // the answer fills title, author and language
    const p = await api('api/parse', { method: 'POST', form });
    if (selectedFile !== file) return; // another file was picked meanwhile
    const lang = langCodes(engine).find((l) => l === p.lang); // the full list: the filter box narrows the options
    fileMeta = p;
    if (lang) fileLang = { lang, was: langWas };
    fillFromFile();
    const chars = (p.chapters || []).reduce((n, c) => n + (c.chars || 0), 0);
    done = `${file.name} — ${p.chapters?.length || 0} chapters, ${chars.toLocaleString()} characters${lang ? ` · ${langName(lang)}` : ''}`;
  }, $('#file')); if (done) info.textContent = done; } catch (err) {
    unexpected(err);
    if (selectedFile !== file) return;
    selectedFile = null;
    fillFromFile();
    $('#file').value = '';
    info.textContent = `${file.name} — could not read it: ${err.message}`;
  }
  info.classList.toggle('error', !selectedFile);
}
$('#file').addEventListener('change', (e) => pickFile(e.target.files[0]));
const drop = $('#drop');
['dragenter', 'dragover'].forEach((ev) => drop.addEventListener(ev, (e) => { e.preventDefault(); if (creating) e.dataTransfer.dropEffect = 'none'; else drop.classList.add('over'); }));
['dragleave', 'drop'].forEach((ev) => drop.addEventListener(ev, () => drop.classList.remove('over')));
drop.addEventListener('drop', (e) => { e.preventDefault(); if (!creating && e.dataTransfer.files[0]) pickFile(e.dataTransfer.files[0]); }); // dragged text: keep the file
// A file dropped elsewhere would make the browser open it and leave the Studio: on the
// Documents page take it as the upload (also from the Paste tab), elsewhere refuse it.
['dragover', 'drop'].forEach((ev) => addEventListener(ev, (e) => {
  if (!e.dataTransfer?.types.includes('Files') || drop.contains(e.target)) return;
  e.preventDefault();
  if (view !== 'home' || creating) { e.dataTransfer.dropEffect = 'none'; return; }
  if (ev === 'drop' && e.dataTransfer.files[0]) { selectTab($('#tab-file')); pickFile(e.dataTransfer.files[0]); }
}));

$('#job-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  // Don't let an invalid value hide inside the collapsed settings.
  const invalid = [...$('#advanced').querySelectorAll('input')].find((i) => !i.hidden && !i.checkValidity());
  if (invalid) { $('#advanced').open = true; return invalid.reportValidity(); }
  const st = $('#form-status'), btn = $('#submit-btn');
  const missing = (el, msg) => { el.setAttribute('aria-invalid', 'true'); el.focus(); setStatus(st, msg, 'error'); }; // cleared on input/change
  const fields = {
    title: $('#title').value.trim() || null, author: $('#author').value.trim() || null,
    voice: $('#voice').value, lang: $('#lang').value,
    steps: parseInt($('#steps').value, 10), speed: parseFloat($('#speed').value),
    bitrate_kbps: parseInt($('#bitrate').value, 10), throttle_ms: throttleValue($('#throttle'), $('#throttle-custom')),
  };
  let req;
  if (fileMode()) {
    if (!selectedFile) return missing($('#file'), 'Choose a file to convert.');
    const form = new FormData();
    form.append('file', selectedFile);
    for (const [k, v] of Object.entries(fields)) if (v !== null && v !== '') form.append(k, v);
    req = { method: 'POST', form };
  } else {
    const text = $('#text').value.trim();
    if (!text) return missing($('#text'), 'Paste some text to convert.');
    req = { method: 'POST', json: { ...fields, text } };
  }
  const usedFile = fileMode(); // only the submitted source is cleared: the other tab keeps its text or file
  setStatus(st, 'Creating…');
  creating = true; let done;
  try {
    await locked($('#job-form'), async () => { // nothing can be typed meanwhile: the form is cleared as it was sent
      const job = await api('api/jobs', req);
      upsert(job);
      done = [`Queued “${job.title}” (${job.total_chunks} chunks).`, 'ok'];
      for (const k of usedFile ? ['title', 'author'] : ['title', 'author', 'text']) $(`#${k}`).value = '';
      if (usedFile) { $('#file').value = ''; pickFile(null); }
    }, btn);
  } catch (err) { unexpected(err); done = [err.message, 'error']; }
  creating = false;
  setStatus(st, ...done); // after the unlock, so it is announced
});

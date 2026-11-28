import { $, api, esc, playOr, setStatus, store } from './core.js';
import { config, langName } from './status.js';
import { upsert } from './jobs.js';
import { view } from './router.js';
import { audio } from './player.js';

// ---------- new document form: settings, preview, source tabs, submit ----------
export const THROTTLE_PRESETS = [['Turbo', 0], ['Balanced', 1500], ['Quiet', 4000]];
let selectedFile = null;

// Runs again once the server first answers: fields the user already changed keep their value.
export function fillDefaults() {
  const lang = $('#lang'), was = lang.value, touched = (s) => $(s).dataset.touched;
  const langs = config.langs.length ? config.langs : [config.default_lang];
  lang.innerHTML = langs.map((l) => `<option value="${esc(l)}"${l === config.default_lang ? ' selected' : ''}>${esc(langName(l))}</option>`).join('');
  if (touched('#lang') && langs.includes(was)) lang.value = was; else restore(lang);
  if (!touched('#steps')) { $('#steps').value = config.default_steps; restore($('#steps')); }
  if (!touched('#speed')) { $('#speed').value = config.default_speed; restore($('#speed')); $('#speed').dispatchEvent(new Event('input')); }
  if (!touched('#bitrate')) restore($('#bitrate'));
  const ms = parseInt(store.get('form:throttle'), 10);
  if (!touched('#throttle') && !touched('#throttle-custom')) fillThrottle($('#throttle'), $('#throttle-custom'), ms >= 0 && ms <= +$('#throttle-custom').max ? ms : config.default_throttle_ms);
  advSummary();
}
// The user's last choice (saved below) beats the server default while it is still valid.
function restore(el) {
  const v = store.get(`form:${el.id}`), was = el.value;
  if (v === null) return;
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
  if (REMEMBER.includes(id)) store.set(`form:${id}`, id === 'throttle' ? throttleValue($('#throttle'), $('#throttle-custom')) : e.target.value);
});
// Collapsed "Quality & speed" still shows the current values.
function advSummary() {
  const t = $('#throttle'), pause = throttleValue(t, $('#throttle-custom'));
  const mode = t.value !== 'custom' ? t.selectedOptions[0]?.text.replace(/ \(.*/, '') : Number.isNaN(pause) ? '' : `${pause} ms pause`;
  const steps = parseInt($('#steps').value, 10) || '?', speed = parseFloat($('#speed').value), kbps = parseInt($('#bitrate').value, 10);
  $('#adv-summary').textContent = `· ${steps} steps · ${speed.toFixed(2)}× · ${kbps} kbps${mode ? ` · ${mode}` : ''}`;
  // Plain-language effect of each setting (conversion time grows linearly with steps; see README).
  const rel = steps / (config.default_steps || 8);
  $('#steps-hint').textContent = `${steps < 5 ? 'Fast draft, rougher sound' : steps <= 12 ? 'Good balance of sound and speed' : 'Cleaner sound, slower'} · `
    + (Math.abs(rel - 1) < 0.05 ? 'default conversion time' : `${rel.toFixed(1)}× the default conversion time`);
  $('#speed-hint').textContent = speed === 1 ? 'Natural pace. Faster speech also converts faster.'
    : `${speed < 1 ? 'Slower' : 'Faster'} than natural; audio is ${Math.round(Math.abs(1 / speed - 1) * 100)}% ${speed < 1 ? 'longer' : 'shorter'}.`;
  $('#bitrate-hint').textContent = `${{ 64: 'Smallest files, fine for speech', 96: 'Clear speech, moderate size', 128: 'Best quality, larger files' }[kbps] || ''} · ≈ ${Math.round(kbps * 0.45)} MB per hour of audio`;
  $('#throttle-hint').textContent = Number.isNaN(pause) ? 'Enter the pause after each part in ms (0–60000).' : pause === 0 ? 'Full speed. Uses the CPU nonstop; fans may spin up.'
    : `Rests ${(pause / 1000).toLocaleString()} s after each part: slower, but the computer stays ${pause >= 3000 ? 'cool and quiet' : 'cooler'}.`;
}
$('#advanced').addEventListener('input', advSummary);
$('#advanced').addEventListener('change', advSummary);

export function throttleOptions(ms) {
  const preset = THROTTLE_PRESETS.some(([, v]) => v === ms);
  return THROTTLE_PRESETS.map(([n, v]) => `<option value="${v}"${v === ms ? ' selected' : ''}>${n} (${v} ms)</option>`).join('')
    + `<option value="custom"${preset ? '' : ' selected'}>Custom…</option>`;
}
function fillThrottle(sel, custom, ms) {
  sel.innerHTML = throttleOptions(ms);
  custom.value = ms;
  custom.hidden = sel.value !== 'custom';
}
// NaN for a blank custom pause: callers check validity instead of silently sending 0 (Turbo).
export const throttleValue = (sel, custom) => parseInt(sel.value === 'custom' ? custom.value : sel.value, 10);
$('#throttle').addEventListener('change', (e) => {
  const custom = $('#throttle-custom');
  custom.hidden = e.target.value !== 'custom';
  if (!custom.hidden) custom.focus();
});

// Audio element for voice previews.
export const previewAudio = new Audio();
function playPreview(url) {
  if (previewAudio.src.startsWith('blob:')) URL.revokeObjectURL(previewAudio.src);
  previewAudio.src = url;
  playOr(previewAudio, () => setStatus($('#form-status'), 'The browser blocked playback. Tap Preview again to play.', 'error'));
}
previewAudio.addEventListener('ended', () => { URL.revokeObjectURL(previewAudio.src); previewAudio.removeAttribute('src'); });

$('#preview-btn').addEventListener('click', async (e) => {
  const btn = e.target, st = $('#form-status');
  btn.disabled = true; btn.textContent = 'Synthesizing…';
  audio.pause();
  try {
    const blob = await api('api/preview', { method: 'POST', json: {
      voice: $('#voice').value, lang: $('#lang').value,
      steps: parseInt($('#steps').value, 10) || config.default_steps, speed: parseFloat($('#speed').value),
    } });
    playPreview(URL.createObjectURL(blob));
    setStatus(st, '');
  } catch (err) { setStatus(st, `Preview failed: ${err.message}`, 'error'); }
  btn.disabled = config.engine_status !== 'ok'; btn.textContent = 'Preview';
});

// ---------- new document form ----------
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
    if (sel.value === from) { sel.value = to; sel.dataset.touched = '1'; }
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
  const langWas = $('#lang').value;
  try {
    const p = await api('api/parse', { method: 'POST', form });
    if (selectedFile !== file) return; // another file was picked meanwhile
    const lang = [...$('#lang').options].find((o) => o.value === p.lang)?.value;
    fileMeta = p;
    if (lang) fileLang = { lang, was: langWas };
    fillFromFile();
    const chars = (p.chapters || []).reduce((n, c) => n + (c.chars || 0), 0);
    info.textContent = `${file.name} — ${p.chapters?.length || 0} chapters, ${chars.toLocaleString()} characters${lang ? ` · ${langName(lang)}` : ''}`;
  } catch (err) {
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
['dragenter', 'dragover'].forEach((ev) => drop.addEventListener(ev, (e) => { e.preventDefault(); drop.classList.add('over'); }));
['dragleave', 'drop'].forEach((ev) => drop.addEventListener(ev, () => drop.classList.remove('over')));
drop.addEventListener('drop', (e) => { e.preventDefault(); if (e.dataTransfer.files[0]) pickFile(e.dataTransfer.files[0]); }); // dragged text: keep the file
// A file dropped elsewhere would make the browser open it and leave the Studio: on the
// Documents page take it as the upload (also from the Paste tab), elsewhere refuse it.
['dragover', 'drop'].forEach((ev) => addEventListener(ev, (e) => {
  if (!e.dataTransfer?.types.includes('Files') || drop.contains(e.target)) return;
  e.preventDefault();
  if (view !== 'home') { e.dataTransfer.dropEffect = 'none'; return; }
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
  // Only the submitted source is cleared afterwards: the other tab keeps its text or file.
  const usedFile = fileMode(), sentFile = selectedFile;
  const sent = { title: $('#title').value, author: $('#author').value, ...(usedFile ? {} : { text: $('#text').value }) };
  btn.disabled = true;
  setStatus(st, 'Creating…');
  try {
    const job = await api('api/jobs', req);
    upsert(job);
    setStatus(st, `Queued “${job.title}” (${job.total_chunks} chunks).`, 'ok');
    // Keep anything typed or picked while the upload ran.
    for (const [k, v] of Object.entries(sent)) if ($(`#${k}`).value === v) $(`#${k}`).value = '';
    if (usedFile && selectedFile === sentFile) { $('#file').value = ''; pickFile(null); }
  } catch (err) { setStatus(st, err.message, 'error'); }
  btn.disabled = false;
});

import { $, api, unexpected, esc, patch, setStatus, locked, UserError, latest, applies, isNewer } from './core.js';
import { cloneWindow, cloningEngine, cloningEngines, defaultSteps, engineByName, engineLabel, fillLangs, langCodes } from './engine.js';
import { config, langName } from './status.js';
import { loadStyles } from './voices.js';
import { decodeMono, encodeWav, playBlob, playUrl, MAX_S, RATE } from './clone-audio.js';

// ---------- cloned voices: play reference, try, edit, delete, set as default ----------
let voices = [], defaultId = null, confirmId = null, editId = null;
const REFOCUS = { play: 'play', try: 'try', delete: 'delete-no', 'delete-no': 'delete', cancel: 'edit' };
export const defaultVoiceId = () => defaultId ?? config.default_voice;
let loadError = false, stEl = null; // the status line of the section being used; none: every section's
const statusOf = (el) => el.closest('.vsec')?.querySelector('[data-clone-status]');
const status = (msg, kind) => { for (const el of stEl?.isConnected ? [stEl] : document.querySelectorAll('[data-clone-status]')) setStatus(el, msg, kind); };
export const hasClones = (eng) => voices.some((v) => v.engine === eng);

export async function loadClones() {
  const mine = latest('clones'); // an older answer arriving after a newer one is dropped before it touches anything
  let vs, def;
  try {
    vs = cloningEngines().length ? await api('api/voices') : []; // 501 without a cloning engine
    if (!isNewer('clones', mine)) return;
    def = (await api('api/settings')).default_voice ?? null;
  } catch (err) { unexpected(err); if (!isNewer('clones', mine)) return; stEl = null; loadError = true; return status(err.message, 'error'); }
  if (!applies('clones', mine)) return;
  voices = vs; defaultId = def;
  if (loadError) { loadError = false; status(''); } // an older good answer applied after a newer failure: the error no longer holds
  if (!voices.some((v) => v.id === editId)) editId = null; // its voice is gone (deleted here or elsewhere)
  render();
  await loadStyles(); // keeps the Documents form's voice list in step
}

const btn = (act, label, extra = '') => `<button type="button" class="btn tiny${extra}" data-cv="${act}">${label}</button>`;
function row(v) {
  const isDef = v.id === defaultId, n = esc(v.name);
  const del = confirmId === v.id
    ? `<span>Delete “${n}”?</span>${btn('delete-yes', 'Delete voice', ' danger solid')}${btn('delete-no', 'Don\'t delete')}`
    : btn('delete', `Delete<span class="sr-only"> ${n}</span>`, ' danger');
  return `<li data-id="${esc(v.id)}"><span class="name">${n} <span class="muted small">${esc(langName(v.language))}</span>${isDef ? ' <span class="badge completed">Default</span>' : ''}</span>
    <span class="actions">${btn('play', `▶ Reference<span class="sr-only"> of ${n}</span>`)}${btn('try', `Try<span class="sr-only"> ${n}</span>`)}
    ${isDef ? '' : btn('default', `Set as default<span class="sr-only">: ${n}</span>`)}${btn('edit', `Edit<span class="sr-only"> ${n}</span>`)}${del}</span>
    ${editId === v.id ? editForm(v) : ''}</li>`;
}
const field = (id, label, input, hide = false) => `<div class="field"${hide ? ' hidden' : ''}><label for="${id}">${label}</label>${input}</div>`;
function editForm(v) {
  const w = cloneWindow(v.engine), noText = engineByName(v.engine)?.clone_needs_text === false;
  return `<form class="clone-edit" data-edit${saving.has(v.id) ? ' inert aria-busy="true"' : ''}><div class="grid">
    ${field('ce-name', 'Name', `<input id="ce-name" value="${esc(v.name)}" maxlength="80" required>`)}
    ${field('ce-lang', 'Language', `<input type="search" class="lang-q" data-for="ce-lang" placeholder="Filter…" aria-label="Filter languages"><select id="ce-lang"></select>`)}
    </div>${field('ce-text', 'Reference text', `<textarea id="ce-text" rows="2" maxlength="500">${esc(v.ref_text)}</textarea>`, noText)}
    ${noText ? `<p class="hint">${esc(engineLabel(v.engine))} does not need the transcript: its prompt text is never read.</p>` : ''}
    ${field('ce-notes', 'Notes', `<textarea id="ce-notes" rows="2" maxlength="1000">${esc(v.notes)}</textarea>`)}
    ${field('ce-audio', 'Replace the reference audio (optional)', '<input type="file" id="ce-audio" accept="audio/*,video/*">')}
    <p class="hint">A replacement needs at least ${w.min} s; ${engineLabel(v.engine)} uses its first ${w.max} s, and a file longer than ${MAX_S} s is cut to its first ${MAX_S} s. For finer trimming, make a new voice.</p>
    <div class="controls">${btn('save', 'Save changes', ' primary').replace('type="button"', 'type="submit"')}${btn('cancel', 'Cancel')}</div></form>`;
}
const saving = new Set(); // ids of the voices whose edit Save is in flight: a redraw (the poll) draws only their forms locked
const focusBtn = (id, act) => $(`li[data-id="${CSS.escape(id)}"] [data-cv="${act}"]`)?.focus(); // render() rebuilt the buttons
function render() {
  const boxes = document.querySelectorAll('.clone-list');
  if (!boxes.length) return; // the Voices page is not built yet
  // An open Edit form keeps its unsaved input (and chosen file) across re-renders.
  const same = $('.clone-edit')?.closest('li').dataset.id === editId; // the open form is the one being drawn: another voice's form starts clean
  const q = same && $('.lang-q[data-for="ce-lang"]')?.value; // this form's own box, not the first one on the page
  const kept = same && $('#ce-lang')?.value;
  for (const box of boxes) {
    const mine = voices.filter((v) => v.engine === box.dataset.engine);
    patch(box, mine.length ? `<ul class="voice-rows">${mine.map(row).join('')}</ul>` : '<p class="muted small">No cloned voices yet. Make one below.</p>');
  }
  const sel = $('#ce-lang');
  if (!sel) return;
  const ev = voices.find((v) => v.id === editId);
  sel.dataset.engine = ev.engine; // a fresh select of the same engine: its filter stays
  if (q) $('.lang-q[data-for="ce-lang"]').value = q;
  fillLangs(sel, kept || ev.language, engineByName(ev.engine));
}

// v: a cloned voice, or {id, name, engine} of a style (no language of its own: the default one, if the engine has it).
let lastTry; // the latest Try wins: an older answer neither plays nor writes
export async function tryVoice(v, st) {
  const mine = lastTry = { st }, busy = `Synthesizing a sample with “${v.name}”…`;
  const overtaken = () => { if (mine === lastTry) return false; if (st !== lastTry.st && st.textContent === busy) setStatus(st, ''); return true; };
  const eng = engineByName(v.engine) ?? cloningEngine(), codes = langCodes(eng);
  const lang = v.language ?? (codes.includes(config.default_lang) ? config.default_lang : codes[0]);
  setStatus(st, busy);
  try {
    const blob = await api('api/preview', { method: 'POST', json: { voice: v.id, lang, steps: defaultSteps(eng) } });
    if (overtaken()) return;
    setStatus(st, '');
    await playBlob(blob, st);
  } catch (err) { unexpected(err); if (!overtaken()) setStatus(st, `Preview failed: ${err.message}`, 'error'); }
}

// One lock for all three "Set as default" lists, so a second choice can't overtake the first. Returns the [message, kind] to show once unlocked.
export function setDefault(id, name) {
  return locked($('#voice-sections'), async () => {
    let out = [`“${name}” is now the default voice.`, 'ok'];
    try { await api('api/settings', { method: 'PATCH', json: { default_voice: id } }); } catch (err) { unexpected(err); out = [err.message, 'error']; }
    await loadClones(); // reloads the default and both lists
    return out;
  });
}

async function saveEdit(v) {
  const file = $('#ce-audio').files[0], now = { name: $('#ce-name').value.trim(), language: $('#ce-lang').value, ref_text: $('#ce-text').value.trim(), notes: $('#ce-notes').value };
  const changes = Object.fromEntries(Object.entries(now).filter(([k, x]) => x !== (k === 'ref_text' ? v.ref_text.trim() : v[k]) && !(file && k === 'ref_text'))); // changed fields only; with a file the text goes with the PUT
  let fd = null; // validate the replacement before anything is saved
  if (file) {
    const pcm = (await decodeMono(await file.arrayBuffer())).slice(0, MAX_S * RATE);
    const min = cloneWindow(v.engine).min;
    if (pcm.length < min * RATE) throw new UserError(`The audio is shorter than ${min} s.`);
    fd = new FormData();
    fd.append('audio', encodeWav(pcm), 'ref.wav');
    fd.append('ref_text', now.ref_text);
  }
  if (fd) await api(`api/voices/${v.id}/audio`, { method: 'PUT', form: fd });
  if (Object.keys(changes).length) await api(`api/voices/${v.id}`, { method: 'PATCH', json: changes });
  return now.name; // what was sent: the status names it
}

$('#voice-sections').addEventListener('click', async (e) => {
  const b = e.target.closest('.clone-list button[data-cv]'), id = b?.closest('li').dataset.id, v = voices.find((x) => x.id === id);
  if (!b || b.type === 'submit') return; // the form's submit handler takes it
  const act = b.dataset.cv;
  stEl = statusOf(b);
  status('');
  confirmId = act === 'delete' ? id : null;
  if (act === 'edit' || act === 'cancel') editId = act === 'edit' ? id : null;
  if (act === 'try') { render(); focusBtn(id, 'try'); return tryVoice(v, stEl); } // not locked: the focus stays where the user goes meanwhile
  if (act === 'default') {
    const out = await setDefault(id, v.name);
    if (!loadError) status(...out); // a failed reload's message stays
    return focusBtn(id, 'edit');
  }
  if (act === 'delete-yes') {
    const box = `.clone-list[data-engine="${CSS.escape(v.engine)}"]`;
    let out = [`Deleted “${v.name}”.`, 'ok'];
    await locked(b.closest('li'), async () => {
      try { await api(`api/voices/${id}`, { method: 'DELETE' }); } catch (err) { unexpected(err); out = [err.message, 'error']; }
      await loadClones();
    }, () => $(`li[data-id="${CSS.escape(id)}"] [data-cv="delete"]`) ?? $(`${box} [data-cv="edit"]`) ?? $(box)?.nextElementSibling?.querySelector('summary')); // this row's Delete, else stay in the engine's section
    if (!loadError) status(...out);
    return;
  }
  if (act === 'play') try { await playUrl(`api/voices/${id}/audio`, b.closest('.clone-list')); } catch (err) { unexpected(err); status(err.message, 'error'); }
  render();
  if (act === 'edit') $('#ce-name')?.focus(); else focusBtn(id, REFOCUS[act]);
});
$('#voice-sections').addEventListener('submit', async (e) => {
  if (!e.target.closest('.clone-list')) return;
  e.preventDefault();
  stEl = statusOf(e.target);
  const v = voices.find((x) => x.id === editId), id = v.id; // the voice of THIS form: another Edit may open while the request runs
  if (saving.has(id)) return;
  status('Saving…');
  try {
    saving.add(id);
    const mine = await locked(e.target, async () => { // save, close and reload all run locked: the form unlocks showing the final state
      try {
        const name = await saveEdit(v), open = editId === id;
        if (open) editId = null;
        status(`Saved “${name}”.`, 'ok');
        await loadClones();
        return open;
      } finally { saving.delete(id); render(); }
    }, stEl);
    if (mine) focusBtn(id, 'edit');
  }
  catch (err) { unexpected(err); status(err.message, 'error'); }
});

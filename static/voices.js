import { $, api, esc, setStatus, store } from './core.js';
import { fillAbout } from './about.js';
import { config } from './status.js';
import { view } from './router.js';

// ---------- voices ----------
export let styles = [];
export async function loadStyles() {
  clearTimeout(loadStyles.retry);
  const had = styles.length; // the user's pick counts only if real voices were shown
  try { styles = (await api('v1/styles')).styles || []; } catch { loadStyles.retry = setTimeout(loadStyles, 5000); return; } // keep the last list
  const sel = $('#voice'), was = had && sel.value;
  sel.innerHTML = styles.length ? styles.map((s) => `<option value="${esc(s.name)}">${esc(s.name)}${s.kind === 'builtin' ? '' : ' (custom)'}</option>`).join('')
    : `<option value="" disabled selected>${config.engine_status === 'loading' ? 'Loading voices…' : 'No voices available'}</option>`;
  // A remembered voice that was deleted falls back to the default.
  const pick = [was, store.get('form:voice'), config.default_voice].find((v) => v && styles.some((s) => s.name === v));
  if (pick) sel.value = pick;
  renderVoices();
  if (view === 'about') fillAbout();
}
let voiceConfirm = null; // custom voice showing the inline delete confirmation
function renderVoices() {
  const del = (s) => (voiceConfirm === s.name
    ? `<span>Delete “${esc(s.name)}”?</span><button type="button" class="btn tiny danger solid" data-voice="delete-yes">Delete voice</button><button type="button" class="btn tiny" data-voice="delete-no">Don't delete</button>`
    : `<button type="button" class="btn tiny danger" data-voice="delete" aria-label="Delete voice ${esc(s.name)}">Delete</button>`);
  const builtin = styles.filter((s) => s.kind === 'builtin'), custom = styles.filter((s) => s.kind !== 'builtin');
  $('#voice-list').innerHTML = !styles.length
    ? '<p class="muted">No voices loaded yet. They appear once the engine has started.</p>'
    : `<h3>Built-in <span class="muted">${builtin.length}</span></h3>
      <ul class="voice-list">${builtin.map((s) => `<li>${esc(s.name)}</li>`).join('')}</ul>
      <h3>Custom <span class="muted">${custom.length}</span></h3>
      ${custom.length ? `<ul class="voice-rows">${custom.map((s) => `<li data-name="${esc(s.name)}"><span class="name">${esc(s.name)}</span><span class="actions">${del(s)}</span></li>`).join('')}</ul>`
        : '<p class="muted small">No custom voices yet. Import a style file below.</p>'}`;
}
$('#voice-list').addEventListener('click', async (e) => {
  const btn = e.target.closest('button[data-voice]'), name = btn?.closest('li').dataset.name;
  if (!btn) return;
  const action = btn.dataset.voice;
  voiceConfirm = action === 'delete' ? name : null;
  if (action === 'delete-yes') {
    btn.disabled = true; // a double click would send a second DELETE whose error hides the success
    try {
      await api(`api/voices/${encodeURIComponent(name)}`, { method: 'DELETE' });
      setStatus($('#voices-status'), `Deleted “${name}”.`, 'ok');
    } catch (err) { btn.disabled = false; setStatus($('#voices-status'), err.message, 'error'); }
    await loadStyles();
    return $('#imp-file').focus(); // the row and its buttons are gone
  }
  renderVoices();
  const row = $(`li[data-name="${CSS.escape(name)}"]`, $('#voice-list'));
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
  try {
    const r = await api(`v1/styles/import${$('#imp-overwrite').checked ? '?overwrite=true' : ''}`, { method: 'POST', form });
    setStatus(st, `Imported “${r.name}”.`, 'ok');
    e.target.reset();
    loadStyles();
  } catch (err) { setStatus(st, err.message, 'error'); }
});

export function enterVoices() { voiceConfirm = null; setStatus($('#voices-status'), ''); loadStyles(); }

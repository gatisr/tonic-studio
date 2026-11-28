import { $, api, esc, fmtBytes, setStatus, store } from './core.js';
import { jobs } from './jobs.js';
import { closePlayer, openPlayer, player, posKey } from './player.js';

// ---------- files (every MP3 in the output folder, also ones whose document was deleted) ----------
let files = [], fileConfirm = null;
export async function loadFiles() {
  try { files = (await api('api/files')).files || []; } catch (err) { return setStatus($('#files-status'), `Could not load files: ${err.message}`, 'error'); }
  const total = files.reduce((n, f) => n + f.size_bytes, 0);
  setStatus($('#files-status'), `${files.length} MP3 file${files.length === 1 ? '' : 's'} · ${fmtBytes(total)} in the output folder.`);
  renderFiles();
}
function renderFiles() {
  $('#files-body').innerHTML = files.map((f) => {
    // Every row has the same buttons: name the file for screen readers.
    const b = (action, label, cls = '') => `<button type="button" class="btn tiny ${cls}" data-file="${action}" aria-label="${esc(label.replace('▶ ', ''))}: ${esc(f.name)}">${label}</button>`;
    return `<tr data-name="${esc(f.name)}">
    <td class="path">${esc(f.name)}</td><td>${fmtBytes(f.size_bytes)}</td><td>${new Date(f.modified_at * 1000).toLocaleString()}</td>
    <td class="path">${f.job_id ? esc(f.job_title || f.job_id) : '<span class="muted">— no document</span>'}</td>
    <td><div class="actions">${fileConfirm === f.name
      ? `<span>Delete this MP3?${f.job_id ? ' The document stays, without audio.' : ''}</span>${b('delete-yes', 'Delete MP3', 'danger solid')}${b('delete-no', "Don't delete")}`
      : `${b('play', '▶ Play')}<a class="btn tiny" href="api/files/${encodeURIComponent(f.name)}" download aria-label="Download: ${esc(f.name)}">Download</a>${b('delete', 'Delete', 'danger')}`}</div></td></tr>`;
  }).join('')
    || '<tr><td colspan="5" class="muted">No MP3 files yet.</td></tr>';
}
$('#files-refresh').addEventListener('click', loadFiles);
$('#files-body').addEventListener('click', async (e) => {
  const btn = e.target.closest('button[data-file]');
  const f = btn && files.find((x) => x.name === btn.closest('tr').dataset.name);
  if (!f) return;
  const action = btn.dataset.file, url = `api/files/${encodeURIComponent(f.name)}`;
  fileConfirm = action === 'delete' ? f.name : null;
  if (action === 'play') {
    const j = f.job_id && jobs.get(f.job_id);
    return j?.output_file === f.name ? openPlayer(j, true) : openPlayer({ id: `file:${f.name}`, title: f.name }, true, undefined, url);
  }
  if (action === 'delete-yes') {
    btn.disabled = true; // a double click would send a second DELETE (as in act())
    try {
      await api(url, { method: 'DELETE' });
      // closePlayer saves the position, so forget it afterwards (and the job's, whose MP3 this was).
      if (player.jobId === `file:${f.name}` || (player.jobId === f.job_id && !player.live)) closePlayer();
      store.del(posKey(`file:${f.name}`));
      if (f.job_id) store.del(posKey(f.job_id));
    } catch (err) { btn.disabled = false; await loadFiles(); return setStatus($('#files-status'), err.message, 'error'); } // e.g. already gone
    await loadFiles();
    return $('#files-refresh').focus(); // the row and its buttons are gone
  }
  renderFiles();
  const row = $(`tr[data-name="${CSS.escape(f.name)}"]`, $('#files-body'));
  $(`[data-file="${action === 'delete' ? 'delete-no' : 'delete'}"]`, row)?.focus();
});

export function enterFiles() { fileConfirm = null; loadFiles(); }

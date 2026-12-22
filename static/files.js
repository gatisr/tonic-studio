import { $, api, unexpected, esc, fmtBytes, patch, setStatus, locked, bgSay, bgOwns, store, latest, applies, isNewer } from './core.js';
import { jobs } from './jobs.js';
import { closePlayer, openPlayer, player, posKey } from './player.js';

// ---------- files (every MP3 in the output folder, also ones whose document was deleted) ----------
let files = [], fileConfirm = null;
// A background refresh (a job finished) never replaces a message of a user action; its own messages are background ones.
export async function loadFiles(bg = false) {
  const note = (msg, kind) => { const el = $('#files-status'); if (!bg || !el.textContent || bgOwns(el)) bgSay(el, 'files', msg, kind); };
  const mine = latest('files');
  try { const got = (await api('api/files')).files || []; if (!applies('files', mine)) return; files = got; } catch (err) { unexpected(err); if (!isNewer('files', mine)) return; return note(`Could not load files: ${err.message}`, 'error'); }
  const total = files.reduce((n, f) => n + f.size_bytes, 0);
  note(`${files.length} MP3 file${files.length === 1 ? '' : 's'} · ${fmtBytes(total)} in the output folder.`);
  renderFiles();
}
function renderFiles() {
  patch($('#files-body'), files.map((f) => {
    // Every row has the same buttons: name the file for screen readers.
    const b = (action, label, cls = '') => `<button type="button" class="btn tiny ${cls}" data-file="${action}" aria-label="${esc(label.replace('▶ ', ''))}: ${esc(f.name)}">${label}</button>`;
    return `<tr data-name="${esc(f.name)}">
    <td class="path">${esc(f.name)}</td><td>${fmtBytes(f.size_bytes)}</td><td>${new Date(f.modified_at * 1000).toLocaleString()}</td>
    <td class="path">${f.job_id ? esc(f.job_title || f.job_id) : '<span class="muted">— no document</span>'}</td>
    <td><div class="actions">${fileConfirm === f.name
      ? `<span>Delete this MP3?${f.job_id ? ' The document stays, without audio.' : ''}</span>${b('delete-yes', 'Delete MP3', 'danger solid')}${b('delete-no', "Don't delete")}`
      : `${b('play', '▶ Play')}<a class="btn tiny" data-file="download" href="api/files/${encodeURIComponent(f.name)}" download aria-label="Download: ${esc(f.name)}">Download</a>${b('delete', 'Delete', 'danger')}`}</div></td></tr>`;
  }).join('')
    || '<tr><td colspan="5" class="muted">No MP3 files yet.</td></tr>');
}
$('#files-refresh').addEventListener('click', () => loadFiles());
$('#files-body').addEventListener('click', async (e) => {
  const btn = e.target.closest('button[data-file]');
  const f = btn && files.find((x) => x.name === btn.closest('tr').dataset.name);
  if (!f) return;
  const action = btn.dataset.file, url = `api/files/${encodeURIComponent(f.name)}`;
  const was = fileConfirm;
  fileConfirm = action === 'delete' ? f.name : null;
  if (action === 'play' && was) renderFiles(); // Play on another row cancels an open confirmation
  if (action === 'play') {
    const j = f.job_id && jobs.get(f.job_id);
    return j?.output_file === f.name ? openPlayer(j, true) : openPlayer({ id: `file:${f.name}`, title: f.name }, true, undefined, url);
  }
  if (action === 'delete-yes') {
    let failed;
    await locked(btn.closest('tr'), async () => { // the row: a second click would send a second DELETE
      try {
        await api(url, { method: 'DELETE' });
        // closePlayer saves the position, so forget it afterwards (and the job's, whose MP3 this was).
        if (player.jobId === `file:${f.name}` || (player.jobId === f.job_id && !player.live)) closePlayer();
        store.del(posKey(`file:${f.name}`));
        if (f.job_id) store.del(posKey(f.job_id));
      } catch (err) { unexpected(err); failed = err.message; } // e.g. already gone
      await loadFiles();
    }, () => $(`tr[data-name="${CSS.escape(f.name)}"] [data-file="delete"]`, $('#files-body')) ?? $('#files-refresh')); // this row's Delete; gone with the row
    if (failed) setStatus($('#files-status'), failed, 'error');
    return;
  }
  renderFiles();
  const row = $(`tr[data-name="${CSS.escape(f.name)}"]`, $('#files-body'));
  $(`[data-file="${action === 'delete' ? 'delete-no' : 'delete'}"]`, row)?.focus();
});

export function enterFiles() { fileConfirm = null; loadFiles(); }

import { $, api, isLocked, unexpected, esc, fmtBytes, fmtDur, fmtMs, fmtSpeed, patch, setText, store } from './core.js';
import { loadConfig } from './status.js';
import { THROTTLE_PRESETS, throttleOptions } from './form.js';
import { loadFiles } from './files.js';
import { chunkTimers, chunksChanged, patchChunks, refreshChunks, refreshSoon } from './textview.js';
import { view } from './router.js';
import { jobMeta, syncThrottle } from './job-meta.js';
import { closePlayer, handOver, openPlayer, player, posKey, setSub, updateChapters, waitingText } from './player.js';

export const jobs = new Map();
export const confirming = new Set(); // job ids showing the inline delete confirmation
const statusLabel = (j) => (j.can_continue ? 'partial' : j.status === 'paused_error' ? 'needs attention' : j.status);
const ACTIVE = ['queued', 'running', 'paused', 'paused_error'];
// Fully converted: chunk files are gone after the final merge, so listen via the merged stream.
const finished = (j) => j.status === 'completed' && j.has_output && !j.can_continue;
// Done chunk files still exist (they are deleted by the final merge and on cancel).
export const chunkAudio = (j) => j.done_chunks > 0 && j.status !== 'cancelled' && (j.status !== 'completed' || j.can_continue);
export const textOpen = new Set(); // job ids with the text view open
export const actionErrors = new Map(); // job id -> last failed action's message, shown on its card
export const chunkData = new Map(); // job id -> chunks list (text view + live player)
export const liveKey = (id) => `live:${id}`;
const runningJob = () => [...jobs.values()].find((j) => j.status === 'running');
// "Move to front" only where it changes something: a queued job behind others, a running/paused one others wait behind.
function canMoveFront(j) {
  if (j.status === 'queued') return j.queue_position > 1 || !!runningJob();
  if (j.status === 'running') return [...jobs.values()].some((o) => o.id !== j.id && o.status === 'queued');
  return false;
}
export const livePos = (id) => { try { return JSON.parse(store.get(liveKey(id))); } catch (e) { unexpected(e); return null; } };

function liveHtml(j) {
  const pct = Math.max(0, Math.min(100, j.percent || 0));
  const speed = fmtSpeed(j.total_duration_ms, j.total_synth_ms);
  const stats = [
    [`${pct.toFixed(1)}%`], [`${j.done_chunks}/${j.total_chunks} chunks`], [`${fmtDur(j.total_duration_ms)} of audio`],
    [j.total_synth_ms > 0 && `${fmtMs(j.total_synth_ms)} converting${speed && ` · ${speed} real time`}`,
      'Time spent converting the finished parts, without the pauses between them; speed = audio length ÷ conversion time'],
    [j.total_wall_ms > 0 && `${fmtMs(j.total_wall_ms)} incl. pauses`, 'Time of the finished parts including the pauses between them'],
    [j.status === 'running' && j.eta_secs != null && `ETA ${fmtDur(j.eta_secs * 1000)}`],
  ].filter(([t]) => t)
    .map(([t, title]) => `<span${title ? ` title="${esc(title)}"` : ''}>${esc(t)}</span>`).join('');
  return `<div class="bar" role="progressbar" aria-label="Progress of ${esc(j.title)}" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${pct.toFixed(0)}"><div style="width:${pct}%"></div></div>
    <div class="stats">${stats}</div>
    ${j.status === 'queued' && j.queue_position ? `<p class="snippet">Waiting · #${j.queue_position} in queue${runningJob() ? ` · after “${esc(runningJob().title)}”` : ''}</p>` : ''}
    ${j.status === 'running' && j.current_snippet ? `<p class="snippet">“${esc(j.current_snippet)}”</p>` : ''}
    ${j.status === 'failed' && j.error_message ? `<p class="status error"><strong>Failed:</strong> ${esc(j.error_message)}</p>` : ''}`;
}

function controlsHtml(j) {
  const b = (action, label, cls = '', attrs = '') => `<button type="button" class="btn ${cls}" data-action="${action}"${attrs}>${label}</button>`;
  const out = [];
  if (j.status === 'paused_error') {
    out.push(`<div class="warnbox" role="alert">
      <p><strong>Chunk ${j.error_chunk_idx != null ? j.error_chunk_idx + 1 : '?'} failed:</strong> ${esc(j.error_message || 'unknown error')}</p>
      <label for="edit-${j.id}">Chunk text</label>
      <textarea id="edit-${j.id}" rows="4">${esc(j.error_chunk_text || '')}</textarea>
      <p class="muted small">Edit the text and save, or retry as is (the error may be temporary). Skipping leaves this text out of the audio.</p>
      <div class="controls">${b('save-chunk', 'Save &amp; Resume', 'primary')}${b('resume', 'Retry')}${b('skip-chunk', 'Skip chunk &amp; Resume')}</div>
    </div>`);
  }
  if (['queued', 'running', 'paused'].includes(j.status)) {
    out.push(`<label class="sr-only" for="thr-${j.id}">CPU load mode</label>
      <select id="thr-${j.id}" class="throttle-select" data-action="throttle" title="CPU load: pause between chunks">${throttleOptions(j.throttle_ms)}</select>
      <input type="number" min="0" max="60000" value="${j.throttle_ms}" data-action="throttle-custom" required aria-label="Custom pause between chunks in ms"${THROTTLE_PRESETS.some(([, v]) => v === j.throttle_ms) ? ' hidden' : ''}>`);
  }
  if (j.status === 'queued' || j.status === 'running') out.push(b('pause', 'Pause'));
  if (j.status === 'paused') out.push(b('resume', 'Resume', 'primary'));
  if (j.status === 'failed') out.push(b('resume', 'Retry', 'primary'));
  if (canMoveFront(j)) out.push(b('front', 'Move to front'));
  if (j.can_continue) out.push(b('resume', 'Continue', 'primary'));
  if ((ACTIVE.includes(j.status) || j.status === 'failed') && j.done_chunks > 0) out.push(b('partial', 'Save MP3 so far', '', ' title="Build an MP3 from the finished parts; conversion can continue later"'));
  if (chunkAudio(j)) {
    out.push(b('listen', listenLabel(j.id), 'primary',
      ' title="Listen while converting: plays the finished parts, the rest follows as it is ready"'));
  }
  if (j.has_output) {
    out.push(b('play', j.can_continue ? '▶ Play partial' : '▶ Play', finished(j) ? 'primary' : ''),
      `<a class="btn" data-action="download" href="api/jobs/${encodeURIComponent(j.id)}/download" download>Download ${j.can_continue ? 'partial ' : ''}MP3</a>`,
      `<a class="btn" data-action="chapters" href="api/jobs/${encodeURIComponent(j.id)}/download/chapters.zip" download>${j.can_continue ? 'Partial chapters' : 'Chapters'} ZIP</a>`);
  }
  if (j.output_file) out.push(`<span class="file-info muted small" title="MP3 file in the output folder (see Files)">📄 ${esc(j.output_file)}${j.output_bytes != null ? ` · ${fmtBytes(j.output_bytes)}` : ''}</span>`);
  else if (j.status === 'completed' && !j.can_continue) out.push('<span class="file-info muted small">The MP3 file was deleted.</span>');
  if (j.total_chunks > 0) out.push(b('text', textOpen.has(j.id) ? 'Hide text' : 'Show text', '', ` aria-expanded="${textOpen.has(j.id)}"`));
  if (j.status === 'merging') {
    out.push('<span class="muted small">Building the MP3…</span>');
  } else if (confirming.has(j.id)) {
    out.push(`<div class="confirm" role="group" aria-label="Confirm delete">
      <span>${ACTIVE.includes(j.status) ? 'Stop converting and delete?' : 'Delete?'}</span>
      ${j.output_file ? b('delete-all', 'Delete document and MP3', 'danger solid') + b('delete-keep', 'Delete document, keep MP3 (stays in Files)', 'danger')
        : b('delete-all', 'Delete document', 'danger solid')}
      ${b('delete-no', "Don't delete")}</div>`);
  } else {
    out.push(b('delete', 'Delete', 'danger'));
  }
  return out.join('');
}

const listenLabel = (id) => { const p = livePos(id); return p?.chunk_idx > 0 ? `▶ Listen from part ${p.chunk_idx + 1}` : '▶ Listen'; };

// Controls are only re-rendered when something they depend on changes, so a half-edited
// textarea or open <select> survives the per-chunk SSE updates; the Listen label is patched in place.
const controlsKey = (j) => [j.status, j.has_output, j.output_file, j.output_bytes, j.can_continue, j.error_chunk_idx, j.error_message, j.done_chunks > 0, j.total_chunks > 0,
  canMoveFront(j), confirming.has(j.id)].join('|');

export function renderJob(j) {
  let el = document.getElementById(`job-${j.id}`);
  if (!el) {
    el = document.createElement('article');
    el.id = `job-${j.id}`;
    el.dataset.id = j.id;
    el.innerHTML = '<div class="job-head"><div><h3></h3><p class="muted small meta"></p></div><span class="badge"></span></div><div class="live"></div><div class="controls"></div><p class="act-error small" role="status"></p><div class="text-view" hidden></div>';
  }
  el.className = `job ${j.status}`;
  $('h3', el).textContent = j.title;
  $('.meta', el).textContent = jobMeta(j);
  const badge = $('.badge', el);
  badge.className = `badge ${j.can_continue ? 'partial' : j.status}`;
  badge.textContent = statusLabel(j) + (j.can_continue ? ` · ${j.done_chunks}/${j.total_chunks}` : '');
  patch($('.live', el), liveHtml(j));
  setText($('.act-error', el), actionErrors.get(j.id) || '');
  const key = controlsKey(j), controls = $('.controls', el); if (el.dataset.key !== key && !isLocked(controls, () => jobs.has(j.id) && renderJob(jobs.get(j.id)))) { // a locked card action is in flight: the controls are redrawn when it ends (S1)
    el.dataset.key = key;
    const focused = controls.contains(document.activeElement) && document.activeElement.dataset.action;
    const old = $('textarea', controls), top = old?.scrollTop; // patch() keeps a half-edited stuck chunk (same chunk) and the caret
    patch(controls, controlsHtml(j));
    const thr = $('[data-action="throttle"]', controls); if (thr) $('[data-action="throttle-custom"]', controls).hidden = thr.value !== 'custom'; // a carried "Custom…" choice shows its field
    if (top != null && $('textarea', controls)) $('textarea', controls).scrollTop = top;
    // Keep keyboard users in place when the focused action is gone (Pause → Resume: the card's first control).
    if (focused && !controls.contains(document.activeElement)) ($(`[data-action="${focused}"]`, controls) || $('button', controls))?.focus();
  }
  syncThrottle(controls, j.throttle_ms);
  const listen = $('[data-action="listen"]', el), label = listenLabel(j.id);
  if (listen && listen.textContent !== label) listen.textContent = label;
  return el;
}

export function renderAll() {
  const list = $('#jobs');
  const sorted = [...jobs.values()].reverse().sort((a, b) => b.created_at - a.created_at);
  if (!sorted.length) { list.innerHTML = '<p class="muted empty">No documents yet.</p>'; return; }
  $('.empty', list)?.remove();
  sorted.forEach((j, i) => {
    const el = renderJob(j);
    if (list.children[i] !== el) list.insertBefore(el, list.children[i] || null);
  });
  for (const el of [...list.children]) if (!jobs.has(el.dataset.id)) el.remove();
}

const chunkKey = (j) => [j.status, j.done_chunks, j.current_chunk_idx].join('|');
export function upsert(j, render = true) {
  const prev = jobs.get(j.id), mine = player.jobId === j.id;
  jobs.set(j.id, j);
  if (prev && prev.status !== j.status) {
    actionErrors.delete(j.id);
    if (j.status === 'merging') confirming.delete(j.id);
    $('#job-announce').textContent = `${j.title}: ${statusLabel(j)}`;
  }
  if (render) renderAll();
  if (mine) updateChapters(j);
  if ((textOpen.has(j.id) || (mine && player.live)) && (!prev || chunkKey(prev) !== chunkKey(j))) {
    if (prev && patchChunks(prev, j)) chunksChanged(j.id);
    // Each refresh downloads every chunk's text: while running, at most one per few seconds unless the player waits.
    else if (j.status === 'running' && !(mine && player.live && player.waiting)) refreshSoon(j.id); else refreshChunks(j.id);
  }
  if (mine && player.live && finished(j)) handOver(j);
  else if (mine && player.live && player.waiting && $('#player-sub').textContent !== waitingText(j)) setSub(waitingText(j));
  if (view === 'files' && (prev?.output_file !== j.output_file || prev?.output_bytes !== j.output_bytes)) loadFiles(true);
}
export function removeJob(id) {
  jobs.delete(id);
  confirming.delete(id);
  textOpen.delete(id);
  chunkData.delete(id);
  clearTimeout(chunkTimers.get(id));
  chunkTimers.delete(id);
  actionErrors.delete(id);
  if (player.jobId === id) closePlayer(); // saves the position, so delete it afterwards
  store.del(posKey(id));
  store.del(liveKey(id));
  renderAll();
  if (view === 'files') loadFiles(true);
}

export const jobUrl = (j, rest = '') => `api/jobs/${encodeURIComponent(j.id)}${rest}`;

// ---------- live events ----------
// The first event of every (re)connection is a snapshot of all jobs: it replaces the local list,
// so jobs deleted while disconnected disappear too.
let firstSnapshot = true;
function applySnapshot(list) {
  const ids = new Set(list.map((j) => j.id));
  for (const id of [...jobs.keys()]) if (!ids.has(id)) removeJob(id);
  for (const j of [...list].reverse()) upsert(j, false); // the server lists newest first: arrival order = age, so equal created_at sorts newest first (renderAll)
  renderAll();
  if (firstSnapshot) {
    firstSnapshot = false;
    const last = jobs.get(store.get('lastJob'));
    if (last && last.has_output) openPlayer(last, false);
  }
}
let sseRetry = null;
export function connectEvents() {
  const es = new EventSource('api/events');
  const live = $('#live');
  const on = (name, fn) => es.addEventListener(name, (e) => fn(JSON.parse(e.data)));
  es.addEventListener('open', () => {
    live.textContent = ''; // only show the connection when it's broken
    if (!firstSnapshot) loadConfig(); // reconnected: the server may have restarted
  });
  es.addEventListener('error', () => {
    live.textContent = 'Reconnecting…';
    loadConfig(); // shows "Server offline" (and keeps polling) while it is down
    // No snapshot yet (e.g. a proxy that buffers event streams): load the list once by plain GET.
    if (firstSnapshot) {
      api('api/jobs').then((r) => firstSnapshot && applySnapshot(r.jobs || []))
        .catch((err) => { unexpected(err); $('#jobs').innerHTML = '<p class="muted empty">Can\'t load documents yet. Retrying…</p>'; });
    }
    // EventSource retries network errors itself, but gives up after an HTTP error (e.g. a proxy 502).
    if (es.readyState === EventSource.CLOSED && !sseRetry) sseRetry = setTimeout(() => { sseRetry = null; connectEvents(); }, 3000);
  });
  on('snapshot', (d) => applySnapshot(d.jobs || []));
  on('job', upsert);
  on('deleted', (d) => removeJob(d.id));
}

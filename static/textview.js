import { $, api, unexpected, esc } from './core.js';
import { chunkAudio, chunkData, jobUrl, jobs, textOpen } from './jobs.js';
import { offsetMs, openPlayer, playChunk, player, setSub, startLive } from './player.js';

// ---------- text view ----------
const chunkReq = new Map(); // job id -> true while fetching, 'again' when another refresh was asked for meanwhile
export const chunkTimers = new Map(); // job id -> pending throttled refresh
export function refreshSoon(id) {
  if (!chunkTimers.has(id)) chunkTimers.set(id, setTimeout(() => refreshChunks(id), 4000));
}
export async function refreshChunks(id) {
  clearTimeout(chunkTimers.get(id));
  chunkTimers.delete(id);
  if (chunkReq.has(id)) return void chunkReq.set(id, 'again');
  chunkReq.set(id, true);
  try { chunkData.set(id, (await api(jobUrl({ id }, '/chunks'))).chunks || []); }
  catch (err) {
    unexpected(err);
    if (player.live && player.jobId === id && player.waiting) { player.waiting = false; setSub(`Could not load the document parts: ${err.message}`); }
    const box = textOpen.has(id) && !chunkData.has(id) && $(`#job-${CSS.escape(id)} .text-view`);
    if (box) box.innerHTML = `<p class="status error small">Could not load the text: ${esc(err.message)}. Hide and show it again to retry.</p>`;
    chunkReq.delete(id);
    return;
  }
  const again = chunkReq.get(id) === 'again';
  chunkReq.delete(id);
  if (again) return refreshChunks(id);
  chunksChanged(id);
}
export function chunksChanged(id) {
  renderText(id);
  if (player.live && player.jobId === id && player.waiting) {
    const t = player.seek;
    player.seek = 0;
    playChunk(player.idx, t);
  }
}
// While running, parts finish in order and each update carries the new totals: mark the finished part
// locally instead of downloading every part's text again (books have thousands). False: refetch instead.
export function patchChunks(prev, j) {
  const chunks = chunkData.get(j.id), open = chunks?.filter((c) => c.status !== 'done' && c.status !== 'skipped');
  const added = j.done_chunks - prev.done_chunks;
  // Only when the list matches the previous update exactly (no refresh in flight, no missed update).
  if (!open || chunkReq.has(j.id) || prev.status !== 'running' || j.status !== 'running' || (added !== 0 && added !== 1)
    || chunks.filter((c) => c.status === 'done').length !== prev.done_chunks) return false;
  // `current_chunk_idx` is the part started last (still set once it is done): it must be our first open
  // one, else a part was skipped or edited while this tab missed updates. Refetch then.
  if (chunks.length !== j.total_chunks || open[0]?.chunk_idx !== j.current_chunk_idx) return false;
  if (added) Object.assign(open.shift(), { status: 'done', duration_ms: j.total_duration_ms - prev.total_duration_ms });
  for (const c of open) c.status = c.chunk_idx === j.current_chunk_idx ? 'processing' : 'pending';
  return true;
}

// Builds the chunk list once; later refreshes only touch changed classes/text (documents can have 2000+ chunks).
export function renderText(id) {
  const j = jobs.get(id), box = $(`#job-${CSS.escape(id)} .text-view`), chunks = chunkData.get(id);
  if (!j || !box || !chunks || !textOpen.has(id)) return;
  const els = box.getElementsByClassName('chunk'), at = box.contains(document.activeElement) ? document.activeElement.dataset.idx : null; // a rebuild must not drop a focused part
  if (els.length !== chunks.length) {
    const titles = new Map((j.chapters || []).map((c) => [c.chapter_idx, c.title]));
    let html = '', ch = null;
    for (const c of chunks) {
      if (c.chapter_idx !== ch) { ch = c.chapter_idx; html += `<h4>${esc(titles.get(ch) || `Chapter ${ch + 1}`)}</h4>`; }
      html += `<span class="chunk" data-idx="${c.chunk_idx}">${esc(c.text)}</span> `;
    }
    box.innerHTML = html || '<p class="muted">No text.</p>';
  }
  const playing = player.live && player.jobId === id && !player.waiting ? player.idx : -1;
  chunks.forEach((c, i) => {
    const el = els[i], cls = `chunk ${c.status}${c.chunk_idx === playing ? ' playing' : ''}`;
    if (el.className !== cls) {
      const done = c.status === 'done'; // only finished parts can be played from
      el.className = cls;
      if (!done || !el.hasAttribute('tabindex')) el.tabIndex = -1; // one tab stop per text (below), arrows move it
      if (done) { el.setAttribute('role', 'button'); el.title = 'Play from here'; } else { el.removeAttribute('role'); el.removeAttribute('title'); }
      if (c.chunk_idx === playing) el.setAttribute('aria-current', 'true'); else el.removeAttribute('aria-current');
    }
    if (el.textContent !== c.text) el.textContent = c.text;
  });
  if (!$('.chunk.done[tabindex="0"]', box)) { const r = $('.chunk.done.playing', box) || $('.chunk.done', box); if (r) r.tabIndex = 0; }
  if (at != null && !box.contains(document.activeElement)) $(`.chunk[data-idx="${CSS.escape(at)}"]`, box)?.focus();
  if (box.dataset.playing !== String(playing)) {
    box.dataset.playing = playing;
    const p = $('.playing', box);
    if (p) box.scrollTop = p.offsetTop - box.clientHeight / 3;
  }
}

// Start listening at a chunk: from the merged file when fully converted, else live from chunk files.
export function listenFrom(j, idx, t = 0) {
  const chunks = chunkData.get(j.id);
  if (chunkAudio(j)) return startLive(j, idx, t);
  if (j.has_output && chunks) openPlayer(j, true, offsetMs(chunks, idx) / 1000 + t);
}

$('#jobs').addEventListener('keydown', (e) => {
  if (!e.target.matches('.chunk.done')) return;
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.target.click(); return; }
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
  const done = step && [...e.target.parentNode.querySelectorAll('.chunk.done')];
  const next = done && done[done.indexOf(e.target) + step];
  if (next) { e.preventDefault(); e.target.tabIndex = -1; next.tabIndex = 0; next.focus(); }
});

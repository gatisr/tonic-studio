import { $, api, unexpected, esc, playOr, store } from './core.js';
import { previewAudio } from './form.js';
import { chunkData, jobUrl, jobs, liveKey, renderJob, upsert } from './jobs.js';
import { chunkTimers, refreshChunks, renderText } from './textview.js';

// ---------- player ----------
export const audio = $('#audio');
// Normal mode plays the merged MP3 (`stream`). Live mode plays done chunk files one after another
// while conversion continues: `idx` is the chunk playing, or awaited when `waiting`.
export const player = { jobId: null, lastSave: 0, live: false, idx: 0, waiting: false, seek: 0 };
export const posKey = (id) => `pos:${id}`;
// `announce`: status lines only; the text of each part (hidden from screen readers) would talk over the audio.
export const setSub = (msg, announce = true) => {
  const el = $('#player-sub'), span = document.createElement('span');
  span.textContent = msg;
  if (!announce) span.setAttribute('aria-hidden', 'true');
  el.replaceChildren(span); el.hidden = !msg;
};
// Live listener caught up with the conversion: say whether the next part is still coming.
export const waitingText = (j) => (['queued', 'running', 'merging'].includes(j.status) ? 'Waiting for the next part…'
  : j.status === 'paused' ? 'Conversion is paused; the next part follows when it resumes.'
  : j.status === 'paused_error' ? `Conversion stopped at this part${j.error_message ? `: ${j.error_message}` : ''}. Fix, retry or skip it on the document card to continue.` : `Conversion stopped${j.error_message ? `: ${j.error_message}` : '.'}`);
// Start of chunk `idx` in the merged MP3: chunk durations are frame-exact, so they add up.
export const offsetMs = (chunks, idx) => chunks.reduce((s, c) => s + (c.chunk_idx < idx && c.status === 'done' ? c.duration_ms || 0 : 0), 0);

export function updateChapters(j) {
  const sel = $('#chapter-select');
  const chs = (j.chapters || []).filter((c) => player.live || c.start_ms != null);
  sel.hidden = chs.length < 2;
  const html = '<option value="">Chapters…</option>' + chs.map((c) => `<option value="${player.live ? c.chapter_idx : c.start_ms}">${esc(c.title || `Chapter ${c.chapter_idx + 1}`)}</option>`).join('');
  if (sel.dataset.html !== html) { sel.innerHTML = html; sel.dataset.html = html; }
}

function showPlayer(j, live) {
  savePos();
  const prev = player.jobId;
  Object.assign(player, { jobId: j.id, live, waiting: false });
  if (prev && prev !== j.id) renderText(prev); // the previous document's text drops its `playing` mark
  store.set('lastJob', j.id);
  $('#player-title').textContent = `${j.title}${j.author ? ` — ${j.author}` : ''}`;
  updateChapters(j);
  $('#player').hidden = false;
  document.body.classList.add('has-player');
}

// `at` (seconds) overrides the remembered position; `src` plays a file from Files instead of the job's stream.
export function openPlayer(j, autoplay, at, src = jobUrl(j, '/stream')) {
  showPlayer(j, false);
  setSub('');
  audio.src = src;
  const pos = at ?? parseFloat(store.get(posKey(j.id)));
  audio.onloadedmetadata = () => {
    audio.onloadedmetadata = null;
    if (at != null || (pos > 0 && !(audio.duration - pos < 5))) audio.currentTime = pos;
    audio.playbackRate = parseFloat($('#rate-select').value);
    if (autoplay) playOr(audio, () => setSub('Tap play to start.'));
  };
}

export function startLive(j, idx, t) {
  showPlayer(j, true);
  audio.pause();
  audio.onloadedmetadata = null; // openPlayer's pending seek/autoplay belongs to the old file
  Object.assign(player, { idx, seek: t, waiting: true });
  setSub('Loading…');
  refreshChunks(j.id); // plays chunk `idx` once the fresh list is in
}

export function playChunk(i, t = 0) {
  const j = jobs.get(player.jobId), chunks = chunkData.get(player.jobId) || [];
  let k = i;
  while (chunks[k]?.status === 'skipped') k++; // a failed part is waited on: once fixed it is played
  if (!chunks[k]) { player.waiting = false; return setSub('End of document.'); }
  player.idx = k;
  player.waiting = chunks[k].status !== 'done';
  if (player.waiting && chunkTimers.has(j.id)) refreshChunks(j.id); // the list may be a few seconds stale
  if (player.waiting) setSub(waitingText(j));
  else {
    audio.src = jobUrl(j, `/chunks/${k}/audio${t > 0 ? `#t=${t}` : ''}`);
    playOr(audio, () => setSub('Tap play to start.'));
    const text = chunks[k].text;
    setSub(`Part ${k + 1}/${chunks.length} · “${text.length > 90 ? `${text.slice(0, 90)}…` : text}”`, false);
  }
  savePos();
  renderText(j.id);
  renderJob(j);
}

// Job finished while listening live: continue at the same spot in the merged file.
export function handOver(j) {
  const at = offsetMs(chunkData.get(j.id) || [], player.idx) / 1000 + (player.waiting ? 0 : audio.currentTime);
  const play = player.waiting || !audio.paused;
  player.jobId = null; // so openPlayer doesn't save the chunk-relative time as a file position
  openPlayer(j, play, at);
  renderText(j.id);
}

export function closePlayer() {
  savePos();
  const id = player.jobId;
  Object.assign(player, { jobId: null, live: false, waiting: false });
  audio.pause();
  audio.removeAttribute('src');
  audio.load();
  store.set('lastJob', '');
  setSub('');
  $('#player').hidden = true;
  document.body.classList.remove('has-player');
  if (id) renderText(id);
}
function savePos() {
  if (!player.jobId) return;
  if (player.live) store.set(liveKey(player.jobId), JSON.stringify({ chunk_idx: player.idx, t: player.waiting ? 0 : Math.floor(audio.currentTime * 10) / 10 }));
  else if (audio.currentTime > 0) store.set(posKey(player.jobId), audio.currentTime.toFixed(1));
}
// While waiting, idx is the awaited part and the audio is the old, finished one (a replay the user started): its end must not skip the awaited part.
audio.addEventListener('ended', () => { if (player.live && !player.waiting) playChunk(player.idx + 1); });
// A chunk file 404s once the final merge has deleted it: re-check the job and hand over to the merged file.
audio.addEventListener('error', async () => {
  if (!player.jobId || player.waiting) return;
  if (!player.live) return setSub('Could not load this audio.');
  const id = player.jobId, idx = player.idx;
  try { upsert(await api(jobUrl({ id }))); } catch (err) { unexpected(err); /* reported below */ }
  if (player.live && player.jobId === id && player.idx === idx) setSub(`Could not load part ${idx + 1}.`);
});
audio.addEventListener('timeupdate', () => {
  if (Date.now() - player.lastSave > 5000) { player.lastSave = Date.now(); savePos(); }
});
audio.addEventListener('pause', savePos);
audio.addEventListener('play', () => previewAudio.pause());
window.addEventListener('pagehide', savePos);
$('#chapter-select').addEventListener('change', (e) => {
  if (e.target.value === '') return;
  const v = Number(e.target.value);
  e.target.value = '';
  if (!player.live) { audio.currentTime = v / 1000; return void playOr(audio, () => setSub('Could not play this audio.')); }
  const chunks = chunkData.get(player.jobId) || [];
  const c = chunks.find((c) => c.chapter_idx === v && c.status === 'done') || chunks.find((c) => c.chapter_idx === v);
  if (c) playChunk(c.chunk_idx);
});
$('#rate-select').addEventListener('change', (e) => {
  // defaultPlaybackRate survives src changes (each live chunk is a new load).
  audio.defaultPlaybackRate = audio.playbackRate = parseFloat(e.target.value);
  store.set('rate', e.target.value);
});
$('#player-close').addEventListener('click', closePlayer);

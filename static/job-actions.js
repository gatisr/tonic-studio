import { $, api, locked, unexpected } from './core.js';
import { fillThrottle, throttleValue } from './form.js';
import { actionErrors, chunkData, confirming, jobUrl, jobs, livePos, removeJob, renderAll, renderJob, textOpen, upsert } from './jobs.js';
import { listenFrom, refreshChunks, renderText } from './textview.js';
import { openPlayer, startLive } from './player.js';

// ---------- job card actions ----------
// Runs a card action: the card's controls are locked until the server answers (S13), errors show on the card.
// `pause`: the [select, input] of the CPU pause, which save on `change` and so lock only themselves: the user is already on the next control (S14).
async function act(j, fn, pause) {
  const id = `job-${j.id}`, gone = () => (jobs.has(j.id) && $('.controls button', document.getElementById(id))) || $('#jobs-h'); // after a redraw (Pause -> Resume) the card's first control
  actionErrors.delete(j.id);
  try {
    await locked(pause ?? $('.controls', document.getElementById(id)), async () => { const r = await fn(); if (r && r.id) upsert(r); }, gone);
  } catch (err) {
    unexpected(err);
    actionErrors.set(j.id, err.message);
    const el = jobs.has(j.id) && renderJob(jobs.get(j.id)), sel = pause && el && $('[data-action="throttle"]', el);
    if (sel) fillThrottle(sel, $('[data-action="throttle-custom"]', el), jobs.get(j.id).throttle_ms); // a rejected throttle choice snaps back: explicit, patch() keeps live values
  }
}

$('#jobs').addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-action]');
  const card = e.target.closest('.job');
  const j = card && jobs.get(card.dataset.id);
  if (!j) return;
  const chunk = e.target.closest('.chunk.done');
  if (chunk) return String(getSelection()) ? undefined : listenFrom(j, Number(chunk.dataset.idx)); // selecting text to copy isn't a click to play
  if (!btn) return;
  switch (btn.dataset.action) {
    case 'pause': return act(j, () => api(jobUrl(j, '/pause'), { method: 'POST' }));
    case 'resume': return act(j, () => api(jobUrl(j, '/resume'), { method: 'POST' }));
    case 'front': return act(j, () => api(jobUrl(j, '/move-to-front'), { method: 'POST' }));
    case 'partial': return act(j, () => api(jobUrl(j, '/finish-partial'), { method: 'POST' }));
    case 'save-chunk': {
      const text = document.getElementById(`edit-${j.id}`).value.trim();
      if (!text) { actionErrors.set(j.id, 'The chunk text can\'t be empty.'); return renderJob(j); }
      return act(j, () => api(jobUrl(j, `/chunks/${j.error_chunk_idx}`), { method: 'PATCH', json: { text } }));
    }
    case 'skip-chunk': return act(j, () => api(jobUrl(j, `/chunks/${j.error_chunk_idx}/skip`), { method: 'POST' }));
    case 'listen': {
      const pos = livePos(j.id);
      return startLive(j, pos?.chunk_idx || 0, pos?.t || 0);
    }
    case 'text': {
      const box = $('.text-view', card);
      if (textOpen.delete(j.id)) box.hidden = true;
      else {
        textOpen.add(j.id);
        box.hidden = false;
        if (!chunkData.has(j.id)) box.innerHTML = '<p class="muted">Loading…</p>';
        renderText(j.id);
        refreshChunks(j.id);
      }
      btn.textContent = textOpen.has(j.id) ? 'Hide text' : 'Show text';
      return btn.setAttribute('aria-expanded', textOpen.has(j.id));
    }
    case 'play': return openPlayer(j, true);
    case 'delete': confirming.add(j.id); renderAll(); return $('[data-action="delete-no"]', card)?.focus();
    case 'delete-no': confirming.delete(j.id); renderAll(); return $('[data-action="delete"]', card)?.focus();
    case 'delete-all':
    case 'delete-keep':
      return act(j, async () => {
        const nextId = card.nextElementSibling?.dataset.id; // read before the await: the SSE `deleted` event removes the card first
        await api(jobUrl(j, btn.dataset.action === 'delete-all' && j.output_file ? '?delete_output=true' : ''), { method: 'DELETE' });
        removeJob(j.id);
        const next = nextId ? document.querySelectorAll(`#jobs .job[data-id="${CSS.escape(nextId)}"]`) : [];
        if (document.activeElement === document.body) ((next.length === 1 && next[0].getClientRects().length && $('button', next[0])) || $('#jobs-h')).focus(); // the card (and the focus with it) is gone: the next card, else the heading
      });
  }
});

$('#jobs').addEventListener('change', (e) => {
  const card = e.target.closest('.job');
  const j = card && jobs.get(card.dataset.id);
  if (!j) return;
  const action = e.target.dataset.action;
  if (action !== 'throttle' && action !== 'throttle-custom') return;
  const sel = $('[data-action="throttle"]', card), custom = $('[data-action="throttle-custom"]', card);
  if (action === 'throttle' && sel.value === 'custom') { custom.hidden = false; custom.focus(); return; }
  if (sel.value === 'custom' && !custom.checkValidity()) return custom.reportValidity();
  act(j, () => api(jobUrl(j), { method: 'PATCH', json: { throttle_ms: throttleValue(sel, custom) } }), [sel, custom]);
});

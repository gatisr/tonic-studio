import { $, api } from './core.js';
import { throttleValue } from './form.js';
import { actionErrors, chunkData, confirming, jobUrl, jobs, livePos, removeJob, renderAll, renderJob, textOpen, upsert } from './jobs.js';
import { listenFrom, refreshChunks, renderText } from './textview.js';
import { openPlayer, startLive } from './player.js';

// ---------- job card actions ----------
// Runs a card action: its button stays disabled until the server answers, errors show on the card.
async function act(j, fn, btn) {
  if (btn) btn.disabled = true;
  actionErrors.delete(j.id);
  try {
    const r = await fn();
    if (r && r.id) upsert(r);
  } catch (err) {
    actionErrors.set(j.id, err.message);
    const el = document.getElementById(`job-${j.id}`);
    if (el && jobs.has(j.id)) { delete el.dataset.key; renderJob(jobs.get(j.id)); } // e.g. a rejected throttle choice snaps back
  }
  if (btn?.isConnected) btn.disabled = false;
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
    case 'pause': return act(j, () => api(jobUrl(j, '/pause'), { method: 'POST' }), btn);
    case 'resume': return act(j, () => api(jobUrl(j, '/resume'), { method: 'POST' }), btn);
    case 'front': return act(j, () => api(jobUrl(j, '/move-to-front'), { method: 'POST' }), btn);
    case 'partial': return act(j, () => api(jobUrl(j, '/finish-partial'), { method: 'POST' }), btn);
    case 'save-chunk': {
      const text = document.getElementById(`edit-${j.id}`).value.trim();
      if (!text) { actionErrors.set(j.id, 'The chunk text can\'t be empty.'); return renderJob(j); }
      return act(j, () => api(jobUrl(j, `/chunks/${j.error_chunk_idx}`), { method: 'PATCH', json: { text } }), btn);
    }
    case 'skip-chunk': return act(j, () => api(jobUrl(j, `/chunks/${j.error_chunk_idx}/skip`), { method: 'POST' }), btn);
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
        await api(jobUrl(j, btn.dataset.action === 'delete-all' && j.output_file ? '?delete_output=true' : ''), { method: 'DELETE' });
        removeJob(j.id);
      }, btn);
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
  act(j, () => api(jobUrl(j), { method: 'PATCH', json: { throttle_ms: throttleValue(sel, custom) } }));
});

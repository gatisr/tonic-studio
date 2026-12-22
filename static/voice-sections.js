import { $, esc } from './core.js';
import { allEngines, engineLabel, engineOfKind, engines } from './engine.js';
import { stopPlayer } from './clone-audio.js';
import { savingEngine, setCloneEngine } from './clone.js';
import { initMixer } from './style-mix.js';

// ---------- page layout: one section per installed engine, the forms live in <details> inside them ----------
const offNote = (e) => `<p class="muted vsec-missing vsec-off" data-engine="${esc(e.name)}"><b>${esc(engineLabel(e.name))}</b> — Off — <a data-key="turn-on" href="#settings">turn on in Settings<span class="sr-only"> — ${esc(engineLabel(e.name))}</span></a></p>`;
const MISSING = {
  styles: (n) => `${n} is not installed. It speaks with ready-made voice styles, which you can mix and import (Tonic Metal).`,
  cloned: (n) => `${n} is not installed. It clones a voice from a short recording (Tonic Metal).`,
  builtin: (n) => `${n} is not installed. It speaks many languages with built-in voices and can also clone a voice (Tonic Metal).`,
};
const KINDS = { styles: ['supertonic', 'ready-made styles · fast'], cloned: ['omnivoice', 'cloned from a recording · slower'], builtin: ['voxtream', 'built-in voices · fast'] };
const detail = (summary, body) => `<details class="vd"><summary>${summary}</summary>${body}</details>`;
const badge = (state) => (state ? `<span class="badge ${state === 'ready' ? 'completed' : ''}"><span aria-hidden="true">${state === 'ready' ? '●' : '○'}</span> ${esc(state)}</span>` : '');
// The state badge is filled in place (it changes while an engine loads), so it never rebuilds the section and what is typed in it.
function section(e) {
  const k = e.voice_kind, id = `vsec-${esc(e.name)}`;
  const info = k === 'builtin' ? `${e.languages.length} languages · ${KINDS[k][1]}` : `${KINDS[k][1]} · ${e.supports_speed ? 'speed control' : 'no speed control'}`;
  const clone = e.cloning ? `<p id="clone-list-status-${esc(e.name)}" class="status" data-clone-status role="status" tabindex="-1"></p><div class="clone-list" data-engine="${esc(e.name)}"></div>${detail('New voice from a recording', `<div data-slot="clone" data-engine="${esc(e.name)}"></div>`)}` : '';
  const body = (k === 'builtin' ? '<div id="builtin"></div>' : k === 'cloned' ? ''
    : `<p id="style-status" class="status" role="status"></p><div id="voice-list"></div>${detail('Mix a style', '<div id="mixer"></div>')}${detail('Import a .json style…', '<div data-slot="import"></div>')}`) + clone;
  return `<section class="card vsec" id="${id}" aria-labelledby="${id}-h"><header><h3 id="${id}-h">${esc(engineLabel(e.name))}</h3><span class="muted small">${esc(info)}</span>
    <span class="vsec-state"></span></header>${body}</section>`;
}
// Also called by the status bar's poll, so the badge follows the engine while the page stays as it is.
export function paintBadges(models) {
  for (const n of document.querySelectorAll('#voice-sections .vsec')) {
    const s = n.querySelector('.vsec-state'), h = badge(models.find((m) => `vsec-${m.engine}` === n.id)?.state);
    if (s._h !== h) { s.innerHTML = h; s._h = h; }
  }
}
const make = (k, html) => { const n = document.createElement('template'); n.innerHTML = html; const el = n.content.firstElementChild; el.dataset.k = k; el._html = html; return el; };
const summaryKey = (c, d) => `${c.dataset.k}|${d.firstElementChild.textContent}`;
// Brings #voice-sections in line with the engines. A section whose markup is unchanged is kept as it is; one that must be replaced
// hands over what is transient: its open <details>, and the clone form's engine and place (the form never leaves the engine it was opened for).
export function renderSections(models, loadStyles) {
  const box = $('#voice-sections'), old = new Map([...box.children].map((c) => [c.dataset.k, c]));
  const missing = Object.keys(KINDS).filter((k) => !allEngines.some((e) => e.voice_kind === k)); // an engine that is merely off gets its own note
  const items = [
    ...engines.filter((e) => engineOfKind(e.voice_kind) === e).map((e) => [`s-${e.name}`, section(e)]),
    ...allEngines.filter((e) => !engines.includes(e)).map((e) => [`o-${e.name}`, offNote(e)]),
    ...missing.map((k) => [`m-${k}`, `<p class="muted vsec-missing">${esc(MISSING[k](engineLabel(KINDS[k][0])))}</p>`]),
  ];
  const nodes = items.map(([k, html]) => (old.get(k)?._html === html ? old.get(k) : make(k, html)));
  const gone = [...box.children].filter((c) => !nodes.includes(c)), fresh = nodes.filter((n) => !old.has(n.dataset.k) || old.get(n.dataset.k) !== n);
  const forms = [$('#import-form'), $('#clone-form')], was = gone.find((c) => c.contains(forms[1]))?.querySelector('[data-slot="clone"]'), wasOpen = was?.closest('details').open;
  const open = new Set(gone.flatMap((c) => [...c.querySelectorAll('details[open]')].map((d) => summaryKey(c, d))));
  if (gone.length) stopPlayer();
  $('#voice-forms').append(...forms.filter((f) => gone.some((c) => c.contains(f))));
  const at = document.activeElement; // re-attaching kept sections drops the focus out of them
  box.replaceChildren(...nodes);
  if (at !== document.activeElement && box.contains(at)) at.focus();
  for (const n of fresh) for (const d of n.querySelectorAll('details.vd')) d.open = open.has(summaryKey(n, d));
  paintBadges(models);
  if (!forms[0].closest('[data-slot]')) $('[data-slot="import"]')?.append(forms[0]);
  if (!forms[1].closest('[data-slot]')) { // a voice still being saved, else the engine it was opened for, else the first one
    const eng = savingEngine() || was?.dataset.engine, slot = (eng && $(`[data-slot="clone"][data-engine="${eng}"]`)) || $('[data-slot="clone"]');
    slot?.append(forms[1]);
    if (slot && (savingEngine() || (was && wasOpen))) slot.closest('details').open = true;
    if (slot) setCloneEngine(slot.dataset.engine);
  }
  if (fresh.some((n) => n.querySelector('#mixer'))) initMixer($('#mixer'), loadStyles);
}

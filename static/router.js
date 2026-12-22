import { $, booted } from './core.js';
import { fillAbout } from './about.js';
import { enterVoices } from './voices.js';
import { closeActivity, openActivity } from './activity.js';
import { enterFiles } from './files.js';
import { openNorm } from './rules.js';
import { enterSettings } from './settings.js';

// ---------- views: Files and Activity are pages (#files, #activity), not modals — easier on mobile ----------
const VIEWS = {
  voices: { enter: enterVoices },
  normalizers: { enter: openNorm },
  settings: { enter: enterSettings },
  about: { enter: fillAbout },
  files: { enter: enterFiles }, activity: { enter: openActivity, leave: closeActivity } };
export let view = null; // set by route() on load
export function route() {
  const next = Object.hasOwn(VIEWS, location.hash.slice(1)) ? location.hash.slice(1) : 'home';
  if (next === view) return;
  VIEWS[view]?.leave?.();
  view = next;
  for (const el of document.querySelectorAll('[data-view]')) el.hidden = el.dataset.view !== view;
  for (const a of document.querySelectorAll('[data-nav]')) {
    if (a.dataset.nav === view) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  const h = $(`[data-view="${view}"] h2`);
  document.title = view === 'home' ? 'Tonic Studio' : `${h.textContent} · Tonic Studio`;
  scrollTo(0, 0);
  if (view !== 'home') h.focus();
  booted.then(() => { if (view === next) VIEWS[view]?.enter?.(); });
}
addEventListener('hashchange', route);

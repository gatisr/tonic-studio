import { $, api, esc } from './core.js';
import { fillAbout, showAbout } from './about.js';
import { fillDefaults } from './form.js';
import { loadStyles } from './voices.js';
import { renderNorm } from './rules.js';
import { view } from './router.js';

// ---------- engine status / config ----------
export let config = { default_lang: 'en', default_voice: 'M3', default_steps: 8, default_speed: 1, default_throttle_ms: 1500, langs: [], engine_status: 'loading' };
export let configLoaded = false, configTimer = null;
export async function loadConfig() {
  clearTimeout(configTimer);
  const pill = $('#engine');
  try {
    config = { ...config, ...(await api('api/config')) };
    // Defaults come from the server: fill the form on the first successful load.
    if (!configLoaded) { configLoaded = true; fillDefaults(); showAbout(); renderNorm(); }
  } catch {
    config.engine_status = 'offline';
  }
  const st = config.engine_status, shown = `${st}|${config.engine_error || ''}`;
  // role="status" re-announces any write: only touch the pill/banner when they change.
  if (shown !== loadConfig.shown) {
    // Voices may arrive only once the engine is up (boot loads them too).
    if (st === 'ok' && loadConfig.shown) loadStyles();
    loadConfig.shown = shown;
    pill.textContent = { ok: 'Engine ready', loading: 'Engine loading…', offline: 'Server offline' }[st] || 'Engine error';
    pill.className = `pill ${st === 'offline' ? 'error' : st}`;
    const banner = $('#engine-banner');
    banner.className = `banner ${st === 'offline' ? 'error' : st}`;
    banner.hidden = st === 'ok';
    banner.innerHTML = {
      loading: '<strong>Loading the speech engine…</strong> On the first start the model is downloaded, which can take a few minutes. You can already queue documents. Taking much longer? The server log (with Docker: <code>docker logs</code>) shows the download progress and errors.',
      offline: '<strong>Can\'t reach the server.</strong> Retrying…',
    }[st] || `<strong>The speech engine could not start</strong>, so nothing can be converted yet.
        <code class="why">${esc(config.engine_error || 'Unknown error')}</code>Check that the model files are in <code>MODELS_DIR</code>, or that <code>MODEL_URL</code> can be reached, then restart the server.`;
  }
  $('#preview-btn').disabled = st !== 'ok';
  $('#preview-btn').title = st === 'ok' ? '' : 'Available once the speech engine is ready';
  if (st !== 'ok') configTimer = setTimeout(loadConfig, 3000);
  if (view === 'about') fillAbout();
  return st;
}

const langNames = new Intl.DisplayNames(['en'], { type: 'language', fallback: 'none' });
// "Latvian (lv)"; `na` is the model's language-neutral mode (Intl would call it "Nauru").
export const langName = (l) => {
  let name = l;
  try { name = l === 'na' ? 'Language-neutral' : langNames.of(l) || l; } catch { /* malformed key from an imported file */ }
  return `${name} (${l})`;
};

// ---------- settings: API priority (shown on Documents and Activity; kept in sync) ----------
export function showApiPriority(on) {
  for (const b of document.querySelectorAll('[data-prio]')) b.setAttribute('aria-pressed', b.dataset.prio === String(on));
  for (const hint of document.querySelectorAll('.prio p')) {
    hint.textContent = on
      ? 'Home Assistant and other API requests wait at most for the part being generated.'
      : 'API requests wait until the document is done, so Home Assistant announcements may time out.';
    hint.className = `muted small${on ? '' : ' warn'}`;
  }
}
for (const box of document.querySelectorAll('.prio')) box.addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-prio]');
  if (!btn || btn.getAttribute('aria-pressed') === 'true') return;
  const want = btn.dataset.prio === 'true';
  showApiPriority(want);
  try {
    showApiPriority((await api('api/settings', { method: 'PATCH', json: { api_priority: want } })).api_priority);
  } catch (err) {
    showApiPriority(!want);
    const hint = $('p', box);
    hint.textContent = `Couldn't change priority: ${err.message}`;
    hint.className = 'small error';
  }
});

import { $, api, locked, unexpected, esc, latest, applies, isNewer } from './core.js';
import { fillAbout, showAbout } from './about.js';
import { fillDefaults } from './form.js';
import { enginesChanged } from './engines-changed.js';
import { renderNorm } from './rules.js';
import { view } from './router.js';
import { engineLabel, engines, names } from './engine.js';

// ---------- engine status / config ----------
export let config = { default_lang: 'en', default_voice: 'M3', default_steps: 8, default_speed: 1, default_throttle_ms: 1500, langs: [], engine_status: 'loading' };
// ---------- boot loads that failed: shown until they succeed, retried until then ----------
const RETRY_MS = 5000;
const failed = new Map(), retries = new Map();
function showPill() {
  const st = config.engine_status, bad = st === 'ok' && failed.size, pill = $('#engine');
  pill.textContent = bad ? 'Not fully loaded' : { ok: 'Server ready', loading: 'Engine loading…', offline: 'Server offline' }[st] || 'Engine error';
  pill.className = `pill ${st === 'offline' || bad ? 'error' : st}`;
}
function showLoads() {
  const el = $('#load-banner'), text = [...failed.values()].map((m) => `${m} Retrying…`).join(' ');
  if (el.textContent !== text) el.textContent = text; // role="status" re-announces every write
  el.hidden = !failed.size;
  showPill();
}
export function loadOk(key) { clearTimeout(retries.get(key)); failed.delete(key); showLoads(); }
export function loadFailed(key, what, err, retry) { // callers log it through unexpected() first
  failed.set(key, `${what}: ${err.message}`);
  clearTimeout(retries.get(key));
  retries.set(key, setTimeout(retry, RETRY_MS));
  showLoads();
}

export let configLoaded = false, configTimer = null;
export async function loadConfig() {
  clearTimeout(configTimer);
  const mine = latest('config');
  try {
    const got = await api('api/config');
    if (!applies('config', mine)) return config.engine_status;
    config = { ...config, ...got };
    // Defaults come from the server: fill the form on the first successful load.
    if (!configLoaded) { configLoaded = true; fillDefaults(); showAbout(); renderNorm(); }
  } catch (err) {
    unexpected(err);
    if (!isNewer('config', mine)) return config.engine_status;
    config.engine_status = 'offline';
  }
  const st = config.engine_status, shown = `${st}|${config.engine_error || ''}`;
  // role="status" re-announces any write: only touch the pill/banner when they change.
  if (shown !== loadConfig.shown) {
    // Voices may arrive only once the engine is up (boot loads them too).
    const was = loadConfig.shown;
    loadConfig.shown = shown; // before the reload: it calls loadConfig itself
    if (st === 'ok' && was) enginesChanged().catch(unexpected); // the boot-time /api/engines may have failed
    showPill();
    const banner = $('#engine-banner');
    banner.className = `banner ${st === 'offline' ? 'error' : st}`;
    banner.hidden = st === 'ok';
    const engineName = esc(engines.length ? engineLabel(engines[0].name) : 'the speech engine');
    banner.innerHTML = {
      loading: `<strong>Loading ${engineName}…</strong> On the first start the model is downloaded, which can take a few minutes. You can already queue documents. Taking much longer? The server log (with Docker: <code>docker logs</code>) shows the download progress and errors.`,
      offline: '<strong>Can\'t reach the server.</strong> Retrying…',
    }[st] || `<strong>${cap(engineName)} could not start</strong>, so nothing can be converted yet.
        <code class="why">${esc(config.engine_error || 'Unknown error')}</code>Check that the model files are in <code>MODELS_DIR</code>, or that <code>MODEL_URL</code> can be reached, then restart the server.`;
  }
  $('#preview-btn').disabled = st !== 'ok';
  $('#preview-btn').title = st === 'ok' ? '' : 'Available once the speech engine is ready';
  if (st !== 'ok') configTimer = setTimeout(loadConfig, 3000);
  if (view === 'about') fillAbout();
  return st;
}

const langNames = new Intl.DisplayNames(['en'], { type: 'language', fallback: 'none' });
const cap = (t) => t[0].toUpperCase() + t.slice(1);
// "Latvian (lv)": Intl first, the engine's own name only as a fallback; `na` is the model's language-neutral mode.
export const langName = (l) => {
  if (l === 'na') return 'Automatic / language-neutral (na)';
  let name;
  try { name = langNames.of(l); } catch (e) { if (!(e instanceof RangeError)) unexpected(e); /* RangeError = not a language tag: an imported file's key */ }
  const own = names.get(l);
  return `${cap(name || (own !== l && own) || l)} (${l})`;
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
    showApiPriority((await locked(box, () => api('api/settings', { method: 'PATCH', json: { api_priority: want } }))).api_priority);
  } catch (err) {
    unexpected(err);
    showApiPriority(!want);
    const hint = $('p', box);
    hint.textContent = `Couldn't change priority: ${err.message}`;
    hint.className = 'small error';
  }
});

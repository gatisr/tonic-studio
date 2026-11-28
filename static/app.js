// Tonic Studio UI. Vanilla ES module, relative URLs only (works behind HA ingress / sub-paths).
// Entry point: the modules register their listeners on import; this shows the view and boots.
import { $, api, store } from './core.js';
import { configLoaded, loadConfig, showApiPriority } from './status.js';
import { fillDefaults } from './form.js';
import { loadStyles } from './voices.js';
import { connectEvents } from './jobs.js';
import { route } from './router.js';
import { audio } from './player.js';
import './about.js';
import './activity.js';
import './files.js';
import './job-actions.js';
import './textview.js';
import './rules.js';

// Runs after every module is evaluated (the view hooks use them).
route();

// ---------- boot ----------
(async () => {
  const rate = store.get('rate');
  if (rate) $('#rate-select').value = rate;
  audio.defaultPlaybackRate = parseFloat($('#rate-select').value);
  await loadConfig();
  if (!configLoaded) fillDefaults(); // server unreachable: built-in defaults until it answers
  api('api/settings').then((s) => showApiPriority(s.api_priority)).catch(() => {});
  await loadStyles();
  // Jobs arrive as the first SSE event (snapshot). Open SSE after load so the browser doesn't show the page as forever-loading.
  if (document.readyState === 'complete') connectEvents(); else window.addEventListener('load', connectEvents, { once: true });
})();

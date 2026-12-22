// Tonic Studio UI. Vanilla ES module, relative URLs only (works behind HA ingress / sub-paths).
// Entry point: the modules register their listeners on import; this shows the view and boots.
import { $, api, unexpected, store, finishBoot } from './core.js';
import { configLoaded, loadConfig, loadFailed, loadOk, showApiPriority } from './status.js';
import { fillDefaults } from './form.js';
import { enginesChanged } from './engines-changed.js';
import { connectEvents, renderAll } from './jobs.js';
import { route } from './router.js';
import { audio } from './player.js';
import './statusbar.js';
import './about.js';
import './activity.js';
import './files.js';
import './job-actions.js';
import './textview.js';
import './rules.js';

document.addEventListener('voiceschanged', renderAll);

// Runs after every module is evaluated (the view hooks use them).
route();

const loadPriority = () => api('api/settings').then((s) => { showApiPriority(s.api_priority); loadOk('settings'); })
  .catch((err) => { unexpected(err); loadFailed('settings', 'Could not load the settings.', err, loadPriority); });

// ---------- boot ----------
(async () => {
  const rate = store.get('rate');
  if (rate) $('#rate-select').value = rate;
  audio.defaultPlaybackRate = parseFloat($('#rate-select').value);
  await enginesChanged().catch(unexpected); // the ONE engine-set reloader (config first)
  if (!configLoaded) fillDefaults(); // server unreachable: built-in defaults until it answers
  loadPriority();
  finishBoot(); // the page the URL opened enters only now: it needs the engines, config and voices
  // Jobs arrive as the first SSE event (snapshot). Open SSE after load so the browser doesn't show the page as forever-loading.
  if (document.readyState === 'complete') connectEvents(); else window.addEventListener('load', connectEvents, { once: true });
})();

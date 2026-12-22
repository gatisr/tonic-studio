import { $, bgClear } from './core.js';
import { loadConfig } from './status.js';
import { loadEngine } from './engine.js';
import { loadStyles, refreshVoices } from './voices.js';
import { redrawSettings } from './settings.js';
import { view } from './router.js';

// The ONE reloader for "the set of turned-on engines (or their state) changed": the status-bar hook (menu bar, another tab),
// the boot-time retries and Settings' power actions all call it. A call that arrives while it runs may have missed what that run
// already read, so it queues exactly one trailing run (however many calls arrive) and waits for it.
export const RELOAD = 'reload'; // the owner of a failed reload's message in Settings
let running = null, again = false;
export let stale = false; // the last reload failed (whoever started it): the next status-bar poll runs another
async function run() {
  const ok = await loadEngine(); // before the config: the pill/banner name the engine
  await loadConfig(); // the server's effective default voice/language, before the lists are rebuilt
  if (!ok) return false;
  await loadStyles(); // the form (Documents) follows through applyEngine / the notice
  if (view === 'voices') await refreshVoices();
  if (view === 'settings') await redrawSettings();
  bgClear($('#set-status'), RELOAD); // S8': a reload that succeeds clears what a failed reload said, nothing else
  return true;
}
async function loop() { let ok = false; try { do { again = false; ok = await run(); } while (again); return ok; } finally { stale = !ok; running = null; } } // cleared before the callers resume: none sees a finished run as running // false: the engines could not be read
export function enginesChanged() {
  if (running) again = true;
  return (running ??= loop());
}

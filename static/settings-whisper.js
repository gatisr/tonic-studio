import { $, esc, patch } from './core.js';
import { allEngines, cloningEngine, engineLabel } from './engine.js';

// Whisper only serves voice cloning: without that engine its form stays folded.
export function whisperHint() {
  const cl = cloningEngine();
  if (cl) $('#set-whisper').open = true; // may open, never close: the user may be typing in it
  $('#set-whisper-h').textContent = `Speech recognition${cl ? ` for ${engineLabel(cl.name)} voice cloning` : ''} (optional)`;
  const off = allEngines.filter((e) => e.cloning); // cloning engines that are all turned off
  patch($('#set-whisper-hint'), cl ? 'Fills in the reference text when cloning a voice. Audio is sent only to the server you set here.'
    : off.length ? `${off.map((e) => esc(engineLabel(e.name))).join(' and ')} can clone voices but ${off.length === 1 ? 'is' : 'are'} turned off, so nothing uses this. <button type="button" class="btn tiny" data-focus="set-on-${esc(off[0].name)}">Go to the switch</button>`
    : 'No voice-cloning engine is installed, so nothing uses this. Open it to set it up anyway.');
}

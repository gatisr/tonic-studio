import { engineByName, engineLabel, noSteps, voiceEngine } from './engine.js';
import { fillThrottle, throttleValue } from './form.js';
import { langName } from './status.js';
import { seen, styles } from './voices.js';

// The second line of a document card: voice (with its engine), language, quality, bitrate. A deleted voice shows its id.
export function jobMeta(j) {
  const live = styles.find((s) => s.name === j.voice), v = live ?? seen.get(j.voice), engine = live ? voiceEngine.get(j.voice) : v?.engine, spec = live && engineByName(engine);
  const voice = v && (live || !engineByName(engine)) ? `${v.label || v.name}${engine ? ` (${engineLabel(engine)}${live ? '' : ', engine off'})` : ''}` : j.voice; // deleted while its engine is on: only the id is left
  return [j.author, `voice ${voice}`, j.lang && langName(j.lang), j.steps && !(spec && noSteps(spec)) && `${j.steps} step${j.steps === 1 ? '' : 's'}`, `${j.bitrate_kbps} kbps`].filter(Boolean).join(' · ');
}

// A card's CPU pause fields follow a changed server value in place (a rebuild would replace a button being pressed), unless a pause was typed and not saved.
export function syncThrottle(controls, ms) {
  const sel = controls.querySelector('[data-action="throttle"]'), custom = controls.querySelector('[data-action="throttle-custom"]');
  if (!sel || Number(custom.defaultValue) === ms) return; // defaultValue: the server value the fields show
  if (custom.value === custom.defaultValue || throttleValue(sel, custom) === ms) fillThrottle(sel, custom, ms);
}

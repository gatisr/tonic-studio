import { $, esc, setOptions } from './core.js';
import { explain } from './why.js';
import { engineLabel, engines } from './engine.js';
import { styles, voiceOptions } from './voices.js';

// ---------- Settings: the default voice list ----------
export const known = new Map(); // every voice seen on this page: name -> {label, engine}; an engine turned off drops out of `styles`
export const meanwhile = (label) => `turned off — ${label || 'Automatic'} is used meanwhile`;
// A chosen voice that is not offered any more (its engine is off, or not loaded yet) stays selected and says so: nothing clears it silently.
export function fillVoices(keep, eff) {
  for (const x of styles) known.set(x.name, { label: x.label, engine: x.engine });
  const stored = keep === eff.default_voice, was = known.get(keep);
  const gone = keep && !styles.some((x) => x.name === keep);
  const off = (was && !engines.some((e) => e.name === was.engine)) || (stored && eff.effective_default_voice !== keep);
  const why = off ? meanwhile(known.get(eff.effective_default_voice)?.label) : 'not loaded';
  const label = was?.label ?? (stored ? eff.default_voice_label : null) ?? keep;
  const eng = was ? engineLabel(was.engine) : stored ? eff.default_voice_engine : '';
  setOptions($('#set-voice'), `<option value="">Automatic</option>${voiceOptions(styles)}${gone ? `<option value="${esc(keep)}">${esc(label)}${off && eng ? ` · ${esc(eng)}` : ''} (${why})</option>` : ''}`);
  $('#set-voice').value = keep;
  explain($('#set-voice'), gone ? `This voice is ${why}: pick another, or Save keeps it.` : '');
}

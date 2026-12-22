import { $, api, unexpected, esc, remember, setOptions, store } from './core.js';
import { config, langName, loadOk, loadFailed } from './status.js';
import { explain } from './why.js';
import { renderApply } from './rules-engines.js';
import { enginesChanged } from './engines-changed.js';

// What the running backends support (GET /api/engines). The first is the default engine; the form,
// voices and rules pages follow the engine that owns the SELECTED voice.
const NONE = { name: '', languages: [], steps: { default: 8, min: 1, max: 50 }, supports_speed: true, voice_kind: 'styles', builtin_rules: true, rules_optional: false };
let fresh = true; // no engine list has been used for a startup fill yet
export let allEngines = []; // every engine the server knows, turned on or off
export let engines = []; // the turned-on ones: only these have voices, a form and rules
export let engine = NONE;
let voiceNote = ''; // why the form's voice was replaced (shown under it until the user picks)
export const noteVoice = (t) => { voiceNote = t; };
export const names = new Map(); // language code -> an engine's own name
export const rulesOff = new Set(); // engines whose text rules are switched off in Settings
export const voiceByName = new Map(); // voice name -> its list entry {engine, kind} (filled by voices.js)
export const voiceEngine = new Map(); // voice name -> engine name (filled by voices.js)
const COMMON_LANGS = ['en', 'lv', 'de', 'fr', 'es', 'ru', 'it', 'pt', 'pl', 'uk', 'lt', 'et', 'fi', 'sv', 'zh', 'ja', 'ko'];
const DOC_MAX_STEPS = 50; // documents never take more
const FILTER_FROM = 30; // longer language lists get a filter box
const SPEED_RANGE = [0.7, 2];

// True once, after the first engine list that has turned-on engines: that load runs the startup fill (a retried boot = a normal boot).
export const firstEngines = () => { const f = fresh && engines.length > 0; if (f) fresh = false; return f; };
export const engineByName = (n) => engines.find((e) => e.name === n);
// Display names of engines; others get their id capitalised.
const LABELS = { supertonic: 'Supertonic', omnivoice: 'OmniVoice', voxtream: 'VoXtream' };
export const engineLabel = (n) => allEngines.find((e) => e.name === n)?.display ?? LABELS[n] ?? (n ? n[0].toUpperCase() + n.slice(1) : '');
export const engineOf = (voice) => engineByName(voiceEngine.get(voice)) || engines[0] || NONE;
export const kindOf = (name) => engineByName(name)?.voice_kind ?? 'styles';
// A voice's own kind (styles | builtin | cloned): voice.kind says built-in or custom, the engine only decides for styles and as a fallback.
export const voiceKind = (v) => (kindOf(v.engine) === 'styles' || !v.kind ? kindOf(v.engine) : v.kind === 'builtin' ? 'builtin' : 'cloned');
export const engineOfKind = (k) => engines.find((e) => e.voice_kind === k);
export const cloningEngines = () => engines.filter((e) => e.cloning); // OmniVoice, VoXtream, ...
export const cloningEngine = () => cloningEngines()[0]; // the server's default for a new voice
export const stylesEngine = () => engineOfKind('styles');
export const builtinEngine = () => engineOfKind('builtin');
const DEFAULT_CLONE_S = { min: 2, max: 30 }; // what an engine without `clone_secs` accepts
export const cloneWindow = (n) => engineByName(n)?.clone_secs ?? DEFAULT_CLONE_S;
export const noSteps = (e) => e.steps.min === e.steps.max;

let snap = null; // api/models as the last reload read it
export const lastModels = () => snap;
export async function loadEngine() {
  snap = null; // a snapshot is valid only for the reload that read it: a failed reload leaves none
  const mp = api('api/models').catch((err) => { unexpected(err); return null; }); // ONE snapshot per reload: `engines`, the rules notice and Settings' switches all come from it
  try { allEngines = await api('api/engines'); } catch (err) { unexpected(err); loadFailed('engines', 'Could not load the speech engines.', err, () => enginesChanged().catch(unexpected)); return false; }
  snap = await mp;
  engines = allEngines.filter((e) => (snap?.find((m) => m.engine === e.name)?.enabled ?? e.enabled) !== false);
  loadOk('engines');
  names.clear();
  for (const l of allEngines.flatMap((e) => e.languages)) if (!names.has(l.code) || names.get(l.code) === l.code) names.set(l.code, l.name);
  engine = engineByName(engine.name) ?? engine; // the reload made new objects; an engine that went away stays, so applyEngine sees the change
  if (snap) { rulesOff.clear(); snap.filter((m) => !m.text_rules).forEach((m) => rulesOff.add(m.engine)); } // the notice is optional
  explainRules();
  renderApply();
  return true;
}

// Most common languages first, then the rest by name.
export function langCodes(eng = engine) {
  const all = eng.languages.length ? eng.languages.map((l) => l.code) : (config.langs.length ? config.langs : [config.default_lang]);
  const label = (l) => names.get(l) || l;
  return [...COMMON_LANGS.filter((l) => all.includes(l)), ...all.filter((l) => !COMMON_LANGS.includes(l)).sort((a, b) => label(a).localeCompare(label(b)))];
}

// Options of a language <select>, narrowed by its `.lang-q` filter box (data-for = the select's id).
// The select remembers its engine (data-engine) for the filter box.
export function fillLangs(sel, keep = sel.value, eng = engineByName(sel.dataset.engine) ?? engine) {
  const q = $(`.lang-q[data-for="${sel.id}"]`);
  if (q && sel.dataset.engine !== eng.name) q.value = ''; // another engine's list: the old filter no longer applies
  const f = (q?.value || '').trim().toLowerCase();
  const codes = langCodes(eng);
  sel.dataset.engine = eng.name;
  setOptions(sel, codes.filter((l) => l === keep || !f || langName(l).toLowerCase().includes(f))
    .map((l) => `<option value="${esc(l)}"${l === keep ? ' selected' : ''}>${esc(langName(l))}</option>`).join(''));
  if (q) q.hidden = codes.length < FILTER_FROM;
}
document.addEventListener('input', (e) => {
  const q = e.target.closest?.('.lang-q');
  if (q) fillLangs($(`#${q.dataset.for}`));
});

// Studio default steps: the server's DEFAULT_STEPS for the default engine, the engine's own default otherwise.
export function defaultSteps(eng = engine) {
  const base = eng === engines[0] ? config.default_steps : eng.steps.default;
  return Math.min(Math.max(base, eng.steps.min), Math.min(eng.steps.max, DOC_MAX_STEPS));
}

// Called by the form's init (init = true: no user switch) and when another voice is picked.
export function applyEngine(keepLang, init = false) {
  const next = engineOf($('#voice').value), changed = next !== engine, was = $('#lang').value;
  engine = next;
  fillLangs($('#lang'), keepLang, engine);
  const lang = $('#lang'); // the default language this engine lacks: say so (a remembered choice is restored later)
  if (!changed && keepLang && lang.value !== keepLang && !store.get('form:lang')) explain(lang, `${langName(keepLang)} is not available for ${engineLabel(engine.name)}; switched to ${langName(lang.value)}.`);
  const st = $('#steps'), sp = $('#speed'), ok = engine.supports_speed;
  st.min = engine.steps.min;
  st.max = Math.min(engine.steps.max, DOC_MAX_STEPS);
  st.disabled = noSteps(engine);
  $('#steps-range').textContent = st.disabled ? '' : `(${st.min}–${st.max})`;
  const none = `${engineLabel(engine.name)} has no quality steps.`;
  explain(st, st.disabled ? none : '', `${none} It always runs in a single pass.`);
  sp.disabled = !ok;
  [sp.min, sp.max] = ok ? SPEED_RANGE : [1, 1]; // a fixed 1.00× is what gets sent
  if (!ok) sp.value = 1;
  const short = `${engineLabel(engine.name)} has no speed control.`;
  explain(sp, ok ? '' : short, `${short} Speech is always generated at its natural pace.`);
  if (changed && !init) switchEngine(was); // init: the form fills its own defaults
  explainRules();
  voiceHint();
  if ($('#lang').value !== was) $('#lang').dispatchEvent(new Event('langswitch')); // the voice list groups by language
}

// Form init: language = the user's pick, else the remembered one, else the server default, each only if
// this engine has it; otherwise the engine's first language, with a visible notice.
export function initLang(mine, saved = true) {
  const codes = langCodes(engine), lang = $('#lang'), asked = [saved && store.get('form:lang'), config.default_lang].find((l) => codes.includes(l));
  const to = [mine, asked].find((l) => codes.includes(l)) || codes[0];
  fillLangs(lang, to, engine);
  explain(lang, asked || !codes.length ? '' : `${langName(config.default_lang)} is not available for ${engineLabel(engine.name)}; switched to ${langName(to)}.`);
}

// A new engine has its own step bounds, speed support and languages.
function switchEngine(was) {
  const lang = $('#lang'), codes = engine.languages.map((l) => l.code);
  const mine = store.get('form:voice') === $('#voice').value, saved = (id) => (mine ? store.get(`form:${id}`) : null); // remembered values belong to the remembered voice
  $('#steps').value = defaultSteps();
  if (saved('steps') !== null && !$('#steps').disabled) $('#steps').value = saved('steps');
  if (!$('#steps').checkValidity()) $('#steps').value = defaultSteps();
  delete $('#steps').dataset.touched;
  if (engine.supports_speed) $('#speed').value = config.default_speed;
  const want = [saved('lang'), was].find((l) => l && codes.includes(l));
  if (want || !was) { if (want) lang.value = want; explain(lang, ''); } else {
    const to = codes.includes(config.default_lang) ? config.default_lang : codes[0];
    lang.value = to;
    explain(lang, `${langName(was)} is not available for ${engineLabel(engine.name)}; switched to ${langName(to)}.`);
  }
  for (const id of ['#steps', '#speed']) $(id).dispatchEvent(new Event('input', { bubbles: true })); // summary, speed label
  for (const id of ['steps', 'speed', 'lang']) if (!$(`#${id}`).disabled && $(`#${id}`).value) remember(id, $(`#${id}`).value); // stored values must describe the form
}
$('#voice').addEventListener('change', () => { voiceNote = ''; applyEngine($('#lang').value); });
$('#lang').addEventListener('change', () => explain($('#lang'), ''));

const KIND_HINT = { styles: 'style · fast', cloned: 'cloned voice · slower', builtin: 'built-in voice · fast' };
// One line under Voice: which engine speaks and what that means.
function voiceHint() {
  const v = voiceByName.get($('#voice').value), kind = v ? voiceKind(v) : engine.voice_kind;
  const lacks = [engine.supports_speed ? '' : 'speed', noSteps(engine) ? 'steps' : ''].filter(Boolean).join(' or ');
  const hint = [engineLabel(engine.name), KIND_HINT[kind], lacks && `no ${lacks} control`].filter(Boolean).join(' · ');
  const el = $('#voice-hint') || $('#voice').closest('.field').appendChild(Object.assign(document.createElement('p'), { id: 'voice-hint', className: 'hint' }));
  el.textContent = hint;
}

// What switching the rules off costs an engine (cloned voices cope without them).
export const poorNote = (e) => (e.voice_kind === 'cloned' ? '' : ` ${engineLabel(e.name)} reads numbers and abbreviations poorly without the rules.`);
export function explainRules() {
  const off = !engine.builtin_rules;
  $('#norm-reset').disabled = off;
  const switched = `Text rules are switched off for ${engineLabel(engine.name)} in Settings.`;
  const poor = poorNote(engine);
  explain($('#voice'), voiceNote || (rulesOff.has(engine.name) ? switched + poor : ''));
  if (rulesOff.has(engine.name)) return explain($('#norm-source'), switched + poor, `${switched}${poor} Nothing on this page has an effect for its voices.`, $('#norm-head'));
  const short = `${engineLabel(engine.name)} does not use the built-in rules. Your own rules still apply.`;
  explain($('#norm-source'), off ? short : '', `${short} The built-in rule set shown here has no effect; rules you add or edit run as usual.`, $('#norm-head'));
}

import { $, unexpected, esc, patch, setStatus } from './core.js';
import { builtinEngine, kindOf, langCodes, voiceEngine } from './engine.js';
import { defaultVoiceId, setDefault, tryVoice } from './clone-list.js';
import { config } from './status.js';

// ---------- fixed voices of a built-in-voice engine (VoXtream): named <lang>-<female|male> ----------
const regions = new Intl.DisplayNames(['en'], { type: 'language', fallback: 'code' });
const PART = /^(.+)-(female|male)$/;
export const langOf = (name) => PART.exec(name)?.[1] ?? name;
// "lv-female" -> "Latvian · female"
const langLabel = (code) => { try { return regions.of(code); } catch (e) { if (!(e instanceof RangeError)) unexpected(e); return code; } }; // not a language tag: the code
export function builtinLabel(name) {
  const m = PART.exec(name);
  return m ? `${langLabel(m[1])} · ${m[2]}` : name;
}

let chosen = '', last = []; // the language being browsed
const mine = (styles) => styles.filter((s) => kindOf(s.engine) === 'builtin' && s.kind === 'builtin'); // not the engine's cloned voices
const btn = (a, label) => `<button type="button" class="btn tiny" data-bi="${a}">${label}</button>`;

// Fills #builtin: a language select (not 160 chips) and the voices of that language.
export function renderBuiltin(styles) {
  const box = $('#builtin');
  if (!box) return;
  last = styles;
  const all = mine(styles), def = defaultVoiceId();
  // Every language a voice was recorded in is listed; one the engine cannot speak is marked (the voice can still speak the engine's languages).
  const inEngine = langCodes(builtinEngine()), langs = [...new Set(all.map((s) => langOf(s.name)))].sort((a, b) => langLabel(a).localeCompare(langLabel(b)));
  if (!langs.includes(chosen)) chosen = [langOf(def), config.default_lang, langs[0]].find((l) => langs.includes(l)) ?? '';
  if (!$('#bi-lang')) box.innerHTML = '<p id="builtin-status" class="status" role="status"></p><div class="field"><label for="bi-lang">Language</label><select id="bi-lang"></select></div><ul class="voice-rows" id="builtin-list"></ul>';
  patch($('#bi-lang'), langs.map((l) => `<option value="${esc(l)}"${l === chosen ? ' selected' : ''}>${esc(langLabel(l))} (${esc(l)})${inEngine.includes(l) ? '' : ' (voice only)'}</option>`).join(''));
  const list = all.filter((s) => langOf(s.name) === chosen).sort((a, b) => a.label.localeCompare(b.label));
  patch($('#builtin-list'), list.length ? list.map((s) => `<li data-name="${esc(s.name)}"><span class="name">${esc(s.label)}${s.name === def ? ' <span class="badge completed">Default</span>' : ''}</span>
    <span class="actions">${btn('try', `▶ Try<span class="sr-only"> ${esc(s.label)}</span>`)}${s.name === def ? '' : btn('default', `Set as default<span class="sr-only">: ${esc(s.label)}</span>`)}</span></li>`).join('')
    : '<li class="muted small">No built-in voices loaded.</li>');
}

const host = $('#voice-sections');
host.addEventListener('change', (e) => {
  if (e.target.id !== 'bi-lang') return;
  chosen = e.target.value;
  renderBuiltin(last);
});
host.addEventListener('click', async (e) => {
  const b = e.target.closest('#builtin-list button[data-bi]'), name = b?.closest('li').dataset.name;
  if (!b) return;
  const st = $('#builtin-status'), eng = builtinEngine();
  setStatus(st, '');
  if (b.dataset.bi === 'try') return tryVoice({ id: name, name, engine: voiceEngine.get(name), language: langCodes(eng).includes(langOf(name)) ? langOf(name) : undefined }, st);
  setStatus(st, ...await setDefault(name, builtinLabel(name)));
  $(`#builtin-list li[data-name="${CSS.escape(name)}"] [data-bi="try"]`)?.focus();
});

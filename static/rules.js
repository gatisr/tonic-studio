import { $, api, locked, isLocked, UserError, unexpected, esc, setOptions, setStatus } from './core.js';
import { config, langName, loadOk, loadFailed } from './status.js';
import { view } from './router.js';
import { afterSave, keepFocus } from './rules-focus.js';

// ---------- normalizers: editor for the text rules (src/normalizers.json format) ----------
const norm = { rules: null, saved: '', custom: false, lang: '', q: '', bad: new Map(), open: new Set(), confirm: null, seq: 0, timer: null, autoTry: false };
const page = () => $('main[data-view="normalizers"]'); // what a request locks
// kind -> [section title, "from" name, "to" name, add-button label, hint]
const NORM_KINDS = {
  replace: ['Replacements', 'text', 'replacement', 'Add replacement', 'Exact text, replaced everywhere it appears. An empty replacement removes the text.'],
  regex: ['Regex', 'pattern', 'replacement', 'Add regex rule', 'Rust regex syntax (not JavaScript): (?i) ignores case, \\b is a word boundary, $1 or ${1} inserts a group. Accented letters such as é are split into a base letter plus accent first, so don\'t put them inside [ ]. Errors show under Try it.'],
};
// section -> [title, what it does, JSON type, longer help (trusted HTML, optional)]
const NORM_JSON = {
  numbers: ['Numbers', 'digits → words', 'object'],
  letters: ['Letters', 'acronyms and single letters → letter names', 'object'],
  questions: ['Questions', 'yes/no questions → question particle', 'object', `<p>The model reads "?" like ".", so a yes/no question sounds like a statement.
    This puts the language's question particle in front: <i>Tu nāksi?</i> → <i>Vai tu nāksi?</i>
    A question that already is one is left alone, and so is anything unclear (a wrong particle can change the meaning).</p>
    <ul>
      <li><code>enabled</code>: <code>false</code> turns it off (the switch below)</li>
      <li><code>prefix</code>: the particle, lowercase (<i>vai</i>)</li>
      <li><code>question_words</code>: words that already make a question when among the first two (<i>Kur tu biji? Tu kur biji?</i>) or alone at the end (<i>Ejam, vai ne?</i>)</li>
      <li><code>lead</code>: conjunctions and interjections that stay before the particle (<i>Bet vai tu nāksi?</i>)</li>
      <li><code>prepositions</code>: looked past for a question word (<i>Ar ko tu runāji?</i>)</li>
      <li><code>subordinators</code>: start a side clause, so the particle goes to the main one (<i>Ja būs laiks, vai tu nāksi?</i>)</li>
    </ul>`],
  abbreviations: ['Abbreviations', 'words whose "." doesn\'t end a sentence', 'object'],
  chapter_words: ['Chapter words', 'words that start a heading line, e.g. ["chapter"] for "Chapter 3"', 'array'],
  max_chunk_len: ['Max chunk length', 'characters per model call, for scripts that need shorter input', 'number'],
  sample: ['Sample text', 'voice preview and "Try it" text', 'string'],
};
// The language's sample sentence (else the shared one).
const normSample = (l) => norm.rules?.[l]?.sample ?? norm.rules?.['*']?.sample ?? '';
const normDirty = () => !!norm.rules && (norm.bad.size > 0 || JSON.stringify(normPayload()) !== norm.saved); // unparsable edits count
const normList = (kind) => norm.rules[norm.lang][kind];
const normMatch = ([from, to], q) => !q || `${from}\n${to}`.toLowerCase().includes(q);
// Visible marker for whitespace that is part of a value (" ," vs ",").
function wsMark(v) {
  if (!v || !/^\s|\s$/.test(v)) return '';
  if (!v.trim()) return '␣ only';
  return `${/^\s/.test(v) ? '␣' : ''}…${/\s$/.test(v) ? '␣' : ''}`;
}
// Rows with an empty "from" would match everywhere: leave them out of what is tested and saved.
function normPayload() {
  const out = {};
  for (const [l, r] of Object.entries(norm.rules)) {
    out[l] = { ...r, replace: r.replace.filter(([f]) => f !== ''), regex: r.regex.filter(([f]) => f !== '') };
  }
  return out;
}

function setNorm(r, remap = null) { // remap: see afterSave; none = the rows keep their place only if nothing changed
  const rules = { '*': {}, ...r.rules };
  for (const v of Object.values(rules)) { v.replace ||= []; v.regex ||= []; }
  const was = JSON.stringify([norm.lang, norm.rules]);
  Object.assign(norm, { rules, saved: JSON.stringify(rules), custom: !!r.custom, confirm: null }); norm.bad.clear();
  if (!Object.hasOwn(rules, norm.lang)) norm.lang = Object.hasOwn(rules, config.default_lang) ? config.default_lang : '*';
  renderNorm(remap ?? (was === JSON.stringify([norm.lang, norm.rules]) ? undefined : () => null));
}
let loading = null; // one GET per visit: a re-entry during the load shares it
const loadNorm = () => (loading ??= fetchNorm().finally(() => { loading = null; })), lockPage = (fn) => locked(page(), fn, () => $('#norm-status'));
async function fetchNorm() {
  setStatus($('#norm-status'), 'Loading…');
  try { setNorm(await lockPage(() => api('api/normalizers'))); setStatus($('#norm-status'), ''); loadOk('rules'); } catch (err) { unexpected(err); loadFailed('rules', 'Could not load the text rules.', err, () => (normDirty() ? loadOk('rules') : isLocked(page(), openNorm) || loadNorm())); // a draft is never overwritten
    setStatus($('#norm-status'), `Couldn't load the rules: ${err.message}`, 'error');
    if (!norm.rules) $('#norm-lists').innerHTML = '<p class="muted">Retrying…</p>';
  }
}
export async function openNorm() { if (isLocked(page(), renderNorm)) return; // a load/save/reset is running: its completion draws the page
  if (!normDirty()) await loadNorm(); // keep an unsaved draft across page switches
  else renderNorm();
  const ta = $('#norm-try-text');
  if (!ta.value) { ta.value = normSample($('#norm-try-lang').value); norm.autoTry = true; }
  testSoon(0);
}

export function renderNorm(remap) {
  if (!norm.rules || isLocked(page(), renderNorm)) return;
  renderLangs();
  keepFocus(document, () => { renderRules(); renderJson(); }, remap);
  normState();
}
function renderLangs() {
  const langs = Object.keys(norm.rules).sort((a, b) => (a === '*' ? -1 : b === '*' ? 1 : a.localeCompare(b)));
  setOptions($('#norm-lang'), langs.map((l) => {
    const n = norm.rules[l].replace.length + norm.rules[l].regex.length;
    return `<option value="${esc(l)}"${l === norm.lang ? ' selected' : ''}>${l === '*' ? '* (all languages)' : esc(langName(l))} · ${n} rule${n === 1 ? '' : 's'}</option>`;
  }).join(''));
  const extra = config.langs.filter((l) => !Object.hasOwn(norm.rules, l));
  setOptions($('#norm-add'), '<option value="">Choose…</option>' + extra.map((l) => `<option value="${esc(l)}">${esc(langName(l))}</option>`).join(''));
  $('#norm-add').closest('.field').hidden = !extra.length;
  const tl = $('#norm-try-lang'), all = config.langs.length ? config.langs : [config.default_lang];
  if (tl.options.length !== all.length) { // config may arrive after the rules
    const was = tl.value || (norm.lang !== '*' ? norm.lang : config.default_lang);
    setOptions(tl, all.map((l) => `<option value="${esc(l)}">${esc(langName(l))}</option>`).join(''));
    tl.value = all.includes(was) ? was : config.default_lang;
  }
}

const normCell = (f, v, label, ph) => {
  const ws = wsMark(v);
  return `<span class="cell c${f}"${ws ? ` data-ws="${ws}"` : ''}><input data-f="${f}" value="${esc(v)}" aria-label="${esc(label)}" placeholder="${ph}" spellcheck="false" autocomplete="off" autocapitalize="off"></span>`;
};
function normRow(kind, i, [from, to], last, locked) {
  const [, a, b] = NORM_KINDS[kind], n = i + 1;
  const tool = (act, sym, label, off) => `<button type="button" class="btn tiny ghost" data-rule="${act}" aria-label="${label} ${n}"${off ? ' disabled' : ''}${off && locked ? ' title="Clear the filter to reorder"' : ''}>${sym}</button>`;
  return `<li data-i="${i}"><span class="rule-n" aria-hidden="true">${n}</span>
    ${normCell(0, from, `Rule ${n} ${a}`, a)}<span class="rule-arrow" aria-hidden="true">→</span>${normCell(1, to, `Rule ${n} ${b}`, '(remove)')}
    <span class="rule-tools">${tool('up', '↑', 'Move up rule', locked || i === 0)}${tool('down', '↓', 'Move down rule', locked || i === last)}${tool('del', '✕', 'Delete rule')}</span></li>`;
}
function renderRules() {
  const q = norm.q.trim().toLowerCase();
  $('#norm-scope').textContent = norm.lang === '*'
    ? 'Shared rules: they run for every language, after the language\'s own rules.'
    : `Rules for ${langName(norm.lang)}. The * rules (all languages) run after these.`;
  $('#norm-lists').innerHTML = Object.entries(NORM_KINDS).map(([kind, [title, , , add, hint]]) => {
    const list = normList(kind);
    let rows = '', shown = 0;
    list.forEach((r, i) => { if (normMatch(r, q)) { shown++; rows += normRow(kind, i, r, list.length - 1, !!q); } });
    const count = q ? `${shown} of ${list.length}` : list.length;
    return `<section class="card norm-sec" data-kind="${kind}" aria-labelledby="norm-${kind}-h">
      <h3 id="norm-${kind}-h">${title} <span class="muted">${count}</span></h3>
      <p class="hint">${esc(hint)}</p>
      ${rows ? `<ol class="rules" aria-labelledby="norm-${kind}-h">${rows}</ol>` : `<p class="muted small">${q ? 'No matching rules.' : 'No rules yet.'}</p>`}
      <button type="button" class="btn tiny" data-add>+ ${add}</button>
    </section>`;
  }).join('');
}
function renderJson() {
  const r = norm.rules[norm.lang];
  for (const d of $('#norm-json').querySelectorAll('details')) norm.open[d.open ? 'add' : 'delete'](d.dataset.sec); // keep open across re-renders
  $('#norm-json').innerHTML = Object.entries(NORM_JSON).map(([sec, [title, , type, about]]) => {
    const key = `${norm.lang}:${sec}`, bad = norm.bad.has(key);
    const text = bad ? norm.bad.get(key) : r[sec] == null ? '' : typeof r[sec] === 'string' ? r[sec] : JSON.stringify(r[sec], null, 2);
    const attrs = `id="norm-json-${sec}" data-sec="${sec}" aria-describedby="norm-json-${sec}-err"${bad ? ' aria-invalid="true"' : ''}`;
    const on = sec !== 'questions' ? '' : `<label class="check" data-on${r.questions && typeof r.questions === 'object' ? '' : ' hidden'}>
        <input type="checkbox" id="norm-questions-on"${r.questions?.enabled === false ? '' : ' checked'}> On <span class="muted">(off keeps the word lists)</span></label>`;
    const keep = sec !== 'letters' ? '' : `<div class="field" data-keep${r.letters && typeof r.letters === 'object' ? '' : ' hidden'}>
        <label for="norm-keep">Keep as words <span class="muted">(never spelled out; one word or regex per line, matched whole and case-sensitively)</span></label>
        <textarea id="norm-keep" class="mono" rows="6" spellcheck="false">${esc((r.letters?.keep || []).join('\n'))}</textarea></div>`;
    return `<details class="advanced norm-json" data-sec="${sec}"${norm.open.has(sec) ? ' open' : ''}>
      <summary>${title} <span class="muted">${secNote(sec, r)}</span></summary>
      <div class="norm-json-body">${about ? `<div class="hint norm-about">${about}</div>` : ''}${on}${keep}
        <label for="norm-json-${sec}">${title}${type === 'object' || type === 'array' ? ' (JSON)' : ''} <span class="muted">empty = not used</span></label>
        ${type === 'number' ? `<input type="number" step="1" ${attrs} value="${esc(text)}">`
          : `<textarea class="${type === 'string' ? '' : 'mono'}" rows="${type === 'object' ? 14 : 3}" spellcheck="false" ${attrs}>${esc(text)}</textarea>`}
        <p class="hint error" id="norm-json-${sec}-err">${bad ? jsonError(text, type) : ''}</p>
      </div></details>`;
  }).join('');
}
// Summary note: what the section does, and whether it is in use.
const secNote = (sec, r) => `· ${NORM_JSON[sec][1]}${r[sec] == null ? ' · not set' : r[sec].enabled === false ? ' · off' : ''}`;
const showNote = (sec, r) => { $(`#norm-json details[data-sec="${sec}"] summary .muted`).textContent = secNote(sec, r); };
function jsonError(text, type) {
  const what = { object: 'a JSON object: { … }', array: 'a JSON list: [ … ]', number: 'a whole number' }[type];
  if (type === 'number' && !text.trim()) return `Must be ${what}`; // unparsable number input: its value reads empty
  try {
    const v = JSON.parse(text);
    const ok = type === 'array' ? Array.isArray(v) : type === 'object' ? v && typeof v === 'object' && !Array.isArray(v) : type === 'number' ? Number.isInteger(v) : typeof v === type;
    return ok ? '' : `Must be ${what}`;
  } catch (e) { unexpected(e); return esc(e.message); }
}

function normState() {
  const dirty = normDirty(), bad = norm.bad.size;
  $('#norm-source').textContent = norm.custom ? 'Custom rules' : 'Built-in rules';
  $('#norm-dirty').hidden = !dirty;
  $('#norm-save').disabled = !dirty || bad > 0;
  const where = [...norm.bad.keys()].map((k) => { const [l, sec] = k.split(':'); return `${l} → ${NORM_JSON[sec][0]}`; });
  $('#norm-bad').textContent = bad ? `Invalid value in ${where.slice(0, 2).join(', ')}${bad > 2 ? ` +${bad - 2} more` : ''}` : '';
  $('#norm-bad').hidden = !bad;
  $('#norm-save').title = bad ? 'Fix the invalid values first' : 'Ctrl+S';
  $('#norm-discard').disabled = !dirty && !bad; // also drops unparsable JSON edits
  $('#norm-reset').hidden = !norm.custom;
  $('[data-nav="normalizers"]').classList.toggle('dirty', dirty);
  const c = norm.confirm;
  $('#norm-confirm').innerHTML = !c ? '' : `<div class="confirm" role="group" aria-label="Confirm">
    <span>${c === 'reset' ? 'Replace all your custom rules with the built-in ones? This can\'t be undone.' : c === 'import' ? 'Import replaces the rules of all languages. Throw away all unsaved changes?' : 'Throw away all unsaved changes?'}</span>
    <button type="button" class="btn tiny danger solid" data-confirm="yes">${c === 'reset' ? 'Reset to built-in' : c === 'import' ? 'Discard and import' : 'Discard changes'}</button>
    <button type="button" class="btn tiny" data-confirm="no">${c === 'reset' ? 'Keep my rules' : 'Keep editing'}</button></div>`;
}
function normChanged() { normState(); testSoon(); }


// ---------- normalizers: editing, save/import, Try it ----------
// Structural edits re-render the lists; focus follows the moved/new row.
function ruleOp(kind, i, op, f = 0, btn = null) {
  const list = normList(kind);
  let to = i;
  if (op === 'add') {
    list.splice(to = i + 1, 0, ['', '']);
    if (norm.q) { norm.q = ''; $('#norm-q').value = ''; } // a new empty row would be filtered out
  } else if (op === 'del') {
    list.splice(i, 1);
    to = Math.min(i, list.length - 1);
  } else {
    to = i + (op === 'up' ? -1 : 1);
    if (to < 0 || to >= list.length) return;
    [list[i], list[to]] = [list[to], list[i]];
  }
  renderLangs();
  renderRules();
  const sec = $(`[data-kind="${kind}"]`, $('#norm-lists')), li = $(`li[data-i="${to}"]`, sec);
  ((btn && li && $(`[data-rule="${btn}"]:not(:disabled)`, li)) || (li && $(`input[data-f="${f}"]`, li)) || $('[data-add]', sec)).focus();
  normChanged();
}
const rowOf = (el) => { const li = el.closest('li[data-i]'); return li && [el.closest('[data-kind]').dataset.kind, +li.dataset.i]; };
$('#norm-lists').addEventListener('input', (e) => {
  const at = rowOf(e.target);
  if (!at) return;
  normList(at[0])[at[1]][e.target.dataset.f] = e.target.value;
  const cell = e.target.parentElement, ws = wsMark(e.target.value);
  if (ws) cell.dataset.ws = ws; else delete cell.dataset.ws;
  normChanged();
});
$('#norm-lists').addEventListener('click', (e) => {
  const btn = e.target.closest('button');
  if (!btn) return;
  const kind = btn.closest('[data-kind]').dataset.kind;
  if (btn.hasAttribute('data-add')) return ruleOp(kind, normList(kind).length - 1, 'add');
  const [, i] = rowOf(btn);
  ruleOp(kind, i, btn.dataset.rule, 0, btn.dataset.rule);
});
$('#norm-lists').addEventListener('keydown', (e) => {
  const at = e.target.matches('input') && rowOf(e.target);
  if (!at) return;
  if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); ruleOp(at[0], at[1], 'add'); }
  else if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !norm.q.trim()) {
    e.preventDefault();
    ruleOp(at[0], at[1], e.key === 'ArrowUp' ? 'up' : 'down', +e.target.dataset.f);
  }
});
$('#norm-q').addEventListener('input', (e) => { norm.q = e.target.value; if (norm.rules) renderRules(); });

$('#norm-json').addEventListener('input', (e) => {
  const r = norm.rules[norm.lang];
  if (e.target.id === 'norm-keep') {
    r.letters.keep = e.target.value.split('\n').map((s) => s.trim()).filter(Boolean);
    const json = $('#norm-json-letters');
    if (!norm.bad.has(`${norm.lang}:letters`)) json.value = JSON.stringify(r.letters, null, 2);
    return normChanged();
  }
  if (e.target.id === 'norm-questions-on') {
    if (e.target.checked) delete r.questions.enabled; else r.questions.enabled = false;
    if (!norm.bad.has(`${norm.lang}:questions`)) $('#norm-json-questions').value = JSON.stringify(r.questions, null, 2);
    showNote('questions', r);
    return normChanged();
  }
  const sec = e.target.dataset.sec;
  if (!sec) return;
  // sample is plain text; a number input reports unparsable text as badInput with an empty value.
  const key = `${norm.lang}:${sec}`, text = e.target.value, type = NORM_JSON[sec][2];
  const err = e.target.validity.badInput ? jsonError('', type) : type === 'string' || !text.trim() ? '' : jsonError(text, type);
  e.target.setAttribute('aria-invalid', !!err);
  $(`#norm-json-${sec}-err`).innerHTML = err;
  if (err) norm.bad.set(key, text);
  else {
    norm.bad.delete(key);
    if (text.trim()) r[sec] = type === 'string' ? text : JSON.parse(text); else delete r[sec];
    showNote(sec, r);
    if (sec === 'letters') {
      const keep = $('[data-keep]', $('#norm-json'));
      keep.hidden = !r.letters;
      $('#norm-keep').value = (r.letters?.keep || []).join('\n');
    }
    if (sec === 'questions') {
      $('[data-on]', $('#norm-json')).hidden = !r.questions;
      $('#norm-questions-on').checked = r.questions?.enabled !== false;
    }
  }
  normChanged();
});

function pickLang(l) {
  norm.lang = l;
  renderNorm();
  const tl = $('#norm-try-lang'), ta = $('#norm-try-text');
  if (norm.lang !== '*' && [...tl.options].some((o) => o.value === norm.lang) && tl.value !== norm.lang) {
    if (norm.autoTry) ta.value = normSample(norm.lang);
    tl.value = norm.lang;
    testSoon(0);
  }
}
$('#norm-lang').addEventListener('change', (e) => pickLang(e.target.value));
// A button, not `change`: arrow keys change a closed select in some browsers.
$('#norm-add-go').addEventListener('click', () => {
  const l = $('#norm-add').value;
  if (!l) return setStatus($('#norm-status'), 'Choose a language to add first.', 'error');
  norm.rules[l] = { replace: [], regex: [] };
  pickLang(l);
  setStatus($('#norm-status'), `Added ${langName(l)}. Add rules, then save.`);
  normChanged();
  $('#norm-lang').focus();
});

async function saveNorm() {
  const st = $('#norm-status'); if ($('#norm-save').disabled || isLocked(page())) return; // Ctrl+S still reaches the page while it is locked: one request at a time
  setStatus(st, 'Saving…');
  try {
    const lang = norm.lang, old = structuredClone(norm.rules[lang]), was = document.activeElement;
    const r = await lockPage(() => api('api/normalizers', { method: 'PUT', json: { rules: normPayload() } }));
    setNorm(r, afterSave(old, () => (norm.lang === lang ? norm.rules[lang] : {})));
    setStatus(st, 'Saved.', 'ok'); if (was.disabled) st.focus(); // the Save button just went disabled (nothing to save): never body
  } catch (err) { unexpected(err); setStatus(st, `Not saved: ${err.message}`, 'error'); normState(); }
}
$('#norm-save').addEventListener('click', saveNorm);
$('#norm-export').addEventListener('click', () => {
  if (!norm.rules) return;
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([JSON.stringify(normPayload(), null, 2)], { type: 'application/json' }));
  a.download = 'normalizers.json';
  document.body.append(a); // a detached link doesn't download on iOS Safari
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
});
$('#norm-import').addEventListener('click', () => {
  if (!norm.rules) return setStatus($('#norm-status'), 'The rules haven\'t loaded yet.', 'error');
  if (!normDirty()) return $('#norm-file').click();
  norm.confirm = 'import'; normState(); $('[data-confirm="no"]').focus(); // import replaces the draft
});
// Import only fills the draft: the user reviews it (Try it) and the server validates on Save.
$('#norm-file').addEventListener('change', async (e) => {
  const file = e.target.files[0], st = $('#norm-status');
  e.target.value = ''; // same file can be picked again
  if (!file || !norm.rules) return;
  try {
    const obj = JSON.parse(await file.text());
    const rules = obj && typeof obj.rules === 'object' ? obj.rules : obj; // accepts the export or a GET response
    const isObj = (v) => v && typeof v === 'object' && !Array.isArray(v);
    const FORMAT = 'expected {"<lang>": {"replace": [[from, to], ...], "regex": [[pattern, to], ...]}, ...}';
    const pairs = (l) => l == null || (Array.isArray(l) && l.every(Array.isArray)); // what the editor can show
    if (!isObj(rules) || !Object.values(rules).every((l) => isObj(l) && pairs(l.replace) && pairs(l.regex))) throw new UserError(FORMAT);
    const saved = norm.saved;
    setNorm({ rules, custom: norm.custom });
    norm.saved = saved; // stays "unsaved" until Save
    normChanged();
    setStatus(st, `Imported ${file.name}: it replaces the rules of all languages. Check it with Try it, then Save.`, 'ok');
  } catch (err) { unexpected(err); setStatus(st, `Couldn't import ${file.name}: ${err.message}`, 'error'); }
});
$('#norm-discard').addEventListener('click', () => { norm.confirm = 'discard'; normState(); $('[data-confirm="no"]').focus(); });
$('#norm-reset').addEventListener('click', () => { norm.confirm = 'reset'; normState(); $('[data-confirm="no"]').focus(); });
$('#norm-confirm').addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-confirm]');
  if (!btn) return;
  const what = norm.confirm, st = $('#norm-status');
  norm.confirm = null;
  if (btn.dataset.confirm === 'yes' && what === 'import') return normState(), $('#norm-file').click();
  if (btn.dataset.confirm === 'yes' && what === 'discard') {
    setNorm({ rules: JSON.parse(norm.saved), custom: norm.custom });
    setStatus(st, 'Changes discarded.');
  } else if (btn.dataset.confirm === 'yes') {
    setStatus(st, 'Resetting…');
    try { setNorm(await lockPage(() => api('api/normalizers', { method: 'DELETE' }))); setStatus(st, 'Reset to the built-in rules.', 'ok'); }
    catch (err) { unexpected(err); setStatus(st, `Couldn't reset: ${err.message}`, 'error'); }
  }
  normState();
  $(btn.dataset.confirm === 'no' ? `#norm-${what}` : '#norm-lang').focus();
  testSoon(0);
});
document.addEventListener('keydown', (e) => {
  if (view === 'normalizers' && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') { e.preventDefault(); saveNorm(); }
});
addEventListener('beforeunload', (e) => { if (normDirty()) { e.preventDefault(); e.returnValue = ''; } });

// Try it: debounced POST of the draft; the server's 400 is how a bad (Rust) regex shows up.
function testSoon(ms = 400) { clearTimeout(norm.timer); norm.timer = setTimeout(testNorm, ms); }
async function testNorm() {
  const text = $('#norm-try-text').value, out = $('#norm-try-out'), errBox = $('#norm-try-err');
  if (!norm.rules || view !== 'normalizers') return;
  const seq = ++norm.seq; // also drops a reply still in flight when the text was cleared
  if (!text.trim()) { out.textContent = ''; errBox.hidden = true; return; }
  out.classList.add('stale');
  try {
    const r = await api('api/normalizers/test', { method: 'POST', json: { text, lang: $('#norm-try-lang').value, rules: normPayload() } });
    if (seq !== norm.seq) return;
    out.textContent = r.text;
    out.classList.remove('stale');
    errBox.hidden = true;
  } catch (err) { unexpected(err);
    if (seq !== norm.seq) return;
    errBox.textContent = err.message;
    errBox.hidden = false;
  }
}
$('#norm-try-text').addEventListener('input', () => { norm.autoTry = false; testSoon(); });
$('#norm-try-lang').addEventListener('change', () => testSoon(0));

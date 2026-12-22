const { test, expect } = require('@playwright/test');
const fs = require('fs');
const path = require('path');

// Every error handler in static/*.js must pass what it catches through unexpected() (or rethrow it), so a programming error can never turn into status text unseen.
// The check reads code only: comments and strings are blanked, nested closures are dropped, and a no-op `unexpected(new UserError(...))` does not count.
const DIR = path.join(__dirname, '..', 'static');
const CLOSE = { '(': ')', '{': '}' };

// Same length, same newlines: comments and the insides of strings/templates become spaces. The code inside a template's ${...} stays (it runs).
// A regex literal is skipped as a unit and its body blanked, so a quote, a backtick, \/ or /* inside it cannot open a string or comment.
// A `/` after the `)` of an if/while/for header is a regex. shortcut: after `}` or another `)` it counts as division, so a regex statement right after a block is not recognised; the directory guard below catches the damage.
const AFTER_OP = /[(,=:[!&|?{};+\-*%<>~^]$|\b(?:return|typeof|case|in|of|do|else|void|delete|throw|yield|await|new)$/;
function regexEnd(src, i) { // index after the regex literal that starts at i, or -1 (not a regex: a line ends first)
  let inClass = false;
  for (let j = i + 1; j < src.length && src[j] !== '\n'; j++) {
    if (src[j] === '\\') j++;
    else if (src[j] === '[') inClass = true;
    else if (src[j] === ']') inClass = false;
    else if (src[j] === '/' && !inClass) { while (/[a-z]/.test(src[j + 1] ?? '')) j++; return j + 1; }
  }
  return -1;
}
const HEADER = /\b(?:if|while|for)\s*$/;
function afterHeader(out) { // does the code so far end with the `)` of an if/while/for header?
  const c = out.trimEnd();
  if (!c.endsWith(')')) return false;
  let d = 0, i = c.length - 1;
  for (; i >= 0; i--) { if (c[i] === ')') d++; else if (c[i] === '(' && --d === 0) break; }
  return i > 0 && HEADER.test(c.slice(0, i));
}
function blank(src) { return scan(src, 0, false)[0]; }
function scan(src, from, nested) { // nested: stop at the } that closes a ${
  let out = '', i = from, depth = 0, tail = ''; // tail: the last code before i, to tell a regex from a division
  const pad = (s) => s.replace(/[^\n]/g, ' ');
  while (i < src.length) {
    const two = src.slice(i, i + 2), c = src[i];
    let end = -1;
    if (two === '//') end = src.indexOf('\n', i) < 0 ? src.length : src.indexOf('\n', i);
    else if (two === '/*') end = src.indexOf('*/', i) < 0 ? src.length : src.indexOf('*/', i) + 2;
    else if (c === '/' && (!tail.trim() || AFTER_OP.test(tail.trimEnd()) || afterHeader(out)) && regexEnd(src, i) > 0) { const e = regexEnd(src, i); out += `/${pad(src.slice(i + 1, e))}`; i = e; tail = 'a'; continue; }
    else if (c === '"' || c === "'") {
      end = i + 1;
      while (end < src.length && src[end] !== c) end += src[end] === '\\' ? 2 : 1;
      end++;
      tail = 'a';
    } else if (c === '`') {
      out += ' '; i++;
      while (i < src.length && src[i] !== '`') {
        if (src[i] === '\\') { out += pad(src.slice(i, i + 2)); i += 2; } else if (src.startsWith('${', i)) { const [o, e] = scan(src, i + 2, true); out += `  ${o} `; i = e + 1; } else { out += pad(src[i]); i++; }
      }
      out += ' '; i++; tail = 'a';
      continue;
    } else if (nested && c === '{') depth++;
    else if (nested && c === '}' && depth-- === 0) return [out, i];
    if (end < 0) { out += c; i++; if (!/\s/.test(c)) tail = (tail + c).slice(-8); else if (!tail.endsWith(' ')) tail += ' '; } else { out += pad(src.slice(i, end)); i = end; }
  }
  return [out, i];
}
// The balanced group that opens at `open`, brackets included.
function group(src, open) {
  const o = src[open], c = CLOSE[o];
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === o) depth++;
    else if (src[i] === c && --depth === 0) return src.slice(open, i + 1);
  }
  return src.slice(open);
}
// Code that does not run when the handler does: nested closures with a block body.
const dropClosures = (b) => { let r = b; for (let m; (m = /(=>|\bfunction\b[^{]*)\s*\{/.exec(r));) { const open = r.indexOf('{', m.index); r = r.slice(0, m.index) + ' ' + r.slice(open + group(r, open).length); } return r; };
// A real call that reports, or a rethrow. `unexpected(new UserError(..))` never logs: it only pretends.
const reports = (body) => { const b = dropClosures(body); return /\bunexpected\s*\((?!\s*new\s+(User|Api)Error\b)/.test(b) || /\bthrow\b/.test(b); };
// A handler given as a function: `unexpected` itself, or `(e) => body`, or `function (e) { body }`.
function fnBody(arg) {
  const a = arg.trim();
  if (a === 'unexpected') return 'unexpected(e)';
  const m = /^(?:async\s*)?(?:\(\s*\w*\s*\)|\w+)\s*=>/.exec(a) || /^(?:async\s*)?function\b[^{]*/.exec(a);
  return m ? a.slice(m[0].length) : '';
}
function args(src, open) {
  const g = group(src, open).slice(1, -1), out = [];
  let depth = 0, from = 0;
  for (let i = 0; i < g.length; i++) {
    if ('({['.includes(g[i])) depth++;
    else if (')}]'.includes(g[i])) depth--;
    else if (g[i] === ',' && !depth) { out.push(g.slice(from, i)); from = i + 1; }
  }
  return [...out, g.slice(from)];
}
const line = (src, i) => src.slice(0, i).split('\n').length;

// Silent-skip guard: the code it leaves must still balance its ( { [, and no line that has code (by an independent regex tokenizer that only
// drops strings, templates and comments) may come out empty (a misread string or comment swallows lines).
const TOKENS = /'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\.|[^`\\])*`|\/\*[\s\S]*?\*\/|\/\/[^\n]*/g;
exports.blankedCode = (code) => {
  const out = blank(code), bad = [];
  if (out.split('\n').length !== code.split('\n').length) bad.push('lines');
  for (const [o, c] of ['()', '{}', '[]']) if (out.split(o).length !== out.split(c).length) bad.push(`${o}${c}`);
  const want = code.replace(TOKENS, (m) => m.replace(/[^\n]/g, ' ')).split('\n'), got = out.split('\n');
  want.forEach((l, i) => { if (l.trim() && !got[i]?.trim()) bad.push(`line ${i + 1} swallowed`); });
  return bad;
};

// Handlers that do not report: [line, ...].
exports.unhandled = (code) => {
  const src = blank(code), bad = [];
  for (const m of src.matchAll(/\bcatch\b\s*(\([^)]*\))?\s*\{/g)) { // try/catch
    const open = src.indexOf('{', m.index);
    if (!reports(group(src, open))) bad.push(line(src, m.index));
  }
  for (const m of src.matchAll(/\.catch\s*\(/g)) { // promise.catch(handler)
    if (!reports(fnBody(args(src, src.indexOf('(', m.index))[0]))) bad.push(line(src, m.index));
  }
  for (const m of src.matchAll(/\.then\s*\(/g)) { // promise.then(ok, onError)
    const a = args(src, src.indexOf('(', m.index));
    if (a.length > 1 && !reports(fnBody(a[1]))) bad.push(line(src, m.index));
  }
  return bad;
};

test('every error handler in static/*.js reports through unexpected()', () => {
  const bad = [];
  for (const f of fs.readdirSync(DIR).filter((n) => n.endsWith('.js'))) {
    for (const l of exports.unhandled(fs.readFileSync(path.join(DIR, f), 'utf8'))) bad.push(`${f}:${l}`);
  }
  expect(bad).toEqual([]);
});

test('the blanker keeps the code of every static/*.js line (nothing is silently skipped)', () => {
  const bad = [];
  for (const f of fs.readdirSync(DIR).filter((n) => n.endsWith('.js'))) {
    for (const l of exports.blankedCode(fs.readFileSync(path.join(DIR, f), 'utf8'))) bad.push(`${f}: ${l}`);
  }
  expect(bad).toEqual([]);
});

test('the blanker reads regex literals as code', () => {
  const b = exports.blankedCode, w = exports.writes, un = exports.unhandled;
  const catchLater = '\ntry { a(); } catch (e) { show(e); }';
  for (const re of ["/'/g", '/"/', '/`/', '/\\/\\//', '/\\/*x/', '/[\'"`]/', '/[/]\'/']) {
    expect(un(`const q = ${re};${catchLater}`)).toEqual([2]); // the regex must not swallow the catch after it
    expect(w(`const q = ${re};\nlist.innerHTML = h;`)).toEqual(['list.innerHTML =']);
  }
  expect(un(`const a = b / 2; const c = d / 3;${catchLater}`)).toEqual([2]); // division is not a regex
  expect(un(`if (/^https?:\\/\\//.test(u)) a();${catchLater}`)).toEqual([2]);
  expect(un("if (ok) /'/.test(s) && a();" + catchLater + "\nconst z = 'q';")).toEqual([2]); // a regex right after an if header
  expect(b("if (ok) /'/.test(s) && a();" + catchLater + "\nconst z = 'q';")).toEqual([]);
  expect(b("function f() {}\n/'/.test(s);" + catchLater + "\nconst z = 'q';")).toEqual([]);
  expect(b("a = 'x;\ntry { y(); } catch (e) {}\nb = 'q';")).toEqual(['line 2 swallowed']); // the guard sees lines a misread string swallows
  expect(b("const r = {a: 1}.a / 2, t = s.replace(/'/g, '');" + catchLater)).toEqual([]);
  expect(b('const w = `${a}px` / 2;' + catchLater)).toEqual([]);
  expect(b("const q = /'/; f(1);\nconst r = /[(]/;\nconst s = '(';")).toEqual([]);
  expect(b("const s = '(' + `{`;")).toEqual([]);
  expect(b('f(1; // )')).toEqual(['()']); // the guard itself sees an unbalanced file
});

test('the check itself cannot be fooled', () => {
  const un = exports.unhandled;
  expect(un('try { a(); } catch (e) { /* unexpected(e) */ }')).toEqual([1]); // a comment
  expect(un('try { a(); } catch (e) { status("unexpected(e)"); }')).toEqual([1]); // a string
  expect(un('try { a(); } catch (e) { const later = () => { unexpected(e); }; }')).toEqual([1]); // a closure that never runs
  expect(un('try { a(); } catch (e) { unexpected(new ApiError(String(e))); }')).toEqual([1]); // a no-op
  expect(un('p.then(ok, (e) => { show(e); });')).toEqual([1]); // the second argument of then
  expect(un('p.catch((e) => show(e));')).toEqual([1]);
  expect(un('p.catch(show);')).toEqual([1]);
  expect(un('try { a(); } catch { show(); }')).toEqual([1]); // no binding
  expect(un('try { a(); } catch (e) { unexpected(e); }')).toEqual([]);
  expect(un('try { a(); } catch (e) { throw new UserError("x"); }')).toEqual([]);
  expect(un('p.catch(unexpected); p.then(ok, unexpected); p.catch((e) => { unexpected(e); });')).toEqual([]);
});

// Every core.js helper a static file uses must be imported from core.js (a missing import is a ReferenceError that hides the real message).
const coreNames = (core) => [...core.matchAll(/^export (?:async )?(?:const|let|class|function) ([\w$]+)/gm)].map((m) => m[1]);
exports.missingImports = (code, names) => {
  const src = blank(code), imp = [...src.matchAll(/import\s*\{([^}]*)\}\s*from/g)].flatMap((m) => m[1].split(',').map((x) => x.trim()));
  const body = src.replace(/^import[^;]*;/gm, '');
  return names.filter((n) => !imp.includes(n) && new RegExp(`(?<![\\w$.])${n.replace(/\$/g, '\\$')}(?![\\w$\\x7b])`).test(body) && !new RegExp(`^(?:export\\s+)?(?:async\\s+)?(?:const|let|function|class)\\s+${n.replace(/\$/g, '\\$')}\\b`, 'm').test(body)); // only a top-level declaration exempts a name: a local of the same name leaves the import missing
};
test('every static/*.js imports each core.js helper it uses', () => {
  const names = coreNames(fs.readFileSync(path.join(DIR, 'core.js'), 'utf8')), bad = [];
  for (const f of fs.readdirSync(DIR).filter((n) => n.endsWith('.js') && n !== 'core.js')) {
    for (const n of exports.missingImports(fs.readFileSync(path.join(DIR, f), 'utf8'), names)) bad.push(`${f}: ${n}`);
  }
  expect(bad).toEqual([]);
  expect(names).toContain('unexpected');
  expect(exports.missingImports("import { known } from './core.js';\nx(() => { unexpected(e); known(e); });", names)).toEqual(['unexpected']);
  // c25 u4: a helper used only inside a template's ${...} is still a use; text around it is not
  expect(exports.missingImports("import { $ } from './core.js';\nconst a = `<b>${esc(x)}</b> fmtBytes`;", names)).toEqual(['esc']);
  expect(exports.missingImports("import { $ } from './core.js';\nconst a = `${`${fmtBytes(n)}`} ${ {a: 1}.a } esc`; $('a');", names)).toEqual(['fmtBytes']);
  expect(exports.missingImports("import { $, known } from './core.js';\n$('a'); const y = o.unexpected;", names)).toEqual([]);
  // c29 u3: a local does not stand in for the import; a top-level declaration does
  expect(exports.missingImports("import { $ } from './core.js';\nasync function f(v) {\n  const patch = {};\n  use(patch);\n}", names)).toEqual(['patch']);
  expect(exports.missingImports("import { $ } from './core.js';\nconst patch = {};\nuse(patch);", names)).toEqual([]);
});

// Lists that the reloader (enginesChanged) redraws are written through core.js patch(): identical markup is skipped, a changed one keeps focus, typing and open <details>.
// Any other direct write (innerHTML =, innerHTML +=, outerHTML =, insertAdjacentHTML, replaceChildren) is allowed only at the SITES listed here: <select> options (the value is kept by code),
// one-time builds, or text that carries no state. A site is the line's text up to the write; a new write, or one moved into a patch()-owned element, fails until it is listed on purpose.
const WRITE = /\.innerHTML\s*\+?=(?!=)|\.outerHTML\s*\+?=(?!=)|\[\s+\]\s*=(?!=)|\bsetHTMLUnsafe\s*\(|\binsertAdjacentHTML\s*\(|\breplaceChildren\s*\(/g;
// Every entry stays for a reason: only a TRUE one-shot write (built once, guarded to run once, a throw-away node, text without a focusable inside) or a user-initiated redraw that places the focus itself.
// Lists a poll/reloader/load*/render* redraws (and every <select>: core.js setOptions) go through patch().
const SITES = {
  'core.js': ['el.innerHTML ='], // patch() itself
  'job-actions.js': ['if (!chunkData.has(j.id)) box.innerHTML ='], // "Loading…" placeholder, only until the first data arrives
  'jobs.js': [
    '.catch((err) => { unexpected(err); $(\'#jobs\').innerHTML =', // no snapshot yet: the list holds only this message
    'el.innerHTML =', // the skeleton of a NEW job card, built once
    'if (!sorted.length) { list.innerHTML =', // empty state: the list is being emptied on purpose, nothing to keep
  ],
  'player.js': [
    'el.replaceChildren(', // one plain-text line (no focusable)
    'if (sel.dataset.html !== html) { sel.innerHTML =', // own skip-if-unchanged guard (the same as patch)
  ],
  'rules.js': [
    '$(\'#norm-confirm\').innerHTML =', // user-initiated confirm; the click handler places the focus
    '$(\'#norm-json\').innerHTML =', // every renderNorm (load, Save, language switch) goes through keepFocus (rules-focus.js); open <details> carried over by hand
    '$(\'#norm-lists\').innerHTML =', // renderNorm wraps it in keepFocus (rules-focus.js); ruleOp places the focus on the moved row; the filter input is outside
    '$(`#norm-json-${sec}-err`).innerHTML =', // escaped one-line error text, no focusable
    'if (!norm.rules) $(\'#norm-lists\').innerHTML =', // "Retrying…" before any rules exist
  ],
  'settings.js': ['$(\'#set-engines\').innerHTML ='], // show(): entry, Save and Enter-submit; it gives the focused control back by id (the reloader goes through redrawSettings -> patch())
  'status.js': ['banner.innerHTML ='], // only when the engine state changes; a banner with no focusable
  'statusbar.js': ["if (el._shape === shape) { const next = document.createElement('div'); next.innerHTML ="], // only the throw-away node that parses a chip's new text; every visible write goes through patch()
  'style-mix.js': ['box.innerHTML ='], // initMixer: built once per fresh section; the rows go through patch()
  'textview.js': [
    'box.innerHTML =', // only when the chunk count changes: renderText gives a focused part (tabindex span) back by data-idx
    'if (box) box.innerHTML =', // load-error message, no focusable
  ],
  'voice-sections.js': [
    'box.replaceChildren(', // re-attaches the kept sections; the focus is handed back right after
    'const make = (k, html) => { const n = document.createElement(\'template\'); n.innerHTML =', // a detached template for a NEW section
    'if (s._h !== h) { s.innerHTML =', // the badge text (own skip-if-unchanged guard), no focusable
  ],
  'voices-builtin.js': ['if (!$(\'#bi-lang\')) box.innerHTML ='], // built once
};
exports.writes = (code) => {
  const raw = code.split('\n'), b = blank(code);
  return [...b.matchAll(WRITE)].filter((m) => m[0][0] !== '[' || /\[\s*['"](?:inner|outer)HTML['"]/.test(code.slice(m.index, m.index + m[0].length))) // a blanked ['   '] is a write only if it was innerHTML/outerHTML
    .map((m) => { const l = line(code, m.index), col = m.index + m[0].length - (b.lastIndexOf('\n', m.index) + 1); return raw[l - 1].slice(0, col).trim(); });
};
test('render functions write their lists through patch(), not innerHTML', () => {
  const found = {};
  for (const f of fs.readdirSync(DIR).filter((n) => n.endsWith('.js'))) {
    const w = exports.writes(fs.readFileSync(path.join(DIR, f), 'utf8'));
    if (w.length) found[f] = w.sort();
  }
  expect(found).toEqual(SITES);
});
test('the write check sees every way of writing markup', () => {
  expect(exports.writes('a.insertAdjacentHTML("x", h); b.outerHTML = h; c.innerHTML += h; d.innerHTML = h; e.replaceChildren(); f.innerHTML == 1; // g.innerHTML = 1')).toHaveLength(5);
  expect(exports.writes("a.outerHTML += h; b['innerHTML'] = h; c[\"outerHTML\"] = h; d.setHTMLUnsafe(h); e['other'] = 1; f['innerHTML'] == 1;")).toHaveLength(4);
});

import { $, api, unexpected, esc, patch, setStatus, locked } from './core.js';

// ---------- Supertonic style mixer: 2-4 styles with weights -> POST /v1/styles/mix ----------
const MIN_PARTS = 2, MAX_PARTS = 4, W_MIN = 1, W_MAX = 100, W_DEFAULT = 50, PCT = 100;
const NAME_RE = /^[A-Za-z0-9_-]{1,64}$/;
let names = [], custom = [], rows = [], nextRow = 0, box = null, onSaved = () => {}; // rows: [{row, style, weight}], row = a stable id, never the position
const rowsEl = () => $('#mix-rows', box), say = (m, kind) => setStatus($('#mix-status', box), m, kind);
const newRow = (style) => ({ row: nextRow++, style, weight: W_DEFAULT }), rowOf = (el) => rows.find((r) => r.row === +el.dataset.row);
const shares = () => { const t = rows.reduce((a, r) => a + r.weight, 0); return rows.map((r) => Math.round((r.weight / t) * PCT)); };

function drawRows() {
  const pct = shares();
  patch(rowsEl(), rows.map((r, i) => `<div class="mix-row">
    <select id="mix-s${r.row}" data-row="${r.row}" aria-label="Style ${i + 1}">${names.map((n) => `<option${n === r.style ? ' selected' : ''}>${esc(n)}</option>`).join('')}</select>
    <label for="mix-w${r.row}">Weight of ${esc(r.style)}</label><input type="range" id="mix-w${r.row}" data-row="${r.row}" min="${W_MIN}" max="${W_MAX}" value="${r.weight}">
    <output id="mix-o${r.row}" for="mix-w${r.row}" aria-live="off">${pct[i]} %</output>
    <button type="button" class="btn tiny" data-mix="rm" data-row="${r.row}" aria-label="Remove ${esc(r.style)} from the mix"${rows.length <= MIN_PARTS ? ' disabled' : ''}>✕</button></div>`).join('')); // patch: a reload that changes nothing keeps the focused slider and an open select
  $('[data-mix="add"]', box).disabled = rows.length >= MAX_PARTS || !names.length; // nothing to add before the styles load
  result();
}
function result() {
  const pct = shares();
  rows.forEach((r, i) => { const o = $(`#mix-o${r.row}`, box); if (o) o.textContent = `${pct[i]} %`; });
  $('#mix-result', box).textContent = names.length ? `Result: ${rows.map((r, i) => `${r.style} ${pct[i]} %`).join(' · ')}` : '';
}

// Called whenever the voices are (re)loaded: keeps the rows whose style still exists.
export function setMixNames(all, mine) {
  names = all; custom = mine;
  if (!box) return;
  rows = rows.filter((r) => names.includes(r.style));
  while (names.length && rows.length < MIN_PARTS) rows.push(newRow(names[rows.length % names.length]));
  drawRows();
}

async function save(overwrite) {
  let name = $('#mix-name', box).value.trim();
  if (!NAME_RE.test(name)) { $('#mix-replace', box).hidden = true; return say('Name the style: letters A–Z, digits, _ and -, up to 64 characters.', 'error'); }
  const same = custom.find((n) => n.toLowerCase() === name.toLowerCase()); // the server matches the exact name
  if (same && !overwrite) {
    $('#mix-replace', box).hidden = false;
    $('#mix-replace', box).dataset.name = same;
    return say(`“${same}” already exists${same === name ? '' : ` (you typed “${name}”)`}. Replace “${same}”, or choose another name.`, 'error');
  }
  if (same) name = same;
  const json = { name, parts: rows.map((r) => ({ style: r.style, weight: r.weight })), overwrite }; // read before the lock
  say('Saving…');
  try {
    await locked($('form', box), async () => { // hiding the focused Replace happens inside the lock (focus goes to the status); the reload too, so a second Save sees the new list
      $('#mix-replace', box).hidden = true;
      await api('v1/styles/mix', { method: 'POST', json });
      say(`Saved “${name}”. It is under Your styles: press ▶ Try to hear it.`, 'ok');
      await onSaved();
    }, $('#mix-status', box));
  } catch (err) { unexpected(err); say(err.message, 'error'); }
}

export function initMixer(el, saved) {
  box = el; onSaved = saved;
  box.innerHTML = `<form novalidate><p class="hint">Blend 2–4 styles into a new one. Weights are relative; the shares are shown.</p>
    <div id="mix-rows"></div><button type="button" class="btn tiny" data-mix="add" disabled>+ Add a style</button>
    <p id="mix-result" class="hint"></p>
    <div class="field"><label for="mix-name">Name of the new style</label><input id="mix-name" maxlength="64" autocomplete="off"></div>
    <div class="controls"><button type="submit" class="btn primary">Save style</button><button type="button" class="btn" id="mix-replace" data-mix="replace" hidden>Replace it</button></div>
    <p id="mix-status" class="status" role="status" tabindex="-1"></p></form>`;
  box.addEventListener('submit', (e) => { e.preventDefault(); save(false); });
  box.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-mix]');
    if (!b || b.dataset.mix === 'replace') { if (b) { $('#mix-name', box).value = b.dataset.name; save(true); } return; }
    if (b.dataset.mix === 'add') { rows.push(newRow(names[rows.length % names.length])); drawRows(); $(`#mix-s${rows.at(-1).row}`, box).focus(); } else { rows = rows.filter((x) => x !== rowOf(b)); drawRows(); $('[data-mix="add"]', box).focus(); }
  });
  box.addEventListener('input', (e) => {
    if (e.target.type === 'range') { rowOf(e.target).weight = +e.target.value; result(); }
  });
  box.addEventListener('change', (e) => { if (e.target.tagName === 'SELECT') { const r = rowOf(e.target); r.style = e.target.value; drawRows(); $(`#mix-s${r.row}`, box).focus(); } });
  setMixNames(names, custom);
}

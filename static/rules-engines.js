import { $, api, unexpected, esc, patch, setStatus, locked, isLocked } from './core.js';
import { enginesChanged } from './engines-changed.js';
import { engineLabel, engines, explainRules, poorNote, rulesOff } from './engine.js';

// "Apply to" switches in the Text rules header: one checkbox per engine, saved at once.
const box = () => $('#norm-apply');
const statusEl = () => $('#norm-apply-status'); // patch() replaces it: look it up when needed
// ⓘ beside an engine's switch while its rules are off: what that costs.
const poorInfo = (e) => { const n = poorNote(e).trim(); return n && rulesOff.has(e.name) ? `<span class="info" data-engine="${esc(e.name)}" tabindex="0" role="img" aria-label="${esc(n)}" title="${esc(n)}">ⓘ</span>` : ''; };
const fixedInfo = (e) => { const n = `This engine always applies the text rules. They cannot be switched off for ${engineLabel(e.name)}.`; return `<span class="info" data-engine="${esc(e.name)}" tabindex="0" role="img" aria-label="${esc(n)}" title="${esc(n)}">ⓘ</span>`; };
export async function renderApply() {
  if (!engines.length) return;
  if (isLocked(box(), renderApply)) return; // a save is running: redrawn once after it
  let el = box();
  if (!el) {
    el = Object.assign(document.createElement('div'), { id: 'norm-apply', className: 'row norm-apply' });
    $('#norm-head').append(el);
  }
  const status = $('#norm-apply-status');
  const keep = status?.textContent, kind = status?.className;
  patch(el, `<span id="norm-apply-l">Apply to:</span>${engines.map((e) => `<label class="check"><input type="checkbox" data-engine="${esc(e.name)}"${rulesOff.has(e.name) ? '' : ' checked'}${e.rules_optional ? '' : ' disabled'}> ${esc(engineLabel(e.name))}</label>${e.rules_optional ? poorInfo(e) : fixedInfo(e)}`).join('')}<span id="norm-apply-status" class="status" role="status" tabindex="-1"></span>`);
  if (keep) setStatus($('#norm-apply-status'), keep, kind.replace('status ', ''));
}
document.addEventListener('change', (e) => {
  const c = e.target.closest?.('#norm-apply input');
  if (!c) return;
  const name = c.dataset.engine, want = c.checked, label = engineLabel(name); // read before the first await
  locked(box(), async () => {
    setStatus(statusEl(), 'Saving…');
    try {
      await api(`api/models/${encodeURIComponent(name)}`, { method: 'PATCH', json: { text_rules: want } });
      rulesOff[want ? 'delete' : 'add'](name);
      explainRules();
      await enginesChanged(); // S12: a reload that read api/models before the write must not keep its old state; this one reads fresh
      renderApply(); // locked: runs after the lock and draws the ⓘ and `want`
      setStatus(statusEl(), `Text rules ${want ? 'on' : 'off'} for ${label}.`, 'ok');
    } catch (err) {
      unexpected(err);
      const sw = $(`#norm-apply input[data-engine="${CSS.escape(name)}"]`);
      if (sw) sw.checked = !want;
      setStatus(statusEl(), `Couldn't change it for ${label}: ${err.message}`, 'error');
    }
  }, statusEl).catch(unexpected);
});

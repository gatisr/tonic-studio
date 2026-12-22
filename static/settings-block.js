import { esc } from './core.js';
import { engineLabel } from './engine.js';
import { powerRows, stateText } from './settings-power.js';

export const IDLE_MIN = 1, IDLE_MAX = 1440;
const MODES = [['pinned', 'Always (pinned)'], ['idle', 'Unload when idle'], ['on_demand', 'Only while working (on demand)']];

export function engineBlock(m) {
  const n = esc(m.engine);
  return `<fieldset class="set-engine" data-engine="${n}"><legend>${esc(engineLabel(m.engine))} <span class="set-state">${esc(stateText(m))}</span></legend><div class="grid" data-f="power">${powerRows(m)}</div>
    <div class="grid" data-f="memory"${m.enabled ? '' : ' hidden'}>
    <div class="field"><label for="set-mode-${n}">Keep the model in memory</label><select id="set-mode-${n}" data-f="mode">${MODES.map(([v, t]) => `<option value="${v}"${v === m.mode ? ' selected' : ''}>${t}</option>`).join('')}</select></div>
    <div class="field"><label for="set-idle-${n}">Unload after <input id="set-idle-${n}" data-f="idle" type="number" min="${IDLE_MIN}" max="${IDLE_MAX}" step="1" value="${m.idle_minutes}"> idle minutes</label></div>
    <div class="field"><label class="check"><input type="checkbox" id="set-rules-${n}" data-f="rules"${m.text_rules ? ' checked' : ''}> Apply text rules</label> <a data-key="rules-link" href="#normalizers">Edit the rules</a></div></div></fieldset>`;
}

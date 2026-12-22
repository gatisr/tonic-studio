import { $, unexpected, known, esc, patch, store } from './core.js';
import { config } from './status.js';
import { styles } from './voices.js';
import { engineLabel, engines, voiceKind } from './engine.js';

// ---------- about page ----------
const KIND_TEXT = { styles: 'ready-made voice styles, fast, with a speed control.', cloned: 'clones a voice from a short recording of it. Slower, no speed control.', builtin: 'built-in voices in many languages, fast, no speed or steps control.' };
const CLONES_TOO = ' It also clones a voice from a recording.';
export function fillAbout() {
  const base = new URL('.', location.href); // keeps a reverse-proxy sub-path
  const port = base.port || (base.protocol === 'https:' ? '443' : '80');
  $('#ha-url').value = base.href.replace(/\/$/, '');
  $('#ha-host').value = base.hostname;
  $('#ha-port').value = port;
  $('#ha-panel').textContent = base.href;
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(base.hostname);
  const warn = local
    ? `You opened Studio via ${base.hostname}, which Home Assistant can't reach from another device. Use this computer's network address instead, e.g. ${base.protocol}//192.168.1.20:${port}.`
    : base.pathname !== '/' ? 'Studio is opened through a proxy path. If Home Assistant can\'t connect, use the server\'s direct address and port (default 7788).' : '';
  $('#ha-warn').textContent = warn;
  $('#ha-warn').hidden = !warn;
  // A voice is built-in when it ships with its engine (voice.kind), a clone otherwise; a styles engine's voices are styles.
  const count = (k) => styles.filter((v) => voiceKind(v) === k).length;
  patch($('#about-engines'), engines.map((e) => `<li><strong>${esc(engineLabel(e.name))}</strong>: ${KIND_TEXT[e.voice_kind]}${e.cloning && e.voice_kind === 'builtin' ? CLONES_TOO : ''}</li>`).join(''));
  const engine = { ok: 'Ready', loading: 'Loading…', offline: 'Offline' }[config.engine_status] || 'Error';
  patch($('#about-facts'), [['Version', config.version && `v${config.version}`], ['Built', config.build_date],
    ['Engine', engine], ['Voices', styles.length && `${count('styles')} styles · ${count('cloned')} cloned · ${count('builtin')} built-in`], ['License', 'MIT']]
    .filter(([, v]) => v).map(([k, v]) => `<div><dt>${k}</dt><dd>${esc(v)}</dd></div>`).join(''));
  if (/^https?:\/\//.test(config.repository || '')) $('#about-repo').href = config.repository;
}
// Clipboard API needs HTTPS or localhost; plain-http LAN access falls back to execCommand.
$('[data-view="about"]').addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-copy]');
  if (!btn) return;
  const input = $(`#${btn.dataset.copy}`);
  let ok = false;
  try { if (navigator.clipboard) { await navigator.clipboard.writeText(input.value); ok = true; } } catch (e) { unexpected(known(e)); /* permission denied */ }
  if (!ok) { input.select(); ok = document.execCommand('copy'); }
  btn.textContent = ok ? 'Copied ✓' : 'Select & copy';
  $('#copy-status').textContent = ok ? `Copied ${input.value}` : 'Copy failed; the text is selected, press Ctrl+C.';
  clearTimeout(btn.timer);
  btn.timer = setTimeout(() => { btn.textContent = 'Copy'; }, 1800);
});

// ---------- version footer ----------
export function showAbout() {
  const repo = /^https?:\/\//.test(config.repository || '') && config.repository;
  patch($('#version'), [config.version && `v${esc(config.version)}`, config.build_date && esc(config.build_date),
    repo && `<a data-key="repo" href="${esc(repo)}" target="_blank" rel="noopener">GitHub</a>`].filter(Boolean).join(' · '));
}

// ---------- theme ----------
const root = document.documentElement;
const isDark = () => (root.dataset.theme ? root.dataset.theme === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches);
function themeLabel() {
  const label = `Switch to ${isDark() ? 'light' : 'dark'} mode`;
  $('#theme-btn').setAttribute('aria-label', label);
  $('#theme-btn').title = label;
}
$('#theme-btn').addEventListener('click', () => {
  root.dataset.theme = isDark() ? 'light' : 'dark';
  store.set('theme', root.dataset.theme);
  themeLabel();
});
themeLabel();
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', themeLabel); // system theme changed

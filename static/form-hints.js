import { $ } from './core.js';
import { defaultSteps, engine } from './engine.js';
import { throttleValue } from './form.js';

const STEPS_BALANCED = 1.5; // up to this many times the engine's default steps still counts as balanced
const SAME = 0.05; // within this of the default: "default conversion time"

// Collapsed "Quality & speed" still shows the current values; the hints say what each setting does.
export function advSummary() {
  const t = $('#throttle'), pause = throttleValue(t, $('#throttle-custom'));
  const mode = t.value !== 'custom' ? t.selectedOptions[0]?.text.replace(/ \(.*/, '') : Number.isNaN(pause) ? '' : `${pause} ms pause`;
  const steps = parseInt($('#steps').value, 10), speed = parseFloat($('#speed').value), kbps = parseInt($('#bitrate').value, 10);
  const parts = [!$('#steps').disabled && `${steps || '?'} steps`, engine.supports_speed && `${speed.toFixed(2)}×`, `${kbps} kbps`, mode].filter(Boolean);
  $('#adv-summary').textContent = `· ${parts.join(' · ')}`;
  // Conversion time grows linearly with steps (see README); "default" is this engine's own.
  const def = defaultSteps(), rel = steps / def;
  $('#steps-hint').textContent = steps && !$('#steps').disabled ? `${steps < def ? 'Faster, rougher sound' : rel <= STEPS_BALANCED ? 'Good balance of sound and speed' : 'Cleaner sound, slower'} · `
    + (Math.abs(rel - 1) < SAME ? `the default (${def}) conversion time` : `${rel.toFixed(1)}× the default (${def}) conversion time`) : '';
  $('#speed-hint').textContent = !engine.supports_speed ? '' : speed === 1 ? 'Natural pace. Faster speech also converts faster.'
    : `${speed < 1 ? 'Slower' : 'Faster'} than natural; audio is ${Math.round(Math.abs(1 / speed - 1) * 100)}% ${speed < 1 ? 'longer' : 'shorter'}.`;
  $('#bitrate-hint').textContent = `${{ 64: 'Smallest files, fine for speech', 96: 'Clear speech, moderate size', 128: 'Best quality, larger files' }[kbps] || ''} · ≈ ${Math.round(kbps * 0.45)} MB per hour of audio`;
  $('#throttle-hint').textContent = Number.isNaN(pause) ? 'Enter the pause after each part in ms (0–60000).' : pause === 0 ? 'Full speed. Uses the CPU nonstop; fans may spin up.'
    : `Rests ${(pause / 1000).toLocaleString()} s after each part: slower, but the computer stays ${pause >= 3000 ? 'cool and quiet' : 'cooler'}.`;
}
$('#advanced').addEventListener('input', advSummary);
$('#advanced').addEventListener('change', advSummary);

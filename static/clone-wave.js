import { RATE } from './clone-audio.js';

// Waveform canvas with a draggable trim selection (seconds).
const COLORS = { wave: '#818cf8', sel: 'rgb(129 140 248 / .25)' };

export function createWave(canvas, onChange) {
  let samples = new Float32Array(0), sel = [0, 0], anchor = null;
  const dur = () => samples.length / RATE;
  const toTime = (e) => {
    const r = canvas.getBoundingClientRect();
    return Math.min(dur(), Math.max(0, ((e.clientX - r.left) / r.width) * dur()));
  };
  function draw() {
    const g = canvas.getContext('2d'), { width: w, height: h } = canvas, step = Math.max(1, Math.floor(samples.length / w));
    g.clearRect(0, 0, w, h);
    g.fillStyle = COLORS.sel;
    if (dur()) g.fillRect((sel[0] / dur()) * w, 0, ((sel[1] - sel[0]) / dur()) * w, h);
    g.strokeStyle = COLORS.wave;
    g.beginPath();
    for (let x = 0; x < w && samples.length; x++) {
      let lo = 0, hi = 0;
      for (let i = x * step; i < Math.min(samples.length, (x + 1) * step); i++) { lo = Math.min(lo, samples[i]); hi = Math.max(hi, samples[i]); }
      g.moveTo(x, h / 2 - hi * (h / 2)); g.lineTo(x, h / 2 - lo * (h / 2) + 1);
    }
    g.stroke();
  }
  function setSel(a, b, emit = true) {
    sel = [Math.max(0, Math.min(a, b)), Math.min(dur(), Math.max(a, b))];
    draw();
    if (emit) onChange(sel);
  }
  canvas.addEventListener('pointerdown', (e) => { if (!samples.length) return; canvas.setPointerCapture(e.pointerId); anchor = toTime(e); setSel(anchor, anchor); });
  canvas.addEventListener('pointermove', (e) => { if (anchor !== null) setSel(anchor, toTime(e)); });
  canvas.addEventListener('pointerup', () => { anchor = null; });
  return {
    set(s, from, to) { samples = s; setSel(from, to); },
    setSel,
    duration: dur,
    slice: () => samples.slice(Math.round(sel[0] * RATE), Math.round(sel[1] * RATE)),
  };
}

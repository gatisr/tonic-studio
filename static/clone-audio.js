import { UserError, known, unexpected } from './core.js';
// Browser audio plumbing for voice cloning: decode + resample, WAV encode, record, play.
export const RATE = 24000; // what the server expects (mono)
export const MAX_S = 30; // reference length the server accepts
const WAV_HEADER = 44, BITS = 16, LEVEL_FFT = 256;
const BYTES_PER_SAMPLE = BITS / 8, PCM_MAX = 0x7fff, BYTE_MID = 128, FMT_CHUNK = 16, PCM_FORMAT = 1, CHANNELS = 1;
const RIFF_EXTRA = WAV_HEADER - 8; // RIFF size = file size minus the 8-byte RIFF preamble
// WAV header field offsets
const O = { riffSize: 4, wave: 8, fmtSize: 16, format: 20, channels: 22, rate: 24, byteRate: 28, blockAlign: 32, bits: 34, data: 36, dataSize: 40 };

// Anything the browser can decode -> mono Float32 at 24 kHz.
export async function decodeMono(arrayBuffer) {
  const ctx = new AudioContext();
  let buf;
  try { buf = await ctx.decodeAudioData(arrayBuffer); } catch (e) { throw known(e, 'The browser could not read that audio. Try a WAV or MP3 file.'); } finally { ctx.close(); }
  const off = new OfflineAudioContext(1, Math.max(1, Math.ceil(buf.duration * RATE)), RATE);
  const src = off.createBufferSource(); // a stereo source is downmixed by the 1-channel destination
  src.buffer = buf;
  src.connect(off.destination);
  src.start();
  return (await off.startRendering()).getChannelData(0);
}

export function encodeWav(samples) {
  const bytes = samples.length * BYTES_PER_SAMPLE;
  const view = new DataView(new ArrayBuffer(WAV_HEADER + bytes));
  const str = (o, s) => [...s].forEach((c, i) => view.setUint8(o + i, c.charCodeAt(0)));
  str(0, 'RIFF'); view.setUint32(O.riffSize, RIFF_EXTRA + bytes, true); str(O.wave, 'WAVEfmt ');
  view.setUint32(O.fmtSize, FMT_CHUNK, true); view.setUint16(O.format, PCM_FORMAT, true); view.setUint16(O.channels, CHANNELS, true);
  view.setUint32(O.rate, RATE, true); view.setUint32(O.byteRate, RATE * BYTES_PER_SAMPLE, true); view.setUint16(O.blockAlign, BYTES_PER_SAMPLE, true);
  view.setUint16(O.bits, BITS, true); str(O.data, 'data'); view.setUint32(O.dataSize, bytes, true);
  samples.forEach((x, i) => view.setInt16(WAV_HEADER + i * BYTES_PER_SAMPLE, Math.round(Math.max(-1, Math.min(1, x)) * PCM_MAX), true));
  return new Blob([view], { type: 'audio/wav' });
}

const NO_RECORDER = 'This browser cannot record audio here. Choose a file instead.';
// Records the microphone; `onLevel(0..1)` fires while recording. stop() resolves to the recording.
export async function startRecording(onLevel) {
  if (!navigator.mediaDevices?.getUserMedia) throw new UserError('This browser cannot record here (the microphone needs HTTPS or localhost).');
  let stream;
  try { stream = await navigator.mediaDevices.getUserMedia({ audio: true }); } catch (e) { throw known(e, 'The microphone is blocked, missing or in use by another app. Check it, or choose a file.'); }
  let rec, ctx, an;
  const parts = [], data = new Uint8Array(LEVEL_FFT);
  let ready = false;
  try {
    rec = new MediaRecorder(stream);
    ctx = new AudioContext();
    an = ctx.createAnalyser();
    an.fftSize = LEVEL_FFT;
    ctx.createMediaStreamSource(stream).connect(an);
    ready = true;
  } catch (e) { throw known(e, NO_RECORDER); } finally { if (!ready) { stream.getTracks().forEach((t) => t.stop()); ctx?.close().catch(unexpected); } }
  let raf;
  const tick = () => {
    an.getByteTimeDomainData(data);
    onLevel(Math.max(...data.map((v) => Math.abs(v - BYTE_MID))) / BYTE_MID);
    raf = requestAnimationFrame(tick);
  };
  rec.ondataavailable = (e) => parts.push(e.data);
  rec.start();
  tick();
  return {
    stop: () => new Promise((resolve) => {
      rec.onstop = () => {
        cancelAnimationFrame(raf);
        stream.getTracks().forEach((t) => t.stop());
        ctx.close();
        onLevel(0);
        resolve(new Blob(parts, { type: rec.mimeType }));
      };
      rec.stop();
    }),
  };
}

// One shared, visible player for reference and preview playback (so it can be stopped),
// shown after `place`, an element outside any re-rendered list.
const player = Object.assign(document.createElement('audio'), { controls: true, hidden: true, className: 'preview-audio' });
player.setAttribute('aria-label', 'Voice audio');
async function play(src, place) {
  if (player.src.startsWith('blob:')) URL.revokeObjectURL(player.src);
  document.getElementById('audio')?.pause(); // one voice at a time: the Documents player
  player.src = src;
  place.after(player); player.hidden = false;
  try { await player.play(); } catch (e) { if (e.name !== 'AbortError') throw known(e, 'The browser could not play this audio (blocked, or the file is gone).'); } // AbortError: another play replaced this one
}
export const stopPlayer = () => { player.pause(); player.hidden = true; }; // its place is going away (a list rebuild)
export const playBlob = (blob, place) => play(URL.createObjectURL(blob), place);
export const playUrl = play;

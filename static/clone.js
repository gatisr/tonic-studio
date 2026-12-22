import { $, api, unexpected, setStatus, locked, store, latest, applies, isNewer } from './core.js';
import { config, langName } from './status.js';
import { cloneWindow, cloningEngine, engineByName, engineLabel, fillLangs } from './engine.js';
import { explain } from './why.js';
import { decodeMono, encodeWav, startRecording, playBlob, MAX_S, RATE } from './clone-audio.js';
import { createWave } from './clone-wave.js';
import { hasClones, loadClones, tryVoice } from './clone-list.js';

// ---------- New voice: upload or record -> trim -> transcript -> save ----------
const BEST_MIN_S = 3, BEST_MAX_S = 10, TIMER_MS = 200, MS_PER_S = 1000, MS_PER_MIN = 60000, S_PER_MIN = 60;
const wave = createWave($('#cv-wave'), showSel);
let whisperOk = false, rec = null, timer = null, cloneEng = '', saving = false, picked = [0, 0], wanted = null; // wanted: the language the user picked, kept across engines
export const savingEngine = () => (saving ? cloneEng : ''); // the form is busy: it stays with this engine
const FIRST_CLONE = 'The first voice may install a one-time component of about 1 GB, which can take several minutes.';
const installedKey = (eng) => `cloned:${eng}`; // the server does not say whether the component is there: remember a saved voice
const firstDone = (eng) => hasClones(eng) || store.get(installedKey(eng));
const noText = () => engineByName(cloneEng)?.clone_needs_text === false; // e.g. VoXtream never reads the transcript

// The shared form serves one engine at a time: its languages, and whether it wants the transcript.
export function setCloneEngine(name) {
  if (saving) return;
  cloneEng = name;
  const off = noText(), who = engineLabel(name);
  for (const el of [$('#cv-text'), $('#cv-recognize'), $('label[for="cv-text"]')]) el.hidden = off;
  explain($('#cv-text'), off ? 'The transcript is not needed for this engine.' : '', `${who} does not need the transcript: its prompt text is never read.`);
  explain($('#cv-save'), off && !firstDone(name) ? FIRST_CLONE : '', `${FIRST_CLONE} Later voices are quick.`, $('#cv-save').parentElement);
  const lang = $('#cv-lang'), was = wanted ?? config.default_lang; // not lang.value: a substitute from another engine must not stick
  fillLangs(lang, was, engineByName(name) ?? cloningEngine());
  explain(lang, lang.value === was ? '' : `${langName(was)} is not available for ${who}; switched to ${langName(lang.value)}.`);
  const { min, max } = cloneWindow(name);
  $('#cv-hint').textContent = `Upload or record a clean reading of one voice, then choose the part to keep. ${BEST_MIN_S}–${BEST_MAX_S} s works best; ${who} needs at least ${min} s and uses the first ${max} s of it.`;
  if (hasAudio()) showSel(picked);
  refreshWhisper();
}

const hasAudio = () => wave.duration() > 0;
function showSel([a, b]) {
  picked = [a, b];
  $('#cv-start').value = a.toFixed(2);
  $('#cv-end').value = b.toFixed(2);
  const len = b - a, { min, max } = cloneWindow(cloneEng);
  const note = len < min ? ` (needs at least ${min} s)` : len > MAX_S ? ` (at most ${MAX_S} s)` : len > max ? ` (only the first ${max} s are used)` : len > BEST_MAX_S ? ` (${BEST_MIN_S}–${BEST_MAX_S} s is best)` : '';
  $('#cv-len').textContent = `${len.toFixed(1)} s selected${note}`;
  buttons();
}
function buttons() {
  const have = hasAudio();
  $('#cv-play').disabled = !have;
  $('#cv-save').disabled = !have; // while saving the form is locked and the submit handler refuses a second one
  $('#cv-recognize').disabled = !have || !whisperOk || saving;
}

async function loadAudio(blob) {
  const st = $('#cv-status');
  setStatus(st, 'Reading the audio…');
  try {
    wave.set(await decodeMono(await blob.arrayBuffer()), 0, BEST_MAX_S);
    setStatus(st, 'Drag over the waveform (or use Start and End) to choose the part to keep.');
  } catch (err) { unexpected(err); setStatus(st, err.message, 'error'); }
}
$('#cv-lang').addEventListener('change', () => { wanted = $('#cv-lang').value; explain($('#cv-lang'), ''); });
$('#cv-file').addEventListener('change', (e) => { if (e.target.files[0]) loadAudio(e.target.files[0]); });
for (const id of ['#cv-start', '#cv-end']) $(id).addEventListener('change', () => wave.setSel(+$('#cv-start').value, +$('#cv-end').value));
$('#cv-play').addEventListener('click', async () => {
  try { await playBlob(encodeWav(wave.slice()), $('#cv-play').parentElement); } catch (err) { unexpected(err); setStatus($('#cv-status'), err.message, 'error'); }
});

const mmss = (ms) => `${Math.floor(ms / MS_PER_MIN)}:${String(Math.floor(ms / MS_PER_S) % S_PER_MIN).padStart(2, '0')}`;
$('#cv-rec').addEventListener('click', async (e) => {
  const btn = e.currentTarget, st = $('#cv-status');
  if (rec) return stop();
  try { rec = await locked([btn], () => startRecording((v) => { $('#cv-level').value = v; })); } catch (err) { unexpected(err); return setStatus(st, `Can't record: ${err.message}`, 'error'); } // locked: a second click while the microphone prompt is open would start a second recording
  const t0 = Date.now();
  btn.textContent = '■ Stop';
  timer = setInterval(() => { $('#cv-time').textContent = mmss(Date.now() - t0); if (Date.now() - t0 >= cloneWindow(cloneEng).max * MS_PER_S) stop(); }, TIMER_MS);
  setStatus(st, 'Recording… speak clearly, then press Stop.');
  async function stop() {
    clearInterval(timer);
    const r = rec; rec = null;
    btn.textContent = '● Record';
    await loadAudio(await r.stop());
  }
});

// Whisper: the button works only when a server is set up and answers.
export async function refreshWhisper() {
  let s = null, down = '';
  const mine = latest('whisper');
  try { s = await api('api/transcribe/status'); if (!applies('whisper', mine)) return; } catch (err) { unexpected(err); if (!isNewer('whisper', mine)) return; down = err.message; /* shown below; a failure never advances `applied` */ }
  whisperOk = !!(s?.configured && s.reachable);
  const why = down ? `The server could not be asked (${down}).` : !s || !s.configured ? 'Speech recognition is off.' : `Whisper is not reachable (${s.detail}).`;
  explain($('#cv-recognize'), whisperOk || noText() ? '' : `${why} You can type the text yourself.`,
    'Recognize needs a Whisper server (Settings). The text can always be typed or edited by hand.', $('#cv-text').closest('.field'), ['#settings', 'Set it up in Settings']);
  buttons();
}
$('#cv-recognize').addEventListener('click', async (e) => {
  const btn = e.currentTarget, st = $('#cv-status'), form = new FormData();
  form.append('audio', encodeWav(wave.slice()), 'ref.wav');
  form.append('language', $('#cv-lang').value);
  setStatus(st, 'Recognizing…');
  try {
    const { text } = await locked([btn, $('#cv-text')], () => api('api/transcribe', { method: 'POST', form }));
    $('#cv-text').value = text;
    setStatus(st, 'Recognized. Check the text and fix it if needed.', 'ok');
  }
  catch (err) { unexpected(err); setStatus(st, `Could not recognize: ${err.message}`, 'error'); }
  buttons();
});

$('#clone-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  if (saving) return;
  const st = $('#cv-status'), name = $('#cv-name').value.trim(), len = wave.slice().length / RATE, { min } = cloneWindow(cloneEng);
  $('#cv-try').hidden = true;
  if (!name) { $('#cv-name').focus(); return setStatus(st, 'Give the voice a name.', 'error'); }
  if (len < min || len > MAX_S) return setStatus(st, `The selection is ${len.toFixed(1)} s; it must be ${min}–${MAX_S} s.`, 'error');
  const form = new FormData();
  form.append('audio', encodeWav(wave.slice()), 'ref.wav');
  form.append('name', name);
  form.append('language', $('#cv-lang').value);
  form.append('engine', cloneEng);
  form.append('ref_text', $('#cv-text').value.trim()); // empty is fine for an engine that does not read it
  saving = true;
  buttons();
  const first = noText() && !firstDone(cloneEng), t0 = Date.now(), busy = $('#clone-fields');
  const working = () => setStatus(st, `${first ? 'Installing the component (about 1 GB, one time) and analysing the voice' : 'Saving… the voice is analysed'}… ${mmss(Date.now() - t0)} elapsed. Keep this page open.`);
  working();
  const tick = setInterval(working, MS_PER_S);
  try {
    let saved;
    await locked(busy, async () => { // save and reload run locked
      try {
        const v = await api('api/voices', { method: 'POST', form }); // no client timeout: the first VoXtream voice takes minutes
        clearInterval(tick);
        store.set(installedKey(cloneEng), '1');
        saving = false; // the form may follow its engine again (setCloneEngine below)
        saved = v.name;
        $('#cv-try').hidden = false;
        $('#cv-try').onclick = () => tryVoice(v, st);
        await loadClones();
        setCloneEngine(cloneEng); // the one-time note is gone
      } finally { clearInterval(tick); saving = false; buttons(); }
    }, st);
    setStatus(st, `Saved “${saved}”.`, 'ok'); // after the unlock, so it is announced
  } catch (err) { unexpected(err); setStatus(st, err.message, 'error'); }
});

export function enterClone() {
  if (!cloningEngine()) return; // the section is then one line saying so
  setCloneEngine(cloneEng || cloningEngine().name);
  buttons();
}

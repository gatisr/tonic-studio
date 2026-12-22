const sineWav = require('./wav');

// A cloned voice made through the API (the mock cloning engine has none to start with).
exports.createVoice = async (request, name, language = 'lv', engine = undefined) => {
  const res = await request.post('/api/voices', {
    multipart: { audio: { name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) }, name, language, ref_text: 'Labdien.', ...(engine && { engine }) },
  });
  if (!res.ok()) throw new Error(`could not create the voice: ${res.status()} ${await res.text()}`);
  return (await res.json()).id;
};
exports.deleteVoice = (request, id) => request.delete(`/api/voices/${id}`);
// The status chip shows "real time" only after an engine has synthesized: make each of these voices speak once.
exports.warmUp = async (request, ...voices) => {
  for (const voice of voices) {
    const res = await request.post('/v1/tts', { data: { text: 'Hello.', voice, lang: 'en' } });
    if (!res.ok()) throw new Error(`could not synthesize with ${voice}: ${res.status()}`);
  }
};
// Call once per spec file. Routes that await route.fetch() must not outlive their test ('Response has been disposed'),
// and a test fails on any uncaught page error or console.error (a test that provokes one on purpose reads it with page.on first).
const NET_LOG = 'Failed to load resource';
exports.settle = (test) => {
  const errors = new WeakMap();
  test.beforeEach(async ({ page }) => {
    const list = [];
    errors.set(page, list);
    page.on('pageerror', (e) => list.push(`pageerror: ${e.message}`));
    // the browser logs every 4xx/5xx a test provokes on purpose ('Failed to load resource'): the UI's reaction to those is what tests assert
    page.on('console', (m) => m.type() === 'error' && !m.text().startsWith(NET_LOG) && list.push(`console.error: ${m.text()}`));
  });
  test.afterEach(async ({ page }) => {
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    if (errors.get(page).length) throw new Error(errors.get(page).join('\n'));
  });
};
// A free TCP port for a server a test starts itself (the suite's fixed ports belong to the configured servers).
exports.freePort = () => new Promise((resolve, reject) => {
  const s = require('net').createServer().once('error', reject).listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});
// A mock_server of its own on a free port for `fn(port)`; it is stopped and its data dir ($TMPDIR/tonic-e2e-<port>, one per port) removed afterwards.
exports.withMock = async (fn) => {
  const { spawn } = require('child_process'), path = require('path'), fs = require('fs'), os = require('os');
  const UP_MS = 15000, POLL_MS = 100, port = await exports.freePort(), dir = path.join(os.tmpdir(), `tonic-e2e-${port}`);
  const srv = spawn(path.join(__dirname, '..', 'target', 'debug', 'examples', 'mock_server'), ['--styles', '--port', String(port)], { stdio: 'ignore' });
  try {
    for (let t = 0; t < UP_MS; t += POLL_MS) { if (await fetch(`http://127.0.0.1:${port}/api/engines`).then((r) => r.ok, () => false)) break; await new Promise((r) => setTimeout(r, POLL_MS)); }
    return await fn(port, dir);
  } finally { srv.kill(); fs.rmSync(dir, { recursive: true, force: true }); }
};

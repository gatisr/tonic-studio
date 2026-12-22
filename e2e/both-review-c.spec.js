const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const sineWav = require('./wav');
const { createVoice, deleteVoice, freePort } = require('./helpers');

// Review cycle 10, findings c1-c4 and the nits. Each test puts back what it made.
const SLOW_SAVE_MS = 3000;
const openClone = async (page, eng) => { await page.goto('/#voices'); await page.locator(`#vsec-${eng}`).getByText('New voice from a recording').click(); };

test('c1: the Record toggle is named by its own text, so Stop is announced', async ({ page }) => {
  await openClone(page, 'mock-cloned');
  await expect(page.getByRole('button', { name: '● Record', exact: true })).toBeVisible();
  await page.locator('#cv-rec').click();
  await expect(page.getByRole('button', { name: '■ Stop', exact: true })).toBeVisible();
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-time')).toHaveAttribute('aria-live', 'off');
  await expect(page.locator('#cv-len')).not.toHaveAttribute('aria-live', /./);
});

test('c2: a VoXtream-like clone counts as cloned, not built-in', async ({ page, request }) => {
  const id = await createVoice(request, 'Count Cy', 'en', 'mock-fixed');
  try {
    await page.goto('/#about');
    await expect(page.locator('#about-facts')).toContainText('1 cloned');
  } finally { await deleteVoice(request, id); }
});

test('c3: leaving Voices and returning while a clone saves keeps the form, its progress and the section open', async ({ page, request }) => {
  await openClone(page, 'mock-fixed');
  await page.route('**/api/voices', async (route) => { if (route.request().method() === 'POST') await new Promise((r) => setTimeout(r, SLOW_SAVE_MS)); await route.continue(); });
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-len')).toContainText('4.0 s selected');
  await page.locator('#cv-name').fill('Nav Sam');
  await page.locator('#cv-save').click();
  await page.evaluate(() => { location.hash = '#about'; });
  await page.evaluate(() => { location.hash = '#voices'; });
  await expect(page.locator('#vsec-mock-fixed #clone-form')).toBeVisible();
  await expect(page.locator('#cv-status')).toContainText('elapsed');
  await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click();
  await expect(page.locator('#vsec-mock-fixed #clone-form')).toBeVisible(); // still busy: it does not move
  await expect(page.locator('#cv-status')).toContainText('Saved “Nav Sam”', { timeout: SLOW_SAVE_MS * 3 });
  const v = (await (await request.get('/api/voices')).json()).find((x) => x.name === 'Nav Sam');
  await deleteVoice(request, v.id);
});

test('c4: an engine whose text rules cannot be switched off says why beside its disabled box', async ({ page }) => {
  await page.route('**/api/engines', async (route) => {
    const list = await (await route.fetch()).json();
    await route.fulfill({ json: list.map((e) => (e.name === 'mock' ? { ...e, rules_optional: false } : e)) });
  });
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-apply input[data-engine="mock"]')).toBeDisabled();
  await expect(page.locator('#norm-apply .info')).toHaveAttribute('aria-label', /always applies the text rules/);
});

test('nit: the one-time component note does not return after the voices are deleted', async ({ page }) => {
  await openClone(page, 'mock-fixed');
  await expect(page.locator('#cv-save-why')).toContainText('may install');
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-len')).toContainText('4.0 s selected');
  await page.locator('#cv-name').fill('Once Ola');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('Saved “Once Ola”');
  await page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Once Ola' }).getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-fixed .clone-list')).toContainText('No cloned voices yet');
  await expect(page.locator('#cv-save-why')).toBeHidden();
});

test('nit: starting one audio element pauses the others', async ({ page }) => {
  await page.goto('/');
  const paused = await page.evaluate(async (b64) => {
    const mk = () => Object.assign(new Audio(`data:audio/wav;base64,${b64}`), { loop: true });
    const [a, b] = [mk(), mk()];
    document.body.append(a, b);
    await a.play(); await b.play();
    return a.paused;
  }, sineWav(2).toString('base64'));
  expect(paused).toBe(true);
});

// Review cycle 11.
test('c11-c1: a case-only match offers Replace for the existing exact name', async ({ page, request }) => {
  await page.goto('/#voices');
  await page.locator('#vsec-mock').getByText('Mix a style').click();
  const name = page.locator('#mix-name');
  try {
    await name.fill('CaseMix');
    await page.getByRole('button', { name: 'Save style' }).click();
    await expect(page.locator('#mix-status')).toContainText('Saved');
    await name.fill('casemix');
    await page.getByRole('button', { name: 'Save style' }).click();
    await expect(page.locator('#mix-status')).toContainText('“CaseMix” already exists');
    const post = page.waitForRequest((r) => r.url().endsWith('/v1/styles/mix'));
    await page.locator('#mix-replace').click();
    expect((await post).postDataJSON()).toMatchObject({ name: 'CaseMix', overwrite: true });
    await expect(page.locator('#mix-status')).toContainText('Saved “CaseMix”');
  } finally { await request.delete('/api/voices/CaseMix'); }
});

test('c11-c2: opening #voices directly waits for the config: the clone language is the default', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_lang: 'x005' } });
  try {
    await page.route('**/api/config', async (route) => { await new Promise((r) => setTimeout(r, SLOW_SAVE_MS / 3)); await route.continue(); });
    await openClone(page, 'mock-cloned');
    await expect(page.locator('#cv-lang')).toHaveValue('x005');
  } finally { await request.patch('/api/settings', { data: { default_lang: '' } }); }
});

test('c11-c-nits: an empty idle field is not a change', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toBeAttached();
  const was = await page.locator('#set-mode-mock').inputValue();
  await page.locator('#set-mode-mock').selectOption('idle');
  await page.locator('#set-idle-mock').fill('');
  const patch = page.waitForRequest((r) => r.method() === 'PATCH' && r.url().endsWith('/api/models/mock'));
  await page.locator('#set-save').click();
  expect(await (await patch).postDataJSON()).not.toHaveProperty('idle_minutes');
  expect((await request.patch('/api/models/mock', { data: { mode: was } })).ok()).toBe(true); // put back what the test changed
});

// Review cycle 12.
test('c12-c2: a cloned voice of an engine with built-in voices is described as cloned; About says such an engine clones', async ({ page, request }) => {
  const id = await createVoice(request, 'Hint Clone', 'en', 'mock-fixed');
  try {
    await page.goto('/');
    await page.locator('#voice').selectOption({ label: 'Hint Clone · Mock-fixed' });
    await expect(page.locator('#voice-hint')).toContainText('cloned voice');
    await expect(page.locator('#voice-hint')).not.toContainText('built-in');
    await page.goto('/#about');
    await expect(page.locator('#about-engines li', { hasText: 'Mock-fixed' })).toContainText('also clones a voice');
  } finally { await deleteVoice(request, id); }
});

test('c12-c-nits: a list rebuild stops the shared player; the status bar and clone form markup is valid', async ({ page, request }) => {
  const id = await createVoice(request, 'Player Clone');
  try {
    await page.addInitScript(() => { window.played = []; const play = HTMLMediaElement.prototype.play; HTMLMediaElement.prototype.play = function () { this.loop = true; window.played.push(this); return play.call(this); }; }); // a detached player cannot be queried
    await page.goto('/#voices');
    await page.locator('.clone-list button', { hasText: 'Try Player Clone' }).first().click({ timeout: 5000 });
    const player = page.locator('audio[aria-label="Voice audio"]');
    await expect(player).toBeVisible();
    await page.evaluate(() => { location.hash = '#about'; });
    await page.evaluate(() => { location.hash = '#voices'; });
    await expect.poll(() => page.evaluate(() => window.played.every((a) => a.paused))).toBe(true);
    await expect(page.locator('#clone-fields > legend')).toHaveCount(1);
    expect(await page.locator('span:has(> details), span:has(.sb-engine)').count()).toBe(0);
  } finally { await deleteVoice(request, id); }
});

test('c11-c3: a second mock_server on a busy port leaves the first one\'s data alone', async () => {
  const PORT = await freePort(), UP_MS = 15000, bin = path.join(__dirname, '..', 'target', 'debug', 'examples', 'mock_server');
  const marker = path.join(os.tmpdir(), `tonic-e2e-${PORT}`, 'marker');
  const first = spawn(bin, ['--styles', '--port', String(PORT)], { stdio: 'ignore' });
  let second;
  try {
    await expect.poll(() => fetch(`http://127.0.0.1:${PORT}/api/engines`).then((r) => r.ok, () => false), { timeout: UP_MS }).toBe(true);
    fs.writeFileSync(marker, 'x');
    second = spawn(bin, ['--styles', '--port', String(PORT)], { stdio: 'ignore' });
    await new Promise((r) => second.on('exit', r));
    expect(fs.existsSync(marker)).toBe(true);
  } finally { first.kill(); second?.kill(); fs.rmSync(path.dirname(marker), { recursive: true, force: true }); } // the mock keeps one data dir per port
});

// Review cycle 16.
const failWith = (page, proto, method, name) => page.addInitScript(([p, m, n]) => {
  window[p].prototype[m] = () => Promise.reject(Object.assign(new TypeError('x'), n ? { name: n } : {}));
}, [proto, method, name]);

test('c16-c1: a failing recognizer status check says the server is unreachable, not that recognition is off', async ({ page }) => {
  await page.route('**/api/transcribe/status', (route) => route.fulfill({ status: 500, contentType: 'application/json', body: '{"error":{"message":"boom"}}' }));
  await openClone(page, 'mock-cloned');
  await expect(page.locator('#cv-recognize')).toBeDisabled();
  await expect(page.locator('body')).toContainText('could not be asked (boom)');
  await expect(page.locator('body')).not.toContainText('Speech recognition is off');
});

test('c16-c2: a busy microphone (NotReadableError) is shown to the user, not logged as a bug', async ({ page }) => {
  await page.addInitScript(() => { navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException('busy', 'NotReadableError')); });
  await openClone(page, 'mock-cloned');
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-status')).toContainText('in use by another app');
});

test('c16-c3: a connection that drops while the body is read says the server is unreachable', async ({ page }) => {
  await page.route('**/api/preview', (route) => route.fulfill({ body: sineWav(1), contentType: 'audio/wav' }));
  await failWith(page, 'Response', 'blob');
  await page.goto('/');
  await page.locator('#preview-btn').click();
  await expect(page.locator('#form-status')).toContainText("Preview failed: Can't reach the server");
});

test('c16-nits: the state glyph is hidden from screen readers', async ({ page }) => {
  await page.goto('/#voices');
  await expect(page.locator('.vsec header .badge [aria-hidden="true"]').first()).toBeVisible();
});

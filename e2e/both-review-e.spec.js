const { test, expect } = require('@playwright/test');
require('./helpers').settle(test); // any console.error or page error fails the test: expected user input must never reach the console
const { createVoice } = require('./helpers');

// Review cycle 15: expected bad input / environment is checked or shown to the user; it is not logged as a programming error.
const openClone = async (page) => { await page.goto('/#voices'); await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click(); };

test('c1: a non-audio file in the clone form says so', async ({ page }) => {
  await openClone(page);
  await page.locator('#cv-file').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('hello world, not audio') });
  await expect(page.locator('#cv-status')).toContainText('could not read');
});

test('c1: a non-audio replacement file in a voice edit says so', async ({ page, request }) => {
  const id = await createVoice(request, 'Edit Ed');
  try {
    await page.goto('/#voices');
    const row = page.locator('.clone-list li', { hasText: 'Edit Ed' });
    await row.locator('[data-cv="edit"]').click();
    await page.locator('#ce-audio').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('not audio at all') });
    await page.getByRole('button', { name: 'Save' }).click();
    await expect(page.locator('[data-clone-status]').filter({ hasText: 'could not read' })).toBeVisible();
  } finally { await request.delete(`/api/voices/${id}`); }
});

test('c1: a denied microphone is explained', async ({ page }) => {
  await page.addInitScript(() => { navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException('denied', 'NotAllowedError')); });
  await openClone(page);
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-status')).toContainText('microphone');
  await expect(page.locator('#cv-rec')).toBeEnabled();
});

test('c1: no microphone API at all (plain http) is explained', async ({ page }) => {
  await page.addInitScript(() => { Object.defineProperty(navigator, 'mediaDevices', { value: undefined }); });
  await openClone(page);
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-status')).toContainText('cannot record');
});

test('c1: a rules import of an odd shape is refused with the format hint and keeps the draft', async ({ page }) => {
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-lists')).not.toBeEmpty();
  await page.waitForLoadState('networkidle'); // the rules are loaded and drawn
  const before = await page.locator('#norm-lists').innerHTML();
  await page.locator('#norm-file').setInputFiles({ name: 'r.json', mimeType: 'application/json', buffer: Buffer.from('{"en": {"replace": 5, "regex": 7}}') });
  await expect(page.locator('#norm-status')).toContainText("Couldn't import r.json");
  expect(await page.locator('#norm-lists').innerHTML()).toBe(before);
});

test('c1: Copy without the Clipboard API still answers', async ({ page }) => {
  await page.addInitScript(() => { Object.defineProperty(navigator, 'clipboard', { value: undefined }); });
  await page.goto('/#about');
  await page.locator('[data-copy]').first().click();
  await expect(page.locator('#copy-status')).toHaveText(/Copied|Copy failed/);
});

test('c1: a malformed escape in a logged path does not break Activity', async ({ page, request }) => {
  await request.delete('/api/voices/%E0%A4%A');
  await page.goto('/#activity');
  await expect(page.locator('#activity-list')).toContainText('%E0%A4%A');
});

test('c1: storage that throws SecurityError is tolerated', async ({ page }) => {
  await page.addInitScript(() => { Storage.prototype.getItem = () => { throw new DOMException('no', 'SecurityError'); }; Storage.prototype.setItem = () => { throw new DOMException('no', 'QuotaExceededError'); }; });
  await page.goto('/#about');
  await expect(page.locator('#about-facts')).not.toBeEmpty();
});

test('c2: playing the reference of a voice deleted elsewhere says so', async ({ page, request }) => {
  const id = await createVoice(request, 'Gone');
  await page.goto('/#voices');
  const row = page.locator('.clone-list li', { hasText: 'Gone' });
  await expect(row).toBeVisible();
  await page.waitForLoadState('networkidle'); // the boot reloader's second voice load must land before the delete, or it rightly removes the row first
  await request.delete(`/api/voices/${id}`);
  await row.getByRole('button', { name: /Reference/ }).click();
  await expect(page.locator('[data-clone-status]').filter({ hasText: 'could not play' })).toBeVisible();
});

test('c3: a malformed api() call is a programming error, not "can\'t reach the server"', async ({ page }) => {
  await page.goto('/');
  const r = await page.evaluate(async () => {
    const { api, ApiError } = await import('/core.js');
    try { await api('api/config', { json: {} }); return 'no error'; } catch (e) { return `${e.name} ${e instanceof ApiError}`; }
  });
  expect(r).toBe('TypeError false');
  await page.route('**/api/config', (route) => route.abort());
  const off = await page.evaluate(async () => {
    const { api } = await import('/core.js');
    try { await api('api/config'); } catch (e) { return e.message; }
  });
  expect(off).toContain("Can't reach the server");
});

test('c-nit: idle minutes must be a whole number', async ({ page }) => {
  await page.goto('/#settings');
  await page.locator('#set-mode-mock-cloned').selectOption('idle');
  await page.locator('#set-idle-mock-cloned').fill('1.9');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toContainText('whole number');
});

// Review cycle 17: a boot load that fails shows a visible message, keeps retrying until it succeeds, and the pill never says "ready" meanwhile.
const failOnce = async (page, glob, status = 500, body = { error: { message: 'boom' } }) => {
  let left = 1;
  await page.route(glob, (route) => (left-- > 0 && route.request().method() === 'GET' ? route.fulfill({ status, json: body }) : route.fallback()));
};
const RETRY_WAIT = 15000; // the page retries every 5 s

test('c17: engines that fail at boot are announced, retried, and the Voices page fills in', async ({ page }) => {
  await failOnce(page, '**/api/engines');
  await page.goto('/#voices');
  await expect(page.locator('#load-banner')).toContainText('speech engines');
  await expect(page.locator('#engine')).not.toHaveText('Server ready');
  await expect(page.locator('#vsec-mock-cloned')).toBeVisible({ timeout: RETRY_WAIT });
  await expect(page.locator('#load-banner')).toBeHidden();
  await expect(page.locator('#engine')).toHaveText('Server ready');
});

test('c17: voices that fail at boot are announced and retried until the list appears', async ({ page }) => {
  await failOnce(page, '**/v1/styles');
  await page.goto('/');
  await expect(page.locator('#load-banner')).toContainText('voices');
  await expect(page.locator('#voice option').first()).toBeAttached({ timeout: RETRY_WAIT });
  await expect(page.locator('#load-banner')).toBeHidden();
});

test('c17: a JSON null error body shows the status, not "offline"', async ({ page }) => {
  await failOnce(page, '**/api/settings', 500, null);
  await page.goto('/');
  await expect(page.locator('#load-banner')).toContainText('500');
});

test('c17: unreadable JSON in a 200 is a server fault message', async ({ page }) => {
  let left = 1;
  await page.route('**/api/settings', (route) => (left-- > 0 ? route.fulfill({ status: 200, contentType: 'application/json', body: '{' }) : route.fallback()));
  await page.goto('/');
  await expect(page.locator('#load-banner')).toContainText('cannot read');
});

test('c17: a browser without MediaRecorder support is explained, not logged', async ({ page }) => {
  await page.addInitScript(() => { window.MediaRecorder = class { constructor() { throw new DOMException('no', 'NotSupportedError'); } }; });
  await openClone(page);
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-status')).toContainText('cannot record');
});

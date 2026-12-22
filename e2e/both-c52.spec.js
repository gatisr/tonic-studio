// Cycle 52 (S13): every request-sending user action runs inside locked(): the scope is inert + aria-busy (never `disabled`), focus is never lost to body.
const { test, expect } = require('@playwright/test');
const sineWav = require('./wav');
const { deleteVoice } = require('./helpers');
require('./helpers').settle(test);

const T = { timeout: 20_000 };
const LONG = { timeout: 30_000 };
const job = async (request, text, throttle = 0) => (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: throttle } })).json()).id;
const status = async (request, id) => (await (await request.get(`/api/jobs/${id}`)).json()).status;
const SLOW = Array.from({ length: 40 }, (_, i) => `Sentence number ${i} is here.`).join(' ');
const MS = (n) => new Promise((r) => setTimeout(r, n));
// One handler per URL; `hold.gate` (a promise) holds the matching request until the test resolves it; `hold.fail` answers it with a 500.
const holdOn = async (page, glob, method) => {
  const hold = { gate: null, fail: false, n: 0 };
  await page.route(glob, async (r) => {
    if (r.request().method() !== method) return r.fallback();
    hold.n++;
    if (hold.gate) await hold.gate;
    return hold.fail ? r.fulfill({ status: 500, json: { error: { message: 'held failure' } } }) : r.fallback();
  });
  hold.arm = () => { let open; hold.gate = new Promise((x) => { open = x; }); hold.release = () => { hold.gate = null; open(); }; };
  return hold;
};
const busy = (loc) => loc.evaluate((e) => !!e.closest('[inert]') && !!e.closest('[aria-busy="true"]'));
const where = (page) => page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'body' : `${a.closest('.job')?.dataset.id ?? ''}#${a.id}${a.dataset.action ? ` ${a.dataset.action}` : ''}`; });
const notBody = async (page) => expect.poll(() => where(page), T).not.toBe('body');
const open = (page, sec) => page.locator(`#vsec-${sec} summary`, { hasText: 'New voice from a recording' }).click();

test('u1a Pause from the keyboard: the card controls are locked, not disabled; focus lands on Resume', async ({ page, request }) => {
  const id = await job(request, SLOW, 1500);
  try {
    await expect.poll(() => status(request, id), LONG).toBe('running');
    await page.goto('/#documents'); await page.waitForLoadState('networkidle');
    const hold = await holdOn(page, '**/api/jobs/*/pause', 'POST');
    hold.arm();
    const card = page.locator(`#jobs [data-id="${id}"]`);
    await card.locator('[data-action="pause"]').focus(); await page.keyboard.press('Enter');
    await expect.poll(() => busy(card.locator('.controls')), T).toBe(true);
    expect(await card.locator('.controls button:disabled').count()).toBe(0);
    hold.release();
    await expect(card.locator('[data-action="resume"]')).toHaveCount(1, T);
    await expect.poll(() => where(page), T).toBe(`${id}# resume`);
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('u1b a failed DELETE: controls locked meanwhile, focus on a card control afterwards', async ({ page, request }) => {
  const id = await job(request, 'One. Short text.');
  try {
    await expect.poll(() => status(request, id), LONG).toBe('completed');
    await page.goto('/#documents'); await page.waitForLoadState('networkidle');
    const hold = await holdOn(page, '**/api/jobs/*', 'DELETE');
    hold.arm(); hold.fail = true;
    const card = page.locator(`#jobs [data-id="${id}"]`);
    await card.locator('[data-action="delete"]').focus(); await page.keyboard.press('Enter');
    await card.locator('[data-action="delete-all"]').focus(); await page.keyboard.press('Enter');
    await expect.poll(() => busy(card.locator('.controls')), T).toBe(true);
    expect(await card.locator('.controls button:disabled').count()).toBe(0);
    hold.release();
    await expect(card.locator('.act-error')).toContainText('held failure', T);
    await expect.poll(async () => (await where(page)).startsWith(id), T).toBe(true);
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('u1c Preview: only the button is locked (not disabled); focus stays on it', async ({ page }) => {
  await page.goto('/#documents'); await page.waitForLoadState('networkidle');
  const hold = await holdOn(page, '**/api/preview', 'POST');
  hold.arm();
  await page.locator('#voice').selectOption('M1');
  await page.locator('#preview-btn').focus(); await page.keyboard.press('Enter');
  await expect(page.locator('#preview-btn')).toHaveText('Synthesizing…', T);
  await expect.poll(() => busy(page.locator('#preview-btn')), T).toBe(true);
  expect(await page.locator('#preview-btn').isDisabled()).toBe(false);
  expect(await busy(page.locator('#text'))).toBe(false);
  hold.release();
  await expect(page.locator('#preview-btn')).toHaveText('Preview', T);
  await expect.poll(() => where(page), T).toBe('#preview-btn');
});

test('u1d Create: the whole form is locked while uploading, then cleared; focus back on the button', async ({ page, request }) => {
  await page.goto('/#documents'); await page.waitForLoadState('networkidle');
  const hold = await holdOn(page, '**/api/jobs', 'POST');
  hold.arm();
  await page.locator('#voice').selectOption('M1');
  await page.locator('#text').fill('Hello there. A short text.');
  await page.locator('#submit-btn').focus(); await page.keyboard.press('Enter');
  await expect.poll(() => busy(page.locator('#text')), T).toBe(true);
  expect(await page.locator('#submit-btn').isDisabled()).toBe(false);
  hold.release();
  await expect(page.locator('#form-status')).toContainText('Queued', T);
  await expect(page.locator('#text')).toHaveValue('');
  await expect.poll(() => where(page), T).toBe('#submit-btn');
  for (const j of (await (await request.get('/api/jobs')).json()).jobs) await request.delete(`/api/jobs/${j.id}`);
});

test('u1e picking a file: the form is locked while it is parsed', async ({ page }) => {
  await page.goto('/#documents'); await page.waitForLoadState('networkidle');
  const hold = await holdOn(page, '**/api/parse', 'POST');
  hold.arm();
  await page.locator('#tab-file').click();
  await page.locator('#file').setInputFiles({ name: 'a.txt', mimeType: 'text/plain', buffer: Buffer.from('Hello there. A short text.') });
  await expect.poll(() => busy(page.locator('#title')), T).toBe(true);
  hold.release();
  await expect(page.locator('#file-info')).toContainText('chapters', T);
  await expect.poll(() => busy(page.locator('#title')), T).toBe(false);
});

test('u1f New voice Save: success and failure keep the focus on Save; the form is not disabled', async ({ page, request }) => {
  await page.goto('/#voices');
  await open(page, 'mock-cloned');
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-len')).toContainText('4.0 s selected', T);
  await page.waitForLoadState('networkidle');
  const hold = await holdOn(page, '**/api/voices', 'POST'), name = `kb${Date.now() % 100_000}`;
  hold.arm();
  await page.locator('#cv-name').fill(name);
  await page.locator('#cv-text').fill('Hello there.');
  await page.locator('#cv-save').focus(); await page.keyboard.press('Enter');
  await expect.poll(() => busy(page.locator('#cv-name')), T).toBe(true);
  expect(await page.locator('#clone-fields').isDisabled()).toBe(false);
  hold.release();
  await expect(page.locator('#cv-status')).toContainText('Saved', T);
  await expect.poll(() => where(page), T).toBe('#cv-save');
  hold.arm(); hold.fail = true;
  await page.locator('#cv-name').fill(`${name}b`);
  await page.locator('#cv-save').focus(); await page.keyboard.press('Enter');
  await expect.poll(() => busy(page.locator('#cv-name')), T).toBe(true);
  hold.release();
  await expect(page.locator('#cv-status')).toContainText('held failure', T);
  await expect.poll(() => where(page), T).toBe('#cv-save');
  for (const v of await (await request.get('/api/voices')).json()) if (String(v.name).startsWith(name)) await deleteVoice(request, v.id);
});

test('u1g Record from the keyboard: Space stops the recording after it started', async ({ browser }) => {
  const ctx = await browser.newContext({ permissions: ['microphone'] }), page = await ctx.newPage();
  try {
    await page.goto('/#voices');
    await open(page, 'mock-cloned');
    await page.waitForLoadState('networkidle');
    const rec = page.locator('#cv-rec');
    await rec.focus(); await page.keyboard.press('Space');
    await expect(rec).toHaveText(/Stop/, T);
    await expect.poll(() => where(page), T).toBe('#cv-rec');
    await page.keyboard.press('Space');
    await expect(rec).toHaveText(/Record/, T);
  } finally { await ctx.close(); }
});

test('u1h API priority toggle: its box is locked while the request runs', async ({ page }) => {
  await page.goto('/#documents'); await page.waitForLoadState('networkidle');
  const hold = await holdOn(page, '**/api/settings', 'PATCH'), box = page.locator('#prio-home');
  hold.arm();
  const was = await box.locator('[aria-pressed="true"]').getAttribute('data-prio');
  const other = box.locator(`[data-prio="${was === 'true' ? 'false' : 'true'}"]`);
  await other.focus(); await page.keyboard.press('Enter');
  await expect.poll(() => busy(box), T).toBe(true);
  hold.release();
  await expect.poll(() => busy(box), T).toBe(false);
  await expect.poll(() => where(page), T).not.toBe('body');
  await box.locator(`[data-prio="${was}"]`).click(); // back to what it was
  await expect(box.locator(`[data-prio="${was}"]`)).toHaveAttribute('aria-pressed', 'true', T);
});

const openMixer = async (page) => {
  await page.goto('/#voices');
  await page.locator('summary', { hasText: 'Mix a style' }).click();
  await expect(page.locator('#mix-rows select')).toHaveCount(2, T);
  await page.waitForLoadState('networkidle');
};

test('u2 M1 Replace from the keyboard: focus goes to the status, never body', async ({ page, request }) => {
  const name = `rep${Date.now() % 100_000}`;
  try {
    await openMixer(page);
    await page.locator('#mix-name').fill(name);
    await page.locator('#mix-name').press('Enter');
    await expect(page.locator('#mix-status')).toContainText('Saved', T); await page.waitForLoadState('networkidle');
    await page.locator('#mix-name').press('Enter');
    await expect(page.locator('#mix-replace')).toBeVisible(T);
    await page.locator('#mix-replace').focus(); await page.keyboard.press('Enter');
    await expect(page.locator('#mix-status')).toContainText('Saved', T);
    expect(await where(page)).not.toBe('body');
    await expect(page.locator('#mix-replace')).toBeHidden();
  } finally { await request.delete(`/api/voices/${name}`); }
});

test('u3 M2 the mixer stays locked until the styles reload ends: a second Save sends nothing', async ({ page, request }) => {
  const name = `two${Date.now() % 100_000}`;
  let posts = 0;
  try {
    await openMixer(page);
    const hold = await holdOn(page, '**/v1/styles', 'GET');
    page.on('request', (r) => { if (r.url().endsWith('/v1/styles/mix') && r.method() === 'POST') posts++; });
    hold.arm();
    await page.locator('#mix-name').fill(name);
    await page.locator('#mix-name').press('Enter');
    await expect(page.locator('#mix-status')).toContainText('Saved', T);
    expect(await page.locator('#mixer form').evaluate((f) => f.inert)).toBe(true);
    await page.keyboard.press('Enter'); await MS(200);
    hold.release();
    await expect.poll(() => page.locator('#mixer form').evaluate((f) => f.inert), T).toBe(false);
    expect(posts).toBe(1);
    await expect(page.locator('#mix-status')).toContainText('Saved');
  } finally { await request.delete(`/api/voices/${name}`); }
});

test('u4 CL2 a substitute language from another engine does not stick', async ({ page }) => {
  await page.route('**/api/config', async (r) => { const res = await r.fetch(), j = await res.json(); j.default_lang = 'x007'; return r.fulfill({ response: res, json: j }); });
  await page.goto('/#voices');
  await open(page, 'mock-cloned');
  await expect(page.locator('#vsec-mock-cloned #cv-lang')).toHaveCount(1, T);
  await page.waitForLoadState('networkidle');
  expect(await page.locator('#cv-lang').inputValue()).toBe('x007');
  await open(page, 'mock-fixed');
  await expect(page.locator('#vsec-mock-fixed #cv-lang')).toHaveCount(1, T);
  expect(await page.locator('#cv-lang').inputValue()).toBe('en');
  await open(page, 'mock-cloned');
  await expect(page.locator('#vsec-mock-cloned #cv-lang')).toHaveCount(1, T);
  expect(await page.locator('#cv-lang').inputValue()).toBe('x007');
});

test('n1 documents with the same creation time list newest first, as the server does', async ({ page, request }) => {
  const ids = [await job(request, 'One. Short.'), await job(request, 'Two. Short.'), await job(request, 'Three. Short.')];
  try {
    await page.goto('/#documents');
    const order = () => page.evaluate(() => [...document.querySelectorAll('#jobs .job')].map((a) => a.dataset.id));
    await expect.poll(async () => (await order()).length, T).toBe(3);
    await page.waitForLoadState('networkidle');
    const server = (await (await request.get('/api/jobs')).json()).jobs.map((j) => j.id);
    expect(await order()).toEqual(server);
    expect(server[0]).toBe(ids[2]);
  } finally { for (const id of ids) await request.delete(`/api/jobs/${id}`); }
});

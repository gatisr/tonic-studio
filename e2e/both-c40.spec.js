// Cycle 40: locked() is the only writer of inert/aria-busy (counted), one request per scope, per-voice edit state, focus never falls to body.
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const gates = async (page, glob, method) => { // each matching request waits for its own release, in arrival order
  const held = [];
  await page.route(glob, async (r) => {
    if (r.request().method() !== method) return r.fallback();
    let rel; const g = new Promise((x) => { rel = x; }); held.push(rel); await g; await r.continue();
  });
  return held;
};
const inert = (loc) => loc.evaluate((e) => !!e.closest('[inert]'));
const body = (page) => page.evaluate(() => document.activeElement === document.body);
const putRules = (request) => request.put('/api/normalizers', { data: { rules: { '*': { replace: [['a0', 'b0']], regex: [] } } } });
const cell = (page) => page.locator('#norm-lists [data-kind="replace"] li[data-i="0"] input[data-f="1"]');
test.afterEach(async ({ page, request }) => { await page.unrouteAll({ behavior: 'ignoreErrors' }); await request.delete('/api/normalizers'); });

test('u1 Ctrl+S during the Reset lock starts no PUT; the server ends with built-in rules', async ({ page, request }) => {
  await putRules(request);
  await page.goto('/#normalizers');
  await expect(cell(page)).toHaveValue('b0', T);
  await cell(page).fill('DRAFT');
  const del = await gates(page, '**/api/normalizers', 'DELETE'), put = await gates(page, '**/api/normalizers', 'PUT');
  await page.locator('#norm-reset').click();
  await page.locator('[data-confirm="yes"]').click();
  await expect.poll(() => del.length, T).toBe(1);
  await page.keyboard.press('Control+s');
  await page.waitForTimeout(500);
  expect(put.length).toBe(0);
  del[0]();
  await expect(page.locator('#norm-status')).toContainText('Reset', T);
  expect((await (await request.get('/api/normalizers')).json()).custom).toBe(false);
});

test('u2 re-entering the rules page during its load sends one GET and keeps typing', async ({ page, request }) => {
  await putRules(request);
  await page.goto('/#voices');
  await expect(page.locator('#voices-h')).toBeVisible(T);
  const get = await gates(page, '**/api/normalizers', 'GET');
  await page.evaluate(() => { location.hash = '#normalizers'; });
  await expect.poll(() => get.length, T).toBe(1);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(200);
  await page.evaluate(() => { location.hash = '#normalizers'; });
  await page.waitForTimeout(500);
  expect(get.length).toBe(1);
  get[0]();
  await expect(cell(page)).toHaveValue('b0', T);
  await cell(page).click(); await page.keyboard.type('-T');
  await page.waitForTimeout(800);
  await expect(cell(page)).toHaveValue('b0-T');
});

test('u3 settings form stays locked when the page is entered again during Save', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  await page.evaluate(() => { document.querySelector('#set-whisper').open = true; });
  await page.locator('#set-wkind').selectOption('openai');
  await page.locator('#set-wurl').fill('http://saved.example/v1');
  const g = await gates(page, '**/api/settings', 'PATCH');
  await page.locator('#set-save').click();
  await expect.poll(() => g.length, T).toBe(1);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(300);
  await page.evaluate(() => { location.hash = '#settings'; });
  await page.waitForTimeout(1500);
  expect(await inert(page.locator('#set-wurl'))).toBe(true);
  expect(await page.locator('#settings-form').getAttribute('aria-busy')).toBe('true');
  g[0]();
  await expect(page.locator('#set-status')).toContainText('Saved', T);
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  await page.request.patch('/api/settings', { data: { whisper_kind: 'off', whisper_url: '' } });
});

test('u4 Edit on voice B while A saves: B is not locked and stays open', async ({ page, request }) => {
  const a = await createVoice(request, 'ProbeA40', 'lv', 'mock-cloned'), b = await createVoice(request, 'ProbeB40', 'lv', 'mock-cloned');
  await page.goto('/#voices');
  await page.locator(`li[data-id="${a}"] [data-cv="edit"]`).click(T);
  await page.locator('#ce-name').fill('SavedA40');
  const g = await gates(page, `**/api/voices/${a}`, 'PATCH');
  await page.locator('.clone-edit button[type="submit"]').click();
  await expect.poll(() => g.length, T).toBe(1);
  await page.locator(`li[data-id="${b}"] [data-cv="edit"]`).click();
  await page.waitForTimeout(300);
  expect(await page.locator(`li[data-id="${b}"] .clone-edit`).evaluate((f) => f.inert)).toBe(false);
  g[0]();
  await expect(page.locator('[data-clone-status]:visible').first()).toContainText('Saved', T);
  await page.waitForTimeout(500);
  await expect(page.locator(`li[data-id="${b}"] .clone-edit`)).toHaveCount(1);
  await deleteVoice(request, a); await deleteVoice(request, b);
});

test('u5 failed Edit save after a redraw: focus is on the form, not body', async ({ page, request }) => {
  const a = await createVoice(request, 'ProbeE40', 'lv', 'mock-cloned');
  await page.goto('/#voices');
  await page.locator(`li[data-id="${a}"] [data-cv="edit"]`).click(T);
  await page.locator('#ce-name').fill('FailE40');
  let rel; const gg = new Promise((x) => { rel = x; });
  await page.route(`**/api/voices/${a}`, async (r) => { if (r.request().method() !== 'PATCH') return r.continue(); await gg; await r.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ error: { message: 'probe refused' } }) }); });
  await page.locator('#ce-name').press('Enter');
  const other = await createVoice(request, 'OtherE40', 'lv', 'mock-cloned');
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  await page.waitForTimeout(2500);
  await request.patch('/api/models/mock-fixed', { data: { enabled: true } });
  await expect(page.locator(`li[data-id="${other}"]`)).toBeVisible(T);
  rel();
  await expect(page.locator('[data-clone-status]:visible').first()).toContainText('probe refused', T);
  await page.waitForTimeout(300);
  expect(await body(page)).toBe(false);
  await deleteVoice(request, a); await deleteVoice(request, other);
});

test('R4 clicking the rules Save keeps the focus off body', async ({ page, request }) => {
  await putRules(request);
  await page.goto('/#normalizers');
  await expect(cell(page)).toHaveValue('b0', T);
  await cell(page).fill('X');
  await page.locator('#norm-save').click();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  await page.waitForTimeout(300);
  expect(await body(page)).toBe(false);
});

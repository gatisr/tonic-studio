// Cycle 45: a refresh's status belongs to that refresh (S8), locked() only takes focus from inside its scope (S9), a failure never advances latest-wins (S7'), empty states come from state.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SETTLE_MS = 2500;
const SHORT_MS = 500;
const RETRY_ROUND_MS = 3800; // one retry round (RETRY_MS is 3 s)
const SLOW_MS = 1500;
const emptyLog = (page) => page.route('**/api/logs', (r) => r.fulfill({ json: { entries: [], capacity: 100 } }));
const settingsGets = (page, mode) => {
  const gets = { n: 0, mode };
  return page.route('**/api/settings', (r) => {
    if (r.request().method() !== 'GET') return r.fallback();
    gets.n++;
    return gets.mode === 'abort' ? r.abort() : r.fallback();
  }).then(() => gets);
};

test('u1 an empty activity log shows its empty state on the second visit too', async ({ page }) => {
  await emptyLog(page);
  const empty = page.locator('[data-view="activity"] .act-empty').first();
  await page.goto('/#activity');
  await expect(empty).toContainText('No API calls yet', T);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(SHORT_MS);
  await page.evaluate(() => { location.hash = '#activity'; });
  await expect(empty).toContainText('No API calls yet', T);
});

test('u2 the next successful reload clears the status-bar reload error (and only that one)', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  await page.waitForTimeout(SETTLE_MS);
  const models = await (await request.get('/api/models')).json();
  const victim = models[1], was = victim.enabled !== false;
  let fail = true;
  await page.route('**/api/settings', (r) => (fail && r.request().method() === 'GET' ? r.abort() : r.fallback()));
  try {
    await request.patch(`/api/models/${victim.engine}`, { data: { enabled: !was } });
    await expect(page.locator('#set-status')).toContainText("Couldn't refresh", T);
    fail = false;
    await expect(page.locator('#set-status')).toHaveText('', T); // the retry succeeded
  } finally { fail = false; await request.patch(`/api/models/${victim.engine}`, { data: { enabled: was } }); }
});

test('u3 a locked Settings load does not blur the heading that has the focus', async ({ page }) => {
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  await settingsGets(page, 'abort');
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  await expect(page.locator('#settings-form')).toHaveAttribute('inert', '');
  expect(await page.evaluate(() => document.activeElement.id)).toBe('settings-h');
});

test('u4 a failed Whisper status call does not hide an older good answer', async ({ page }) => {
  let n = 0;
  await page.route('**/api/transcribe/status', async (r) => {
    if (++n === 1) { await new Promise((res) => setTimeout(res, SLOW_MS * 2)); return r.fulfill({ json: { configured: true, reachable: true, detail: 'ok' } }); }
    return r.abort();
  });
  await page.goto('/');
  await page.waitForTimeout(SLOW_MS);
  n = 0;
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(SHORT_MS);
  await page.locator('details.vd:has([data-slot="clone"]) > summary').nth(0).click();
  await expect.poll(() => n, T).toBeGreaterThanOrEqual(2);
  await page.waitForTimeout(SLOW_MS * 3);
  await expect(page.locator('body')).not.toContainText('could not be asked');
});

test('u5a leaving #settings ends the never-loaded retries', async ({ page }) => {
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  const gets = await settingsGets(page, 'abort');
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(SHORT_MS);
  gets.n = 0;
  await page.waitForTimeout(RETRY_ROUND_MS * 2);
  expect(gets.n).toBe(0);
});

test('u5b entering #settings three times runs one retry loop', async ({ page }) => {
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  const gets = await settingsGets(page, 'abort');
  for (let i = 0; i < 3; i++) {
    await page.evaluate(() => { location.hash = '#settings'; });
    await page.waitForTimeout(SHORT_MS / 2);
    await page.evaluate(() => { location.hash = '#about'; });
    await page.waitForTimeout(SHORT_MS / 2);
  }
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  gets.n = 0;
  await page.waitForTimeout(RETRY_ROUND_MS);
  expect(gets.n).toBe(1); // a second loop would add a second GET
});

test('nit the first Settings load says "Loading settings…"', async ({ page }) => {
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  await page.route('**/api/settings', async (r) => { await new Promise((res) => setTimeout(res, SLOW_MS)); return r.fallback(); });
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toHaveText('Loading settings…');
  await expect(page.locator('#set-status')).toHaveText('', T);
});

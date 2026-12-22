// Cycle 46: S8' (one owner-tagged helper for background messages), state not counts, no leaked temp dirs, the hidden-tab retry pause.
const { test, expect } = require('@playwright/test');
const { withMock } = require('./helpers');
require('./helpers').settle(test);
const fs = require('fs');
const os = require('os');

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SETTLE_MS = 2500;
const SHORT_MS = 500;
const SLOW_MS = 2500;
const RETRY_MS = 3000;
const WATCH_MS = 1500;
const list = (page) => page.locator('#activity-list');

test('u1 a follower\'s failed poll is cleared by its own next success', async ({ page }) => {
  let phase = 'loading', blips = 0;
  await page.route('**/api/models', async (r) => {
    if (r.request().method() !== 'GET') return r.fallback();
    if (phase === 'blip') { blips++; phase = 'ready'; return r.abort(); }
    const res = await r.fetch(), models = await res.json();
    await r.fulfill({ response: res, json: models.map((m) => (m.engine === 'mock-fixed' && phase === 'loading' ? { ...m, state: 'loading' } : m)) });
  });
  await page.goto('/#settings');
  await expect(page.locator('.set-engine[data-engine="mock-fixed"] .set-state')).toContainText('loading', T);
  await page.waitForTimeout(WATCH_MS);
  phase = 'blip';
  await expect.poll(() => blips, T).toBe(1);
  await expect(page.locator('#set-status')).toHaveText('', T);
});

test('u2 an empty log that was loaded never shows Loading or Nothing loaded again', async ({ page }) => {
  // one handler, switched by mode: unroute/route while a slow answer is pending raced (route handled twice, a poll reaching the real server)
  let mode = 'empty';
  await page.route('**/api/logs', async (r) => {
    if (mode === 'down') return r.abort();
    if (mode === 'slow') await new Promise((res) => setTimeout(res, SLOW_MS));
    return mode === 'down' ? r.abort() : r.fulfill({ json: { entries: [], capacity: 100 } });
  });
  await page.goto('/#activity');
  await expect(list(page)).toContainText('No API calls yet', T);
  await page.evaluate(() => { location.hash = '#voices'; });
  mode = 'slow';
  await page.evaluate(() => { location.hash = '#activity'; });
  await page.waitForTimeout(SHORT_MS);
  await expect(list(page)).not.toContainText('Loading');
  await page.evaluate(() => { location.hash = '#voices'; });
  mode = 'down';
  await page.evaluate(() => { location.hash = '#activity'; });
  await expect(page.locator('#activity-status')).toContainText("Couldn't refresh", T);
  await expect(list(page)).not.toContainText('Nothing loaded yet');
});

test('u3 a mock started on a free port leaves no temp dir behind', async () => {
  let dir;
  await withMock(async (port, d) => { dir = d; expect(fs.existsSync(d)).toBe(true); });
  expect(fs.existsSync(dir), `${dir} (in ${os.tmpdir()})`).toBe(false);
});

test('u4 the Settings retry pauses while the tab is hidden and resumes when it is shown', async ({ page }) => {
  await page.addInitScript(() => {
    window.__hid = false;
    Object.defineProperty(Document.prototype, 'hidden', { get: () => window.__hid, configurable: true });
    Object.defineProperty(Document.prototype, 'visibilityState', { get: () => (window.__hid ? 'hidden' : 'visible'), configurable: true });
  });
  const setHidden = (h) => page.evaluate((h) => { window.__hid = h; document.dispatchEvent(new Event('visibilitychange')); }, h);
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  let gets = 0;
  await page.route('**/api/settings', (r) => { if (r.request().method() !== 'GET') return r.fallback(); gets++; return r.abort(); });
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  await setHidden(true);
  await page.waitForTimeout(RETRY_MS + SHORT_MS);
  gets = 0;
  await page.waitForTimeout(2 * RETRY_MS);
  expect(gets).toBe(0);
  await setHidden(false);
  await expect.poll(() => gets, T).toBeGreaterThan(0);
});

test('S8\' a background owner\'s error is cleared by its next success; a user message with the same text is not', async ({ page }) => {
  await page.goto('/');
  const res = await page.evaluate(async () => {
    const { bgSay, bgClear, setStatus } = await import('/core.js');
    const el = document.createElement('p'), out = {};
    bgSay(el, 'a', 'boom', 'error'); bgClear(el, 'b'); out.other = el.textContent; bgClear(el, 'a'); out.own = el.textContent;
    bgSay(el, 'a', 'boom', 'error'); setStatus(el, 'boom', 'error'); bgClear(el, 'a'); out.user = el.textContent;
    return out;
  });
  expect(res).toEqual({ other: 'boom', own: '', user: 'boom' });
});

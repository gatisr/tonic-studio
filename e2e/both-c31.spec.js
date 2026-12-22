const { test, expect } = require('@playwright/test');
const { createVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 15_000 };
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true, mode: 'pinned' });
};
test.beforeEach(allOn);
test.afterAll(allOn);
const slow = (page, url) => page.route(url, async (r) => { await new Promise((res) => setTimeout(res, 1500)); await r.continue(); });

// u1
test('the status bar drops its loading text after the first poll, also when it fails', async ({ page }) => {
  await page.goto('/#files');
  await expect(page.locator('#sb-items .sb-engine').first()).toBeVisible(T);
  await expect(page.locator('#sb-items')).not.toContainText('Loading resource usage');
  await page.route('**/api/stats', (r) => r.abort());
  await page.reload();
  await expect(page.locator('#sb-items')).toContainText('unavailable', T);
  await expect(page.locator('#sb-items')).not.toContainText('Loading resource usage');
});

// u2
test('a deleted voice whose engine is on shows its id, not "engine off"', async ({ page, request }) => {
  const id = await createVoice(request, 'Anna', 'en', 'mock-cloned');
  const job = (await (await request.post('/api/jobs', { data: { text: 'Hello there.', voice: id, lang: 'en', steps: 2, throttle_ms: 0 } })).json()).id;
  await page.goto('/#files');
  await expect(page.locator('.meta').first()).toContainText('Anna', T);
  await page.goto('/#voices');
  await page.locator(`li[data-id="${id}"] [data-cv="delete"]`).click();
  await page.locator(`li[data-id="${id}"] [data-cv="delete-yes"]`).click();
  await expect(page.locator(`li[data-id="${id}"]`)).toHaveCount(0, T);
  await page.evaluate(() => { location.hash = '#files'; });
  await expect(page.locator('.meta').first()).toContainText(`voice ${id}`, T);
  await expect(page.locator('.meta').first()).not.toContainText('engine off');
  await request.delete(`/api/jobs/${job}`);
});

// u3
test('the locked switch explains turning off and removing differently', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-cloned')).toBeChecked(T);
  await slow(page, '**/api/models/mock-cloned');
  await page.locator('#set-on-mock-cloned').uncheck();
  await expect(page.locator('#set-on-mock-cloned-why')).toContainText('turning off');
  await expect(page.locator('#set-status')).toContainText(/is off/, T);
  await slow(page, '**/api/models/mock-fixed/files');
  await page.locator('#set-rm-mock-fixed').click();
  await page.locator('.set-engine[data-engine="mock-fixed"] [data-act="remove-yes"]').click();
  await expect(page.locator('#set-on-mock-fixed-why')).toContainText('cannot be undone');
  await expect(page.locator('#set-status')).toContainText(/Removed|Couldn/, T);
});

// u4
test('Settings follows a status-bar unload', async ({ page, request }) => {
  await request.post('/api/models/mock-cloned/load');
  await page.goto('/#settings');
  const st = page.locator('.set-engine[data-engine="mock-cloned"] .set-state');
  await expect(st).toContainText('ready', T);
  await page.locator('#sb-items [data-engine="mock-cloned"] button[data-act="unload"]').click();
  await expect(st).toContainText('unloaded', T);
});

// u5
test('focus on a chip button survives its action flipping elsewhere', async ({ page, request }) => {
  await request.post('/api/models/mock-cloned/load');
  await page.goto('/#files');
  const b = page.locator('#sb-items [data-engine="mock-cloned"] button');
  await expect(b).toHaveAttribute('data-act', 'unload', T);
  await b.focus();
  await request.post('/api/models/mock-cloned/unload');
  await expect(b).toHaveAttribute('data-act', 'load', T);
  await expect(page.locator('#sb-btn-mock-cloned')).toBeFocused();
});

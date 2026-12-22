const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const ENGINES = ['mock', 'mock-cloned', 'mock-fixed'];
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ENGINES) await patch(request, e, { enabled: true, mode: 'pinned' });
  await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } });
};
test.beforeEach(allOn);
test.afterAll(async ({ request }) => { await allOn({ request }); });
const POLL = { timeout: 10_000 }; // the status bar notices a change on its next poll

test('the form takes the server default when its engine is turned off elsewhere', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: 'xx-female' } });
  await page.goto('/');
  await expect(page.locator('#voice')).toHaveValue('xx-female');
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#voice')).not.toHaveValue('xx-female', POLL);
  const cfg = await (await request.get('/api/config')).json();
  await expect(page.locator('#voice')).toHaveValue(cfg.default_voice);
});

test('Settings follows an engine turned off elsewhere', async ({ page, request }) => {
  await patch(request, 'mock-cloned', { enabled: false });
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked(POLL);
  await expect(page.locator('.set-engine[data-engine="mock-fixed"] .set-state')).toHaveText(/^off/);
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(0);
  await expect(page.locator('#set-on-mock')).toBeDisabled(); // now the last engine
  await page.locator('#set-wkind').selectOption('wyoming'); // any input re-runs update(): the reasons must still be true
  await expect(page.locator('#set-on-mock-fixed-why')).toBeEmpty();
  await expect(page.locator('#set-on-mock-why')).toContainText('last engine');
});

test('Settings keeps unsaved edits while following an engine change', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.locator('#set-wkind').selectOption('wyoming');
  await page.locator('#set-wurl').fill('tcp://127.0.0.1:1');
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked(POLL);
  await expect(page.locator('#set-wurl')).toHaveValue('tcp://127.0.0.1:1');
});

test('Voices follows an engine turned on or off elsewhere', async ({ page, request }) => {
  await patch(request, 'mock-fixed', { enabled: false });
  await page.goto('/#voices');
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toBeVisible();
  await patch(request, 'mock-fixed', { enabled: true });
  await expect(page.locator('#vsec-mock-fixed')).toHaveCount(1, POLL);
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toHaveCount(0);
  await patch(request, 'mock-cloned', { enabled: false });
  await expect(page.locator('.vsec-off[data-engine="mock-cloned"]')).toBeVisible(POLL);
});

const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });

// Server: --both. c25: an engine change elsewhere must not move or rebuild what the user has open.
const T = { timeout: 15_000 };
const allOn = async ({ request }) => { for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: true } }); };
test.beforeEach(allOn);
test.afterEach(allOn);

// u3: the open clone form stays in its engine's section, with its engine and what was typed.
test('an engine change elsewhere leaves an open clone form where it is', async ({ page, request }) => {
  await page.goto('/#voices');
  const sec = page.locator('#vsec-mock-fixed');
  await sec.locator('details.vd summary', { hasText: 'New voice' }).click();
  await expect(sec.locator('#cv-name')).toBeVisible();
  await page.locator('#cv-name').fill('My take');
  await request.patch('/api/models/mock', { data: { enabled: false } }); // elsewhere: Supertonic off
  await expect(page.locator('.vsec-off[data-engine="mock"]')).toBeVisible(T);
  await expect(sec.locator('#clone-form')).toHaveCount(1);
  await expect(page.locator('#cv-name')).toBeVisible();
  await expect(page.locator('#cv-name')).toHaveValue('My take');
});

// u3: an open "Mix a style" panel (and what is typed in it) survives the same change.
test('an engine change elsewhere leaves an open Mix a style panel alone', async ({ page, request }) => {
  await page.goto('/#voices');
  await page.locator('details.vd summary', { hasText: 'Mix a style' }).click();
  await page.locator('#mix-name').fill('half-and-half');
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toBeVisible(T);
  await expect(page.locator('#mix-name')).toBeVisible();
  await expect(page.locator('#mix-name')).toHaveValue('half-and-half');
});

// u-nit: a reload that fails in the status bar says so where the user looks (Settings) and is tried again.
test('a failing Settings redraw is reported in Settings and retried', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock')).toBeChecked();
  let fails = 1;
  await page.route('**/api/settings', (route) => (fails-- > 0 ? route.fulfill({ status: 500, json: { error: { message: 'disk full' } } }) : route.continue()));
  await request.patch('/api/models/mock', { data: { enabled: false } });
  await expect(page.locator('#set-status')).toContainText("Couldn't refresh the page: disk full", T);
  await expect(page.locator('#set-on-mock')).not.toBeChecked(T); // the next poll redraws
  await expect(page.locator('#sb-items')).not.toContainText('Resource usage unavailable');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

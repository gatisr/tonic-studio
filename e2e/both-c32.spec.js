const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 15_000 };
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true, mode: 'pinned' });
};
test.beforeEach(allOn);
test.afterAll(allOn);
const activeId = (page) => page.evaluate(() => document.activeElement.id || document.activeElement.className);

// u1: a reload that changes nothing for the mixer keeps the focused slider (and its keyboard value)
test('the mixer keeps its focused slider when an engine is turned off elsewhere', async ({ page, request }) => {
  await page.goto('/#voices');
  await page.locator('details.vd', { hasText: 'Mix a style' }).locator('summary').click();
  const w = page.locator('#mix-w0');
  await expect(w).toBeVisible(T);
  await w.focus();
  await page.keyboard.press('ArrowRight');
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#voice-sections')).toContainText('Mock-fixed — Off', T);
  await page.waitForTimeout(500);
  expect(await activeId(page)).toBe('mix-w0');
});

// u2: the Settings explanation lines are part of the power markup: a redraw keeps a focused ⓘ
test('a focused Settings ⓘ survives an external turn-off of its engine', async ({ page, request }) => {
  await page.goto('/#settings');
  const info = page.locator('#set-rm-mock-why .info');
  await expect(info).toBeVisible(T);
  await info.focus();
  await patch(request, 'mock', { enabled: false });
  await expect(page.locator('#set-on-mock')).not.toBeChecked(T);
  await page.waitForTimeout(500);
  expect(await page.evaluate(() => document.activeElement.className)).toBe('info');
  await expect(page.locator('#set-rm-mock-why .info')).toBeVisible();
});
test('own action: the focused Remove ⓘ keeps the focus, not the switch', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock')).toBeChecked(T);
  await page.route('**/api/models/mock', async (r) => { await new Promise((res) => setTimeout(res, 1500)); await r.continue(); });
  await page.locator('#set-on-mock').focus();
  await page.keyboard.press('Space');
  await page.locator('#set-rm-mock-why .info').focus();
  await expect(page.locator('#set-status')).toContainText(/is off|Couldn/, T);
  await page.waitForTimeout(300);
  expect(await page.evaluate(() => document.activeElement.className)).toBe('info');
});

// nit: a failed poll keeps the chips, with a keyed error line
test('a failed status-bar poll keeps the chips and adds one error line', async ({ page }) => {
  await page.goto('/#files');
  await expect(page.locator('#sb-btn-mock-cloned')).toBeVisible(T);
  await page.locator('#sb-btn-mock-cloned').focus();
  await page.route('**/api/stats', (r) => r.abort());
  await expect(page.locator('#sb-items')).toContainText('unavailable', T);
  await expect(page.locator('#sb-btn-mock-cloned')).toBeFocused();
  await page.waitForTimeout(2500); // a second failure adds no second line
  await expect(page.locator('#sb-items [data-key="error"]')).toHaveCount(1);
  await page.unroute('**/api/stats');
  await expect(page.locator('#sb-items')).not.toContainText('unavailable', T);
});

// nit: a chip of an engine with enabled:false never offers "Unload model" / "Model busy"
test('an engine with enabled:false shows turning off, not unload advice', async ({ page }) => {
  await page.route('**/api/models', async (r) => {
    const models = await (await r.fetch()).json();
    await r.fulfill({ json: models.map((m) => (m.engine === 'mock-fixed' ? { ...m, enabled: false, state: 'ready' } : m)) });
  });
  await page.goto('/#files');
  const chip = page.locator('.sb-engine[data-engine="mock-fixed"]');
  await expect(chip).toContainText('Turning off', T);
  await expect(chip).not.toContainText('Unload model');
  await expect(chip).not.toContainText('Model busy');
});

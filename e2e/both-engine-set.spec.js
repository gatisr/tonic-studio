const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { createVoice, deleteVoice } = require('./helpers');

test.describe.configure({ mode: 'serial' });
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true, mode: 'pinned' });
  await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } });
};
test.beforeEach(allOn);
test.afterAll(async ({ request }) => { await allOn({ request }); });
const MOVED = /not available any more; switched to/;

async function pickFixedVoice(page) {
  await page.goto('/');
  await expect(page.locator('#voice option[value="xx-female"]')).toBeAttached();
  await page.locator('#voice').selectOption('xx-female');
  await expect(page.locator('#steps')).toBeDisabled(); // the fixed engine has no steps
}

// c23 u1: the form's voice engine is turned off in Settings -> the form takes the new engine's steps and says so.
test('turning the form voice engine off in Settings switches the form and says so', async ({ page }) => {
  await pickFixedVoice(page);
  await page.locator('[data-nav="settings"]').click();
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is off.');
  await page.locator('[data-nav="home"]').click();
  await expect(page.locator('#voice')).not.toHaveValue('xx-female');
  await expect(page.locator('#steps')).toBeEnabled();
  await expect(page.locator('#steps')).toHaveValue('2');
  await expect(page.locator('#adv-summary')).toContainText('2 steps');
  await expect(page.locator('#voice-why')).toContainText(MOVED);
});

// c23 root: the status bar's poll notices an engine switched elsewhere; no Settings visit needed.
test('an engine turned off elsewhere is noticed on the Documents page', async ({ page, request }) => {
  await pickFixedVoice(page);
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#voice')).not.toHaveValue('xx-female', { timeout: 8000 });
  await expect(page.locator('#steps')).toBeEnabled();
  await expect(page.locator('#voice-why')).toContainText(MOVED);
  await patch(request, 'mock-fixed', { enabled: true });
  await expect(page.locator('#voice option[value="xx-female"]')).toBeAttached({ timeout: 8000 }); // and turned on again
});

// c23 u3: Settings entered while an engine was turned on elsewhere (slow /api/engines): voice names carry their engine.
test('Settings entry waits for the engines before building the voice lists', async ({ page, request }) => {
  const id = await createVoice(request, 'Keeper', 'lv', 'mock-cloned');
  await page.addInitScript(() => Object.defineProperty(document, 'visibilityState', { get: () => 'hidden' })); // no status-bar poll: only the Settings entry may refresh the lists
  for (const e of ['mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: false });
  await page.goto('/');
  await expect(page.locator('#voice optgroup')).toHaveCount(1);
  await page.route('**/api/engines', async (route) => { await new Promise((x) => setTimeout(x, 700)); await route.continue(); });
  for (const e of ['mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true });
  await page.locator('[data-nav="settings"]').click();
  await expect(page.locator('#set-on-mock-cloned')).toBeChecked();
  await expect(page.locator(`#voice option[value="${id}"]`)).toHaveText('Keeper · Mock-cloned');
  await deleteVoice(request, id);
});

// c23 u2: the mode saved while an engine was off is what Settings shows after turning it on, and Save sends nothing for it.
test('turning an engine on shows its saved mode and leaves Save with nothing to send', async ({ page, request }) => {
  await patch(request, 'mock-fixed', { enabled: false });
  await patch(request, 'mock-fixed', { mode: 'idle', idle_minutes: 7 });
  await page.goto('/#settings');
  await expect(page.locator('#set-mode-mock-fixed')).toHaveValue('idle'); // the server reports the saved mode while off
  await patch(request, 'mock-fixed', { mode: 'idle', idle_minutes: 9 }); // changed elsewhere meanwhile
  await page.locator('#set-on-mock-fixed').check();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is on.');
  await expect(page.locator('#set-idle-mock-fixed')).toHaveValue('9');
  const sent = [];
  page.on('request', (r) => r.method() === 'PATCH' && r.url().includes('/api/models/') && sent.push(r.url()));
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  expect(sent).toEqual([]);
});

// c23 nits
test('an engine already in error shows the message in its legend', async ({ page }) => {
  await page.route('**/api/models', async (route) => {
    const list = await (await route.fetch()).json();
    const m = list.find((x) => x.engine === 'mock-fixed');
    Object.assign(m, { state: 'error', error: 'weights missing' });
    await route.fulfill({ json: list });
  });
  await page.goto('/#settings');
  await expect(page.locator('.set-engine[data-engine="mock-fixed"] .set-state')).toContainText('weights missing');
});

test('a power action finishing after leaving Settings does not write into the hidden status', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.route('**/api/models/mock-fixed', async (route) => { await new Promise((x) => setTimeout(x, 400)); await route.continue(); });
  await page.locator('#set-on-mock-fixed').uncheck();
  await page.locator('[data-nav="home"]').click();
  await page.waitForTimeout(1800);
  await expect(page.locator('#set-status')).toHaveText(/Turning off/);
});

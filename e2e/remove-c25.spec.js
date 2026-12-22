const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });

// Server: --both (own server, files are deleted). c25: a reload must not destroy what the user has open, and must show the latest state.
const T = { timeout: 15_000 };
const POLL_MS = 6000; // three status-bar polls
const STALL_MS = 3000; // how long the stale /api/engines answer is held back
const allOn = async ({ request }) => { for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: true } }); };
test.beforeEach(allOn);
test.afterEach(allOn);

// u1: another engine's turn-on finishing redraws only what changed: an open "Remove" confirm stays, focus stays, a Space does not flip the new switch.
test('another engine finishing its turn-on keeps an open Remove confirm and the focus', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files'); // off, no files: the turn-on downloads (~1.2 s)
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
  await page.locator('#set-on-mock-fixed').check();
  await page.locator('#set-rm-mock-cloned').click();
  const confirm = page.locator('.set-engine[data-engine="mock-cloned"] .set-confirm');
  await expect(confirm).toBeVisible();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is on.', T);
  await expect(confirm).toBeVisible();
  await expect(confirm.locator('[data-act="remove-no"]')).toBeFocused();
  await page.keyboard.press('Space'); // the user meant "Keep the files"
  await expect(confirm).toBeHidden();
  await page.waitForTimeout(2000);
  expect((await (await request.get('/api/models')).json()).find((x) => x.engine === 'mock-fixed').enabled).toBe(true);
});

// u1 (root rule b): when the block itself has to change (its size), the open confirm and the focus carry over.
test('a block that is replaced keeps its open Remove confirm', async ({ page, request }) => {
  await page.goto('/#settings');
  await page.locator('#set-rm-mock-cloned').click();
  const confirm = page.locator('.set-engine[data-engine="mock-cloned"] .set-confirm');
  await expect(confirm).toBeVisible();
  await request.patch('/api/models/mock-cloned', { data: { enabled: false } }); // and this block's own markup changes
  await expect(page.locator('#set-on-mock-cloned')).not.toBeChecked(T);
  await expect(confirm).toBeVisible();
  await expect(confirm.locator('[data-act="remove-no"]')).toBeFocused();
});

// u2: a change that lands while a reload runs is not lost to that run's older read.
test('a Settings action ending during a status-bar reload is redrawn with the newer state', async ({ page, request }) => {
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } }); // off, files kept
  await page.goto('/#settings');
  await expect(page.locator('#set-rm-mock-fixed')).toBeEnabled();
  let arm = true;
  await page.route('**/api/engines', async (route) => {
    if (!arm) return route.continue();
    arm = false;
    const resp = await route.fetch(); // the state before the removal below
    await new Promise((r) => setTimeout(r, STALL_MS));
    await route.fulfill({ response: resp });
  });
  const started = page.waitForRequest((r) => r.url().endsWith('/api/engines'), T);
  await request.patch('/api/models/mock-cloned', { data: { enabled: false } }); // elsewhere (menu bar): the status bar starts the reload
  await started;
  await page.locator('#set-rm-mock-fixed').click();
  await page.locator('.set-engine[data-engine="mock-fixed"] [data-act="remove-yes"]').click();
  await expect(page.locator('#set-status')).toHaveText(/Removed the files/, T);
  await page.waitForTimeout(POLL_MS);
  await expect(page.locator('#set-rm-mock-fixed')).toBeDisabled();
  await expect(page.locator('#set-rm-mock-fixed')).not.toContainText('2 kB');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

// Cycle 48: a snapshot is valid only for the reload that read it; status lines write only on change; background loaders never replace a user message.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

const T = { timeout: 20_000 };
const POLLS_MS = 7000; // several 2 s status-bar polls
const ready = async (page) => {
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  await expect(page.locator('#settings-form')).not.toHaveAttribute('aria-busy', 'true', T);
  await page.waitForLoadState('networkidle');
};
const models = async (request) => (await request.get('/api/models')).json();

test('u1 Save after a failed api/engines read shows the server mode, not an old snapshot', async ({ page, request }) => {
  let fail = false;
  await page.route('**/api/engines', (r) => (fail ? (fail = false, r.abort()) : r.fallback()));
  await page.goto('/#settings');
  await ready(page);
  const before = (await models(request)).find((m) => m.engine === 'mock-cloned').mode;
  const want = before === 'on_demand' ? 'pinned' : 'on_demand';
  try {
    await page.locator('#set-mode-mock-cloned').selectOption(want);
    fail = true;
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.', T);
    await expect(page.locator('#set-mode-mock-cloned')).toHaveValue(want);
  } finally { await request.patch('/api/models/mock-cloned', { data: { mode: before } }); }
});

test('u2 a failing reload writes its message once, not on every poll', async ({ page, request }) => {
  let down = false;
  await page.route('**/api/settings', (r) => (down && r.request().method() === 'GET' ? r.fulfill({ status: 500, json: { error: { message: 'db locked' } } }) : r.fallback()));
  await page.goto('/#settings');
  await ready(page);
  try {
    down = true;
    await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
    await expect(page.locator('#set-status')).toContainText("Couldn't refresh", T);
    await page.evaluate(() => {
      window.__writes = 0;
      new MutationObserver((ms) => ms.forEach((m) => { window.__writes += m.addedNodes.length; })).observe(document.querySelector('#set-status'), { childList: true });
    });
    await page.waitForTimeout(POLLS_MS);
    expect(await page.evaluate(() => window.__writes)).toBe(0);
  } finally { down = false; await request.patch('/api/models/mock-fixed', { data: { enabled: true } }); }
});

test('a failed turn-on names the engine in the status line', async ({ page, request }) => {
  let fail = false;
  await page.route('**/api/models/mock-fixed', (r) => (fail && r.request().method() === 'PATCH' ? r.fulfill({ status: 500, json: { error: { message: 'out of memory' } } }) : r.fallback()));
  await page.goto('/#settings');
  await ready(page);
  try {
    await page.locator('#set-on-mock-fixed').uncheck();
    await expect(page.locator('#set-status')).toContainText('is off', T);
    fail = true;
    await page.locator('#set-on-mock-fixed').check();
    await expect(page.locator('#set-status')).toHaveText(/^\S.*: out of memory$/, T);
  } finally { fail = false; await request.patch('/api/models/mock-fixed', { data: { enabled: true } }); }
});

test('a background Files refresh keeps a user-action message', async ({ page }) => {
  await page.goto('/#files');
  await expect(page.locator('#files-status')).toContainText('MP3 file', T);
  await page.waitForLoadState('networkidle');
  await page.evaluate(async () => (await import('/core.js')).setStatus(document.querySelector('#files-status'), 'Delete failed.', 'error'));
  await page.evaluate(async () => (await import('/files.js')).loadFiles(true));
  await expect(page.locator('#files-status')).toHaveText('Delete failed.');
  await page.locator('#files-refresh').click(); // a user refresh does replace it
  await expect(page.locator('#files-status')).toContainText('MP3 file', T);
});

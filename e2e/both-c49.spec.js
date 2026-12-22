// Cycle 49: "Apply to" switches are locked while they save; a background refresh replaces its own Files message; one engine name in a turn-on error.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SLOW_MS = 800;
const CLICK_MS = 300;
const sw = (page) => page.locator('#norm-apply input[data-engine="mock-fixed"]');

// The first PATCH of mock-fixed fails after SLOW_MS; `mode` decides, one handler for the whole test.
async function failingPatch(page) {
  const mode = { fail: true };
  await page.route('**/api/models/mock-fixed', async (r) => {
    if (r.request().method() !== 'PATCH' || !mode.fail) return r.fallback();
    mode.fail = false;
    await new Promise((ok) => setTimeout(ok, SLOW_MS));
    return r.fulfill({ status: 500, json: { error: { message: 'db locked' } } });
  });
  await page.goto('/#normalizers');
  await expect(sw(page)).toBeChecked(T);
  await page.waitForLoadState('networkidle');
}

test('u1 the switch is locked while it saves; after a failure it shows the server state and the error', async ({ page, request }) => {
  await failingPatch(page);
  await sw(page).click();
  await expect(page.locator('#norm-apply')).toHaveAttribute('aria-busy', 'true', T);
  await expect(page.locator('#norm-apply-status')).toHaveText('Saving…');
  await expect(sw(page).click({ timeout: CLICK_MS })).rejects.toThrow(); // inert: a second click cannot reach it
  await expect(page.locator('#norm-apply-status')).toContainText("Couldn't change it for Mock-fixed: db locked", T);
  await expect(sw(page)).toBeChecked();
  await expect(page.locator('#norm-apply')).not.toHaveAttribute('aria-busy', 'true');
  expect((await (await request.get('/api/models')).json()).find((m) => m.engine === 'mock-fixed').text_rules).toBe(true);
});

test('u1 focus is back on the same switch after the request', async ({ page }) => {
  await failingPatch(page);
  await sw(page).focus();
  await page.keyboard.press('Space');
  await expect(page.locator('#norm-apply-status')).toContainText("Couldn't change it", T);
  await expect(sw(page)).toBeFocused();
  await sw(page).uncheck(); // a good save: markup redrawn after the lock shows the new state and the ⓘ
  await expect(page.locator('#norm-apply-status')).toHaveText('Text rules off for Mock-fixed.', T);
  await expect(page.locator('#norm-apply .info[data-engine="mock-fixed"]')).toHaveCount(1);
  await expect(sw(page)).not.toBeChecked();
  await expect(sw(page)).toBeFocused();
  await sw(page).check();
  await expect(page.locator('#norm-apply-status')).toHaveText('Text rules on for Mock-fixed.', T);
});

test('n2 the apply status keeps its small font after a status write', async ({ page }) => {
  await page.goto('/#normalizers');
  await expect(sw(page)).toBeChecked(T);
  await page.waitForLoadState('networkidle');
  await sw(page).uncheck();
  await expect(page.locator('#norm-apply-status')).toHaveText('Text rules off for Mock-fixed.', T);
  const px = (sel) => page.evaluate((s) => getComputedStyle(document.querySelector(s)).fontSize, sel);
  expect(await px('#norm-apply-status')).toBe(await px('.small'));
  await sw(page).check();
  await expect(page.locator('#norm-apply-status')).toHaveText('Text rules on for Mock-fixed.', T);
});

test('u2 a background refresh replaces its own earlier Files message', async ({ page }) => {
  let count = 1;
  await page.route('**/api/files', (r) => r.fulfill({ json: { files: Array.from({ length: count }, (_, i) => ({ name: `c49-${i}.mp3`, size_bytes: 1, modified_at: 1, job_id: null, job_title: null })) } }));
  await page.goto('/#files');
  await expect(page.locator('#files-status')).toContainText('1 MP3 file ', T);
  count = 2;
  await page.evaluate(async () => (await import('/files.js')).loadFiles(true));
  await expect(page.locator('#files-status')).toContainText('2 MP3 files', T);
});

test('n1 an engine error without text names the engine once', async ({ page, request }) => {
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  try {
    await page.goto('/#settings');
    await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked(T);
    await page.waitForLoadState('networkidle');
    await page.route('**/api/models', async (r) => {
      if (r.request().method() !== 'GET') return r.fallback();
      const res = await r.fetch(), list = await res.json();
      for (const m of list) if (m.engine === 'mock-fixed' && m.state !== 'disabled') Object.assign(m, { state: 'error', error: '' });
      await r.fulfill({ response: res, json: list });
    });
    await page.locator('#set-on-mock-fixed').check();
    await expect(page.locator('#set-status')).toHaveText('Mock-fixed: The model could not start.', T);
  } finally { await request.patch('/api/models/mock-fixed', { data: { enabled: true } }); }
});

// Cycle 47: background messages are cleared by the view's next successful load; engine errors are state in the engine's block; one api/models snapshot per reload.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const FOLLOW_MS = 1500;
const DOWN_MS = 2000;
const fixed = (page) => page.locator('.set-engine[data-engine="mock-fixed"] .set-state');
const toggle = async (request, page, name) => { // another client turns an engine off and on again (the status bar's reload runs)
  await request.patch(`/api/models/${name}`, { data: { enabled: false } });
  await expect(page.locator(`#set-on-${name}`)).not.toBeChecked(T);
  await request.patch(`/api/models/${name}`, { data: { enabled: true } });
  await expect(page.locator(`#set-on-${name}`)).toBeChecked(T);
};
// One handler for api/models: mock-fixed is shown as `mode` says.
async function fakeModels(page, get) {
  await page.route('**/api/models', async (r) => {
    if (r.request().method() !== 'GET') return r.fallback();
    const mode = get();
    if (mode === 'down') return r.abort();
    const res = await r.fetch(), list = await res.json();
    const fake = { loading: { state: 'loading' }, error: { state: 'error', error: 'out of memory' } }[mode];
    await r.fulfill({ response: res, json: list.map((m) => (fake && m.engine === 'mock-fixed' ? { ...m, ...fake } : m)) });
  });
}

test('W2 a follower that lost the server loses its message when the page loads again', async ({ page }) => {
  let mode = 'loading';
  await fakeModels(page, () => mode);
  await page.goto('/#settings');
  await expect(fixed(page)).toContainText('loading', T);
  await page.waitForTimeout(FOLLOW_MS);
  mode = 'down';
  await expect(page.locator('#set-status')).toContainText(/reach the server/, T);
  await page.waitForTimeout(DOWN_MS);
  mode = 'ready';
  await expect(page.locator('#set-status')).toHaveText('', T);
  await expect(fixed(page)).toHaveText(/ready/, T);
});

test('W3 a failed refresh message is cleared by a later successful reload', async ({ page, request }) => {
  let mode = 'loading', fail = false;
  await fakeModels(page, () => mode);
  await page.route('**/api/settings', (r) => (fail && r.request().method() === 'GET' ? r.abort() : r.fallback()));
  await page.goto('/#settings');
  await expect(fixed(page)).toContainText('loading', T);
  await page.waitForTimeout(FOLLOW_MS);
  fail = true; mode = 'ready';
  await expect(page.locator('#set-status')).toContainText("Couldn't refresh the page", T);
  fail = false;
  await toggle(request, page, 'mock-cloned');
  await expect(page.locator('#set-status')).toHaveText('', T);
});

test('W4 an engine error is shown in its own block (naming it), not in the status line, and goes when it is ready', async ({ page }) => {
  let mode = 'loading';
  await fakeModels(page, () => mode);
  await page.goto('/#settings');
  await expect(fixed(page)).toContainText('loading', T);
  await page.waitForTimeout(FOLLOW_MS);
  mode = 'error';
  await expect(fixed(page)).toContainText('Mock-fixed reported: out of memory', T); // the nit: it names the engine
  await expect(page.locator('#set-status')).not.toContainText('out of memory');
  const btn = page.locator('#sb-btn-mock-fixed');
  await expect(btn).toContainText('Load model', T);
  mode = 'ready';
  await btn.click();
  await expect(fixed(page)).not.toContainText('out of memory', T);
  await expect(page.locator('#set-status')).toHaveText('');
});

test('W5 a failed re-entry load message is cleared by a successful Settings redraw', async ({ page, request }) => {
  let down = false;
  await page.route('**/api/settings', (r) => (down && r.request().method() === 'GET' ? r.abort() : r.fallback()));
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  await expect(page.locator('#settings-form')).not.toHaveAttribute('aria-busy', 'true', T);
  await page.evaluate(() => { location.hash = '#voices'; });
  down = true;
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  down = false;
  await toggle(request, page, 'mock-cloned');
  await expect(page.locator('#set-status')).toHaveText('', T);
});

test('R1 a change that lands between the two reads of a reload cannot leave a switch wrong', async ({ page, request }) => {
  let slow = false;
  await page.route('**/api/config', async (r) => { if (slow) await new Promise((res) => setTimeout(res, 1500)); return r.fallback(); });
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  await expect(page.locator('#settings-form')).not.toHaveAttribute('aria-busy', 'true', T);
  slow = true;
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  await page.waitForResponse((r) => r.url().endsWith('/api/engines'), T);
  await request.patch('/api/models/mock-cloned', { data: { enabled: false } }); // lands after the reload read the engines
  await expect(page.locator('#set-on-mock-cloned')).not.toBeChecked(T);
  await request.patch('/api/models/mock-cloned', { data: { enabled: true } }); // and is undone
  slow = false;
  await expect(page.locator('#set-on-mock-cloned')).toBeChecked(T); // never stuck Off
  await request.patch('/api/models/mock-fixed', { data: { enabled: true } });
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked(T);
});

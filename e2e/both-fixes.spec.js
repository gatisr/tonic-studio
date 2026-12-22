const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

// Review fixes of the status banner / bar, job cards, text-rule notices, Settings and the Voices page.
// Each test creates the state it needs and puts it back: this file passes alone and in any order.
const bar = (page, engine) => page.locator(`#statusbar [data-engine="${engine}"]`);
const job = async (request, voice, steps) => (await (await request.post('/api/jobs', { data: { text: 'Hello there.', voice, lang: 'en', steps, throttle_ms: 0 } })).json()).id;

test('the loading banner names only the default engine', async ({ page }) => {
  await page.route('**/api/config', async (route) => route.fulfill({ json: { ...(await (await route.fetch()).json()), engine_status: 'loading' } }));
  await page.goto('/');
  await expect(page.locator('#engine-banner')).toContainText('Loading Mock…');
  await expect(page.locator('#engine-banner')).not.toContainText('Mock-cloned');
});

test('the Load/Unload buttons name their engine and keep the focus after the bar is redrawn', async ({ page, request }) => {
  await page.goto('/');
  await expect(page.locator('#statusbar summary')).toHaveText(['Details Mock', 'Details Mock-cloned', 'Details Mock-fixed']);
  try {
    await page.getByRole('button', { name: 'Unload model Mock-cloned' }).click();
    await expect(page.getByRole('button', { name: 'Load model Mock-cloned' })).toBeFocused();
    await page.getByRole('button', { name: 'Load model Mock-cloned' }).click();
    await expect(page.getByRole('button', { name: 'Unload model Mock-cloned' })).toBeFocused();
  } finally { await request.post('/api/models/mock-cloned/load'); }
  await expect(bar(page, 'mock-cloned')).toContainText('● ready');
});

test('document cards show the voice engine even when the page opens on Voices before the styles load', async ({ page, request }) => {
  const id = await job(request, 'M1', 3);
  try {
    await page.route('**/v1/styles', async (route) => { await new Promise((r) => setTimeout(r, 800)); await route.continue(); });
    await page.goto('/#voices');
    await expect(page.locator(`#job-${id} .meta`)).toContainText('voice M1 (Mock)');
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('a document card of an engine without steps does not show them', async ({ page, request }) => {
  const id = await job(request, 'xx-female', 1);
  try {
    await page.goto('/');
    await expect(page.locator(`#job-${id} .meta`)).toContainText('(Mock-fixed)');
    await expect(page.locator(`#job-${id} .meta`)).not.toContainText('step');
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('an engine whose rules are off gets the ⓘ on the rules page and in Settings', async ({ page, request }) => {
  try {
    await page.goto('/#normalizers');
    await expect(page.locator('#norm-apply .info')).toHaveCount(0);
    await page.locator('#norm-apply input[data-engine="mock"]').uncheck();
    await expect(page.locator('#norm-apply .info')).toHaveAttribute('aria-label', /Mock reads numbers and abbreviations poorly/);
    await page.locator('#norm-apply input[data-engine="mock-cloned"]').uncheck();
    await expect(page.locator('#norm-apply .info')).toHaveCount(1); // OmniVoice copes without them
    await page.goto('/#settings');
    await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toBeAttached(); // the voices are known
    await expect(page.locator('#set-rules-mock-why')).toContainText('Mock reads numbers and abbreviations poorly');
    await expect(page.locator('#set-rules-mock-cloned-why')).toBeHidden();
    await page.locator('#set-rules-mock').check();
    await expect(page.locator('#set-rules-mock-why')).toBeHidden();
  } finally { for (const e of ['mock', 'mock-cloned']) await request.patch(`/api/models/${e}`, { data: { text_rules: true } }); }
});

test('a hidden idle-minutes field is never sent', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toBeAttached(); // the voices are known
  await page.locator('#set-mode-mock').selectOption('idle');
  await page.locator('#set-idle-mock').fill('0'); // invalid, then hidden again
  await page.locator('#set-mode-mock').selectOption('pinned');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
});

test('the Voices page shows the other sections when there is no styles engine', async ({ page }) => {
  await page.route('**/api/engines', async (route) => route.fulfill({ json: (await (await route.fetch()).json()).filter((e) => e.voice_kind !== 'styles') }));
  await page.goto('/#voices');
  await expect(page.locator('#bi-lang')).toBeVisible();
});

test('the Load button keeps the focus through a slow load (Model busy) and gets it back when ready', async ({ page }) => {
  let state = 'unloaded';
  await page.route('**/api/models', async (route) => {
    const models = await (await route.fetch()).json();
    await route.fulfill({ json: models.map((m) => (m.engine === 'mock-cloned' ? { ...m, state } : m)) });
  });
  await page.route('**/api/models/mock-cloned/load', (route) => route.fulfill({ status: 204 }));
  await page.goto('/');
  const load = page.getByRole('button', { name: 'Load model Mock-cloned' });
  await load.click();
  state = 'loading';
  await expect(bar(page, 'mock-cloned').locator('button')).toBeDisabled(); // "Model busy"
  await page.waitForTimeout(2600); // a poll with the same markup
  state = 'ready';
  await expect(page.getByRole('button', { name: 'Unload model Mock-cloned' })).toBeFocused();
});

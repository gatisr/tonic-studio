const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { createVoice, deleteVoice } = require('./helpers');

test.describe.configure({ mode: 'serial' });
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true });
  await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } });
};
test.beforeEach(allOn);
test.afterAll(async ({ request }) => { await allOn({ request }); });

// The saved default voice's engine is already off when Settings opens: the label and the engine are named, not the raw id.
test('Settings opened with the default voice engine already off names the voice and its engine', async ({ page, request }) => {
  const id = await createVoice(request, 'Anna', 'lv', 'mock-cloned');
  await request.patch('/api/settings', { data: { default_voice: id } });
  await patch(request, 'mock-cloned', { enabled: false });
  await page.goto('/#settings');
  await expect(page.locator('#set-voice')).toHaveValue(id);
  const text = await page.locator('#set-voice option:checked').textContent();
  expect(text).toMatch(/^Anna · Mock-cloned \(turned off — .+ is used meanwhile\)$/);
  expect(text).not.toContain(id);
  await deleteVoice(request, id);
});

test('the same with a built-in voice of the off engine', async ({ page, request }) => {
  const fixed = (await (await request.get('/v1/styles')).json()).styles.find((s) => s.engine === 'mock-fixed');
  await request.patch('/api/settings', { data: { default_voice: fixed.name } });
  await patch(request, 'mock-fixed', { enabled: false });
  await page.goto('/#settings');
  await expect(page.locator('#set-voice')).toHaveValue(fixed.name);
  expect(await page.locator('#set-voice option:checked').textContent()).toMatch(new RegExp(`^${fixed.label} · Mock-fixed \\(turned off`));
});

// The action worked but reading the page again failed: the page says so instead of claiming success with stale lists.
test('a failed refresh after a successful action is shown', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.route('**/api/settings', (route) => route.abort());
  const errors = [];
  page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(page.locator('#set-status')).toContainText("Couldn't refresh the page:");
  expect(errors.filter((e) => !e.startsWith('Failed to load resource'))).toEqual([]);
});

// Entering Settings again while an engine is still starting must not stack another polling loop.
test('one status poll loop per loading engine, however often Settings is entered', async ({ page, request }) => {
  let polls = 0;
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch(), list = await res.json();
    polls++;
    for (const m of list) if (m.engine === 'mock-fixed') m.state = 'loading'; // never ends: only leaving Settings stops the loop
    await route.fulfill({ response: res, json: list });
  });
  const measure = async (entries) => {
    await page.goto('/#files');
    await page.waitForTimeout(1200); // an old loop notices it is not on Settings
    for (let i = 0; i < entries; i++) { await page.goto('/#files'); await page.goto('/#settings'); }
    await page.waitForTimeout(800); // each entry's own reads (engines, models, settings) are done: only loops are counted
    polls = 0;
    await page.waitForTimeout(2500);
    return polls;
  };
  const once = await measure(1), many = await measure(4);
  expect(many).toBeLessThanOrEqual(once + 3); // stacked loops would add about 5 polls per entry
  await page.goto('/#files');
  await page.waitForTimeout(1200);
  polls = 0;
  await page.waitForTimeout(1500);
  expect(polls).toBeLessThanOrEqual(3); // only the status bar's own polling is left
});

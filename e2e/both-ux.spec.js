const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { createVoice, deleteVoice, warmUp } = require('./helpers');

// UX review: form hints, text-rule switches, status chips, settings, about, document cards (two engines).
test.describe.configure({ mode: 'serial' });
let voiceId;
test.beforeAll(async ({ request }) => { voiceId = await createVoice(request, 'Anna'); await warmUp(request, 'M1', voiceId); });
test.afterAll(async ({ request }) => { await deleteVoice(request, voiceId); });
const ready = async (page, path = '/') => { await page.goto(path); await expect(page.locator('#voice option')).toHaveCount(5); };
const bar = (page, engine) => page.locator(`#statusbar [data-engine="${engine}"]`);

test('a hint under Voice names the engine; the summary and hints follow the engine', async ({ page }) => {
  await ready(page);
  await page.locator('#advanced > summary').click();
  await expect(page.locator('#voice-hint')).toHaveText('Mock · style · fast');
  await expect(page.locator('#adv-summary')).toContainText('1.00×');
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#voice-hint')).toHaveText('Mock-cloned · cloned voice · slower · no speed control');
  await expect(page.locator('#adv-summary')).toContainText('16 steps');
  await expect(page.locator('#adv-summary')).not.toContainText('×'); // no speed to show
  await expect(page.locator('#speed-hint')).toHaveText('');
  await expect(page.locator('#steps-hint')).toContainText('the default (16) conversion time'); // relative to this engine, not the server's 2
  await page.locator('#steps').fill('32');
  await expect(page.locator('#steps-hint')).toContainText('2.0× the default (16)');
});

test('the language filter sits beside the select and does not move it', async ({ page }) => {
  await ready(page);
  const select = page.locator('#lang'), filter = page.locator('.lang-q[data-for="lang"]');
  await expect(filter).toBeVisible(); // Supertonic has 30+ languages too
  const before = await select.boundingBox();
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#voice-hint')).toContainText('Mock-cloned');
  const [f, s] = [await filter.boundingBox(), await select.boundingBox()];
  expect(Math.abs(f.y - s.y)).toBeLessThan(4);
  expect(f.x + f.width).toBeLessThanOrEqual(s.x + 1);
  expect(Math.abs(s.y - before.y)).toBeLessThan(4);
});

test('the top pill says the server is ready', async ({ page }) => {
  await ready(page);
  await expect(page.locator('#engine')).toHaveText('Server ready');
});

test('each engine has one chip with dot, state, mode and speed; narrow screens fold the details', async ({ page }) => {
  await ready(page);
  await expect(page.locator('#statusbar .sb-engine')).toHaveCount(3);
  await expect(bar(page, 'mock')).toContainText('Mock');
  await expect(bar(page, 'mock')).toContainText('pinned');
  await expect(bar(page, 'mock')).toContainText('real time');
  await expect(bar(page, 'mock').locator('details')).toHaveJSProperty('open', true);
  await expect(bar(page, 'mock').locator('summary')).toBeHidden();
  await expect(bar(page, 'mock')).not.toContainText('Worker'); // no worker process
  await page.setViewportSize({ width: 420, height: 800 });
  await expect(bar(page, 'mock').locator('details')).toHaveJSProperty('open', false);
  await expect(bar(page, 'mock').locator('summary')).toBeVisible();
  await expect(bar(page, 'mock')).toContainText('● ready');
  await bar(page, 'mock').locator('summary').click();
  await expect(bar(page, 'mock')).toContainText('pinned');
});

test('the rules page switches text rules per engine at once', async ({ page, request }) => {
  await page.goto('/#normalizers');
  const boxes = page.locator('#norm-apply input');
  await expect(boxes).toHaveCount(3);
  await expect(page.locator('#norm-apply')).toContainText('Mock-cloned');
  const first = boxes.first();
  await expect(first).toBeChecked();
  try {
    await first.uncheck();
    await expect(page.locator('#norm-apply-status')).toHaveText('Text rules off for Mock.');
    expect((await (await request.get('/api/models')).json()).find((m) => m.engine === 'mock').text_rules).toBe(false);
    await expect(page.locator('#norm-source-why')).toContainText('Mock reads numbers and abbreviations poorly without the rules.');
  } finally { await request.patch('/api/models/mock', { data: { text_rules: true } }); }
  await page.reload();
  await expect(boxes.first()).toBeChecked();
});

test('a failed switch is undone and says so', async ({ page }) => {
  await page.route('**/api/models/mock', (route) => (route.request().method() === 'PATCH' ? route.fulfill({ status: 400, json: { error: 'no' } }) : route.continue()));
  await page.goto('/#normalizers');
  await page.locator('#norm-apply input').first().click(); // not uncheck(): the instant 400 can flip the box back before uncheck() verifies it
  await expect(page.locator('#norm-apply-status')).toContainText('Couldn\'t change it for Mock');
  await expect(page.locator('#norm-apply input').first()).toBeChecked();
});

test('settings: engine names, state, idle minutes only for idle, rules link, Whisper open', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await expect(page.locator('.set-engine legend').first()).toContainText('Mock');
  await expect(page.locator('.set-engine legend .set-state').first()).toContainText('ready');
  await expect(page.locator('#set-idle-mock')).toBeHidden();
  await page.locator('#set-mode-mock').selectOption('idle');
  await expect(page.locator('#set-idle-mock')).toBeVisible();
  await expect(page.locator('label[for="set-idle-mock"]')).toContainText('Unload after');
  await expect(page.locator('label:has(#set-rules-mock)')).toContainText('Apply text rules');
  await expect(page.locator('.set-engine a[href="#normalizers"]').first()).toBeVisible();
  await expect(page.locator('#set-whisper')).toHaveJSProperty('open', true);
  await expect(page.locator('#set-whisper-h')).toHaveText('Speech recognition for Mock-cloned voice cloning (optional)');
});

test('about lists the engines and counts the voices', async ({ page }) => {
  await page.goto('/#about');
  await expect(page.locator('#about-engines li')).toHaveCount(3);
  await expect(page.locator('#about-engines')).toContainText('clones a voice');
  await expect(page.locator('#about-engines')).toContainText('Mock-fixed: built-in voices');
  await expect(page.locator('#about-facts')).toContainText('2 styles · 1 cloned · 2 built-in');
});

test('a document card names the voice with its engine, the language and the steps', async ({ page, request }) => {
  const make = async (voice) => (await (await request.post('/api/jobs', { data: { text: 'Hello there.', voice, lang: 'lv', steps: 3, throttle_ms: 0 } })).json()).id;
  const id = await make('M1');
  try {
    await page.goto('/');
    await expect(page.locator(`#job-${id} .meta`)).toHaveText('voice M1 (Mock) · Latvian (lv) · 3 steps · 96 kbps');
  } finally { await request.delete(`/api/jobs/${id}`); }
});

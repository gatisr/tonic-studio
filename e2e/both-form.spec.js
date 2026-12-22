const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { createVoice, deleteVoice } = require('./helpers');
const sineWav = require('./wav');

test.describe.configure({ mode: 'serial' });
let voiceId;
test.beforeAll(async ({ request }) => { voiceId = await createVoice(request, 'Anna'); });
test.afterAll(async ({ request }) => { await deleteVoice(request, voiceId); });

const open = async (page) => { await page.goto('/'); await page.locator('#advanced > summary').click(); await expect(page.locator('#voice option')).toHaveCount(5); };

test('the voice picker groups voices by engine', async ({ page }) => {
  await open(page);
  await expect(page.locator('#voice optgroup')).toHaveCount(3);
  await expect(page.locator('#voice optgroup').first()).toHaveAttribute('label', 'Your voices'); // first
  await expect(page.locator('#voice optgroup[label="Mock"] option')).toHaveText(['F1', 'M1']);
  await expect(page.locator('#voice optgroup[label="Your voices"] option')).toHaveText(['Anna · Mock-cloned']);
});

test('switching the voice switches steps and speed with the engine', async ({ page }) => {
  await open(page);
  await page.locator('#voice').selectOption('M1');
  await expect(page.locator('#steps')).toHaveAttribute('max', '50');
  await expect(page.locator('#steps')).toHaveValue('2'); // the server's default_steps for the default engine
  await expect(page.locator('#speed')).toBeEnabled();
  await expect(page.locator('#speed-why')).toBeHidden();

  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#steps')).toHaveAttribute('min', '4');
  await expect(page.locator('#steps')).toHaveAttribute('max', '32');
  await expect(page.locator('#steps')).toHaveValue('16'); // the engine's own default
  await expect(page.locator('#steps-range')).toHaveText('(4–32)');
  await expect(page.locator('#speed')).toBeDisabled();
  await expect(page.locator('#speed-why')).toContainText('no speed control');
  await expect(page.locator('#speed-why .info')).toHaveAttribute('title', /natural pace/);

  await page.locator('#voice').selectOption('M1');
  await expect(page.locator('#steps')).toHaveValue('2');
  await expect(page.locator('#speed')).toBeEnabled();
  await expect(page.locator('#speed-why')).toBeHidden();
});

test('languages follow the voice; an unavailable language is replaced with a notice', async ({ page }) => {
  await open(page);
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#lang option').first()).toHaveText(/English/);
  await expect(page.locator('#lang option').nth(1)).toHaveText(/Latvian/);
  await page.locator('.lang-q[data-for="lang"]').fill('Testish 77');
  await expect(page.locator('#lang option')).toHaveCount(2); // the match and the current pick
  await page.locator('#lang').selectOption({ label: 'Testish 77 (x077)' });
  await expect(page.locator('#lang-why')).toBeHidden();

  await page.locator('#voice').selectOption('M1');
  await expect(page.locator('#lang')).toHaveValue('en');
  await expect(page.locator('#lang-why')).toContainText('Testish 77 (x077) is not available for Mock; switched to English (en).');
  await page.locator('#lang').selectOption('lv');
  await expect(page.locator('#lang-why')).toBeHidden();
});

test('the built-in rules notice follows the engine flag', async ({ page }) => {
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-reset')).toBeEnabled();
  await expect(page.locator('#norm-source-why')).toBeHidden();
  await page.route('**/api/engines', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((e) => ({ ...e, builtin_rules: false })) });
  });
  await page.reload();
  await expect(page.locator('#norm-source-why')).toContainText('does not use the built-in rules');
  await expect(page.locator('#norm-reset')).toBeDisabled();
});

test('a reload keeps the remembered language and steps of a voice of the other engine', async ({ page }) => {
  await page.addInitScript((id) => { localStorage.setItem('form:voice', id); localStorage.setItem('form:lang', 'x005'); localStorage.setItem('form:steps', '20'); }, voiceId);
  await page.goto('/');
  await expect(page.locator('#voice')).toHaveValue(voiceId);
  await expect(page.locator('#lang')).toHaveValue('x005');
  await expect(page.locator('#steps')).toHaveValue('20');
  await expect(page.locator('#lang-why')).toBeHidden();
});

test('the saved default voice and language fill an empty form', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: voiceId, default_lang: 'x005' } });
  try {
    await page.goto('/');
    await expect(page.locator('#voice')).toHaveValue(voiceId);
    await expect(page.locator('#lang')).toHaveValue('x005');
    await expect(page.locator('#lang-why')).toBeHidden();
  } finally { await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } }); }
});

test('a remembered voice without a remembered language uses the default language', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: 'M1', default_lang: 'x005' } });
  try {
    await page.addInitScript((id) => localStorage.setItem('form:voice', id), voiceId);
    await page.goto('/');
    await expect(page.locator('#voice')).toHaveValue(voiceId);
    await expect(page.locator('#lang')).toHaveValue('x005');
  } finally { await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } }); }
});

test('a file language the engine lacks keeps the pick, with a notice', async ({ page }) => {
  await open(page);
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await page.locator('.lang-q[data-for="lang"]').fill('Testish 77');
  await page.locator('#lang').selectOption('x077');
  await page.locator('.lang-q[data-for="lang"]').fill('');
  await page.route('**/api/parse', (route) => route.fulfill({ json: { title: 'T', author: 'A', lang: 'lv', chapters: [] } }));
  await page.locator('#tab-file').click();
  await page.evaluate(() => { window.switched = 0; document.querySelector('#lang').addEventListener('langswitch', () => window.switched++); });
  await page.locator('#file').setInputFiles({ name: 'b.txt', mimeType: 'text/plain', buffer: Buffer.from('Labdien.') });
  await expect(page.locator('#lang')).toHaveValue('lv');
  expect(await page.evaluate(() => window.switched)).toBeGreaterThan(0); // the voice groups follow the file's language
  await page.locator('#voice').selectOption('M1');
  await page.locator('#tab-paste').click();
  await expect(page.locator('#lang')).toHaveValue('lv'); // x077 is not a language of mock: not an empty select
  await expect(page.locator('#lang-why')).toContainText('not available for Mock');
});

test('a Settings save keeps the engine of the selected voice', async ({ page }) => {
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((m) => ({ ...m, text_rules: m.engine !== 'mock-cloned' })) });
  });
  await open(page);
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#voice-why')).toBeVisible();
  await page.locator('#steps').fill('30');
  await page.goto('/#settings');
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.goto('/#');
  await expect(page.locator('#voice-why')).toBeVisible(); // the notice still follows Anna's engine
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#steps')).toHaveValue('30');
});

test('a failed Load re-enables the statusbar button', async ({ page }) => {
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((m) => ({ ...m, state: 'error', error: 'boom' })) });
  });
  await page.route('**/api/models/*/load', (route) => route.fulfill({ status: 500, json: { detail: 'no' } }));
  await page.goto('/');
  const btn = page.locator('#statusbar button[data-act="load"]').first();
  await btn.click();
  await expect(btn).toBeEnabled();
});

test('a file language is found even while the language filter narrows the list', async ({ page }) => {
  await open(page);
  await page.locator('#voice').selectOption({ label: 'Anna · Mock-cloned' });
  await page.locator('.lang-q[data-for="lang"]').fill('Testish 77');
  await page.route('**/api/parse', (route) => route.fulfill({ json: { title: 'T', author: 'A', lang: 'lv', chapters: [] } }));
  await page.locator('#tab-file').click();
  await page.locator('#file').setInputFiles({ name: 'b.txt', mimeType: 'text/plain', buffer: Buffer.from('Labdien.') });
  await expect(page.locator('#lang')).toHaveValue('lv');
  await expect(page.locator('#file-info')).toContainText('Latvian');
});

test('a busy model keeps its statusbar button disabled across polls', async ({ page }) => {
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((m) => ({ ...m, state: 'loading' })) });
  });
  await page.goto('/');
  const btn = page.locator('#statusbar [data-engine="mock-cloned"] button');
  await expect(btn).toBeDisabled();
  await page.waitForTimeout(4500); // two polls with the same markup
  await expect(btn).toBeDisabled();
});

// Voice changes are driven by keyboard input: the change listener ignores untrusted events.
const pickVoice = async (page, name) => { await page.locator('#voice').focus(); await page.keyboard.type(name); await page.keyboard.press('Tab'); };
const stored = (page, k) => page.evaluate((key) => localStorage.getItem(key), k);

test('steps stored for the previous voice do not leak into the next voice after a reload', async ({ page }) => {
  await open(page);
  await pickVoice(page, 'M1');
  await page.locator('#steps').fill('20'); await page.keyboard.press('Tab');
  await pickVoice(page, 'Ann');
  await expect(page.locator('#steps')).toHaveValue('16');
  expect(await stored(page, 'form:steps')).toBe('16');
  await page.reload(); await page.locator('#advanced > summary').click();
  await expect(page.locator('#voice')).toHaveValue(voiceId);
  await expect(page.locator('#steps')).toHaveValue('16');
  await page.locator('#steps').fill('20'); await page.keyboard.press('Tab');
  await pickVoice(page, 'M1');
  await expect(page.locator('#steps')).toHaveValue('2');
  expect(await stored(page, 'form:steps')).toBe('2');
  await page.reload(); await page.locator('#advanced > summary').click();
  await expect(page.locator('#steps')).toHaveValue('2');
});

test('the speed of the previous voice does not come back after a reload', async ({ page }) => {
  await open(page);
  await pickVoice(page, 'M1');
  await page.locator('#speed').fill('1.5'); await page.keyboard.press('Tab');
  await pickVoice(page, 'Ann');
  await pickVoice(page, 'M1');
  const def = await page.locator('#speed').inputValue();
  expect(def).not.toBe('1.5');
  expect(await stored(page, 'form:speed')).toBe(def);
  await page.reload(); await page.locator('#advanced > summary').click();
  await expect(page.locator('#speed')).toHaveValue(def);
});

test('the Studio default steps are the default of the steps hint on the default engine', async ({ page }) => {
  await open(page);
  await expect(page.locator('#steps')).toHaveValue('2');
  await expect(page.locator('#steps-hint')).toContainText('the default (2) conversion time');
});

test('values stored for a voice that is gone are not applied to the default voice', async ({ page }) => {
  await page.addInitScript(() => { if (!localStorage.getItem('seeded')) { localStorage.setItem('seeded', '1'); localStorage.setItem('form:voice', 'Gone'); localStorage.setItem('form:steps', '20'); localStorage.setItem('form:speed', '1.5'); } });
  await open(page);
  await expect(page.locator('#steps')).toHaveValue('2');
  await expect(page.locator('#speed')).not.toHaveValue('1.5');
  expect(await stored(page, 'form:steps')).toBe('2');
  expect(await stored(page, 'form:voice')).toBe(await page.locator('#voice').inputValue());
});

test('a preview takes over from the document player even if that started during the synthesis', async ({ page }) => {
  await page.route('**/api/preview', async (route) => { await new Promise((r) => setTimeout(r, 600)); await route.fulfill({ body: sineWav(1), contentType: 'audio/wav' }); });
  await open(page);
  await page.locator('#preview-btn').click();
  await page.evaluate(async (b64) => { const a = document.getElementById('audio'); a.src = `data:audio/wav;base64,${b64}`; await a.play(); }, sineWav(30).toString('base64'));
  await expect(page.locator('#preview-audio')).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.getElementById('audio').paused)).toBe(true);
});

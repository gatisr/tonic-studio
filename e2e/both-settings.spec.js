const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const { createVoice, deleteVoice, warmUp } = require('./helpers');

test.describe.configure({ mode: 'serial' });
let voiceId;
let snap;
// The server is shared by every test: each leaves it as it found it.
test.beforeAll(async ({ request }) => {
  snap = { settings: await (await request.get('/api/settings')).json(), models: await (await request.get('/api/models')).json() };
  voiceId = await createVoice(request, 'Anna');
  await warmUp(request, 'M1', voiceId);
});
test.afterAll(async ({ request }) => {
  await deleteVoice(request, voiceId);
  const s = snap.settings;
  await request.patch('/api/settings', { data: { ...Object.fromEntries(Object.entries(s).map(([k, v]) => [k, v ?? ''])) } });
  for (const m of snap.models) await request.patch(`/api/models/${m.engine}`, { data: { mode: m.mode, idle_minutes: m.idle_minutes } });
});

// Wait until the voice groups (built-in, styles, cloned) are in the list.
const openSettings = async (page) => { await page.goto('/#settings'); await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1); };
const bar = (page, engine) => page.locator(`#statusbar [data-engine="${engine}"]`);

test('the resource bar shows both engines, each with Load and Unload', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#statusbar')).toContainText(/Server\s+\d+%\s+CPU\s+·\s+\d+\s+MB/);
  for (const name of ['mock', 'mock-cloned']) {
    await expect(bar(page, name)).toContainText('● ready');
    await expect(bar(page, name)).toContainText('real time');
  }
  await bar(page, 'mock-cloned').getByRole('button', { name: 'Unload model' }).click();
  await expect(bar(page, 'mock-cloned')).toContainText('○ unloaded');
  await expect(bar(page, 'mock')).toContainText('● ready'); // the other engine is untouched
  await bar(page, 'mock-cloned').getByRole('button', { name: 'Load model' }).click();
  await expect(bar(page, 'mock-cloned')).toContainText('● ready');
  await page.goto('/#settings');
  await expect(page.locator('#statusbar')).toContainText('MB');
});

test('model mode and idle minutes are per engine', async ({ page }) => {
  await openSettings(page);
  await page.locator('#set-mode-mock-cloned').selectOption('idle');
  await page.locator('#set-idle-mock-cloned').fill('7');
  await expect(page.locator('#set-idle-mock')).toBeHidden(); // only the idle mode shows its minutes
  await expect(page.locator('#set-idle-mock-cloned')).toBeVisible();
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.reload();
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await expect(page.locator('#set-mode-mock-cloned')).toHaveValue('idle');
  await expect(page.locator('#set-idle-mock-cloned')).toHaveValue('7');
  await expect(page.locator('#set-mode-mock')).toHaveValue('pinned');
  await page.locator('#set-idle-mock-cloned').fill('0');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toContainText('idle_minutes');
});

test('the text rules switch works for every engine that allows it and is explained for one that does not', async ({ page }) => {
  await page.route('**/api/engines', async (route) => { // a fixed-rules engine: neither mock engine is one any more
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((e) => (e.name === 'mock' ? { ...e, rules_optional: false } : e)) });
  });
  await page.goto('/#settings');
  await expect(page.locator('#set-voice option', { hasText: 'xx · female' })).toBeAttached(); // the voices are known
  await expect(page.locator('#set-rules-mock')).toBeDisabled();
  await expect(page.locator('#set-rules-mock-why')).toContainText('always applies the text rules');
  await expect(page.locator('#set-rules-mock-why .info')).toBeVisible();
  await page.unroute('**/api/engines');
  await page.reload();
  await expect(page.locator('#set-voice option', { hasText: 'xx · female' })).toBeAttached();
  await expect(page.locator('#set-rules-mock')).toBeEnabled(); // real Supertonic can switch its rules off too
  await expect(page.locator('#set-rules-mock-why')).toBeHidden();
  const box = page.locator('#set-rules-mock-cloned');
  await expect(box).toBeEnabled();
  await expect(box).toBeChecked(); // on by default
  await box.uncheck();
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.reload();
  await expect(page.locator('#set-voice option', { hasText: 'xx · female' })).toBeAttached();
  await expect(box).not.toBeChecked();
  await box.check();
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.reload();
  await expect(page.locator('#set-voice option', { hasText: 'xx · female' })).toBeAttached();
  await expect(box).toBeChecked();
});

test('default voice (all engines) and default language (of its engine)', async ({ page }) => {
  await openSettings(page);
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await page.locator('#set-voice').selectOption({ label: 'Anna · Mock-cloned' });
  await expect(page.locator('#set-lang option', { hasText: 'Testish 5 (x005)' })).toHaveCount(1); // the cloning engine's languages
  await page.locator('#set-lang').selectOption('x005');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.reload();
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await expect(page.locator('#set-voice')).toHaveValue(voiceId);
  await expect(page.locator('#set-lang')).toHaveValue('x005');
  await page.locator('#set-voice').selectOption('M1');
  await expect(page.locator('#set-lang option', { hasText: 'Testish 6' })).toHaveCount(0); // not a language of mock
  await expect(page.locator('#set-lang option:checked')).toContainText('not a language of this voice'); // the chosen one stays
  await page.locator('#set-voice').selectOption('');
  await page.locator('#set-lang').selectOption('');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
});

test('whisper settings persist and the test reports an unreachable server', async ({ page }) => {
  await openSettings(page);
  await page.locator('#set-wkind').selectOption('openai');
  await page.locator('#set-wurl').fill('http://127.0.0.1:9/v1/audio/transcriptions');
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  await page.reload();
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(1);
  await expect(page.locator('#set-wkind')).toHaveValue('openai');
  await expect(page.locator('#set-wurl')).toHaveValue('http://127.0.0.1:9/v1/audio/transcriptions');
  await page.locator('#set-wtest').click();
  await expect(page.locator('#set-status')).toContainText(/not reachable/);
  await page.locator('#set-wkind').selectOption('wyoming');
  await expect(page.locator('#set-wmodel')).toBeDisabled();
  await expect(page.locator('#set-wmodel-why')).toContainText('OpenAI-compatible');
});

// A fake /api/models answer, so the bar can be shown in states the mock never reaches.
const fakeModels = (page, change) => page.route('**/api/models', async (route) => {
  if (route.request().method() !== 'GET') return route.continue();
  const models = await (await route.fetch()).json();
  change(models.find((m) => m.engine === 'mock-cloned'));
  await route.fulfill({ json: models });
});

test('the bar shows the text of a model error', async ({ page }) => {
  await fakeModels(page, (m) => Object.assign(m, { state: 'error', error: 'weights file is missing' }));
  await page.goto('/');
  await expect(bar(page, 'mock-cloned')).toContainText('weights file is missing');
});

test('the countdown ticks without replacing the Unload button', async ({ page }) => {
  let left = 600;
  await fakeModels(page, (m) => Object.assign(m, { mode: 'idle', idle_left_s: left-- }));
  await page.goto('/');
  await expect(bar(page, 'mock-cloned')).toContainText('unloads after');
  const button = await bar(page, 'mock-cloned').getByRole('button', { name: 'Unload model' }).elementHandle();
  const text = await bar(page, 'mock-cloned').textContent();
  await expect(bar(page, 'mock-cloned')).not.toHaveText(text); // the countdown moved on
  expect(await button.evaluate((b) => b.isConnected)).toBe(true);
});

test('saving unrelated settings does not reload a model the user unloaded', async ({ page, request }) => {
  await request.post('/api/models/mock-cloned/unload');
  await request.patch('/api/settings', { data: { whisper_kind: 'wyoming', whisper_url: 'tcp://127.0.0.1:10300' } }); // #set-wlang is disabled while Whisper is off
  try {
    await openSettings(page);
    await page.locator('#set-wlang').fill('lv');
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.');
    await page.waitForTimeout(500);
    expect((await (await request.get('/api/models')).json()).find((m) => m.engine === 'mock-cloned').state).toBe('unloaded');
  } finally { await request.post('/api/models/mock-cloned/load'); await request.patch('/api/settings', { data: { whisper_kind: '', whisper_url: '', whisper_language: '' } }); }
  await expect.poll(async () => (await (await request.get('/api/models')).json()).find((m) => m.engine === 'mock-cloned').state).toBe('ready');
});

test('a saved default voice survives Save while the voice list is empty', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: voiceId } });
  await page.route('**/v1/styles', (route) => route.fulfill({ json: { styles: [] } }));
  await page.goto('/#settings');
  await expect(page.locator(`#set-voice option[value="${voiceId}"]`)).toHaveCount(1);
  await page.locator('#set-save').click();
  await expect(page.locator('#set-status')).toHaveText('Saved.');
  expect((await (await request.get('/api/settings')).json()).default_voice).toBe(voiceId);
  await request.patch('/api/settings', { data: { default_voice: '' } });
});

test('Automatic offers the languages of the first engine, not of the saved voice', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: voiceId } });
  await openSettings(page);
  await page.locator('#set-voice').selectOption('');
  await expect(page.locator('#set-lang option', { hasText: 'Testish 5' })).toHaveCount(0);
  await request.patch('/api/settings', { data: { default_voice: '' } });
});

test('Save sends only what changed: a saved language the list cannot show survives', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: '', default_lang: 'x005', whisper_kind: 'wyoming', whisper_url: 'tcp://127.0.0.1:10300', whisper_language: '' } }); // x005 is not a language of the first engine
  try {
    await openSettings(page);
    await expect(page.locator('#set-lang')).toHaveValue('x005'); // shown as its own option, not as Automatic
    const sent = [];
    await page.route('**/api/settings', (route) => { if (route.request().method() === 'PATCH') sent.push(route.request().postDataJSON()); return route.continue(); });
    await page.locator('#set-wlang').fill('de');
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.');
    expect(sent).toEqual([{ whisper_language: 'de' }]);
    expect((await (await request.get('/api/settings')).json()).default_lang).toBe('x005');
  } finally { await request.patch('/api/settings', { data: { default_lang: '', whisper_language: '' } }); }
});

test('the rules page and the form say when text rules are switched off for an engine', async ({ page }) => {
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((m) => ({ ...m, text_rules: false })) });
  });
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-source-why')).toContainText('Text rules are switched off for Mock in Settings');
  await expect(page.locator('#norm-source-why')).toContainText('Mock reads numbers and abbreviations poorly'); // the styles engine
  await page.goto('/');
  await expect(page.locator('#voice-why')).toContainText('Text rules are switched off for Mock in Settings');
});

test('an engine PATCH sends only the changed field, never a stale mode', async ({ page, request }) => {
  await openSettings(page);
  await request.patch('/api/models/mock-cloned', { data: { mode: 'on_demand' } }); // changed elsewhere (the menu bar app)
  const sent = [];
  await page.route('**/api/models/mock-cloned', (route) => { if (route.request().method() === 'PATCH') sent.push(route.request().postDataJSON()); return route.continue(); });
  try {
    await page.locator('#set-rules-mock-cloned').uncheck();
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.');
    expect(sent).toEqual([{ text_rules: false }]);
    expect((await (await request.get('/api/models')).json()).find((m) => m.engine === 'mock-cloned').mode).toBe('on_demand');
  } finally { await request.patch('/api/models/mock-cloned', { data: { text_rules: true } }); }
});

test('a default language the new default voice lacks stays chosen and survives Save', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { default_voice: voiceId, default_lang: 'x005' } }); // x005: only the cloned engine
  try {
    await openSettings(page);
    await page.locator('#set-voice').selectOption('M1');
    await expect(page.locator('#set-lang')).toHaveValue('x005');
    await expect(page.locator('#set-lang option:checked')).toContainText('not a language of this voice');
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.');
    const s = await (await request.get('/api/settings')).json();
    expect([s.default_voice, s.default_lang]).toEqual(['M1', 'x005']);
  } finally { await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } }); }
});

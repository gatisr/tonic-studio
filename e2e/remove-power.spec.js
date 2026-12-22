const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });

// Server: --both (own server). Turning an engine on whose files are gone "downloads" them (3 progress steps), like a first start.
const legend = (page) => page.locator('.set-engine[data-engine="mock-fixed"] .set-state');
const status = (page) => page.locator('#set-status');
const patch = (request, engine, enabled) => request.patch(`/api/models/${engine}`, { data: { enabled } });
const SETTLE_MS = 300; // the reads that go with entering Settings are issued together: they all count as "opening"
const fail = (route, message = 'disk full') => route.fulfill({ status: 500, json: { error: { message } } });

const allOn = async ({ request }) => { for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, true); };
test.beforeEach(allOn);
test.afterEach(allOn); // the other spec file of this server starts with everything on

test('turning on an engine without files shows the download, and "is on" only when it is ready', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
  await page.locator('#set-on-mock-fixed').check();
  await expect(legend(page)).toContainText(/downloading \d+%/);
  await expect(status(page)).toHaveText('Turning on Mock-fixed…'); // not "is on." yet
  await expect(status(page)).toHaveText('Mock-fixed is on.');
  await expect(legend(page)).toContainText('ready');
  await expect(page.locator('#set-rm-mock-fixed')).toBeEnabled(); // the files are there now
});

test('switches and remove buttons are named per engine', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.getByRole('switch', { name: 'Mock-fixed — On' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Remove downloaded files (2 kB) of Mock-fixed' })).toBeVisible();
});

test('a failed turn-on shows the engine\'s error and leaves the block usable', async ({ page, request }) => {
  await patch(request, 'mock-fixed', false);
  await page.goto('/#settings');
  await page.route('**/api/models', async (route) => {
    const res = await route.fetch(), list = await res.json();
    for (const m of list) if (m.engine === 'mock-fixed' && m.state !== 'disabled') Object.assign(m, { state: 'error', error: 'model download failed: disk full' });
    await route.fulfill({ response: res, json: list });
  });
  await page.locator('#set-on-mock-fixed').check();
  await expect(status(page)).toHaveText('Mock-fixed: model download failed: disk full');
  await expect(status(page)).toHaveClass(/error/);
  await expect(legend(page)).toContainText('error');
  await expect(page.locator('#set-on-mock-fixed')).toBeEnabled();
});

test('a failed PATCH or DELETE says why and the switch shows the real state', async ({ page }) => {
  await page.goto('/#settings');
  await page.route('**/api/models/mock-fixed', (route) => (route.request().method() === 'PATCH' ? fail(route, 'cannot save') : route.continue()));
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(status(page)).toHaveText('cannot save');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.route('**/api/models/mock-fixed/files', (route) => fail(route, 'cannot delete'));
  await page.locator('#set-rm-mock-fixed').click();
  await page.getByRole('button', { name: 'Remove files' }).first().click();
  await expect(status(page)).toHaveText('cannot delete');
  await expect(page.locator('#set-on-mock-fixed')).toBeEnabled();
});

test('the block is usable again when the action and the reload both fail', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeAttached(); // the page is loaded: only the reload fails
  await page.route('**/api/models/mock-fixed', (route) => fail(route, 'cannot save'));
  await page.route('**/api/models', (route) => (route.request().method() === 'GET' ? route.abort() : route.continue()));
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(status(page)).toHaveText('cannot save');
  await expect(page.locator('#set-on-mock-fixed')).toBeEnabled();
});

test('what is typed while an engine switches is kept', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.route('**/api/models/mock-fixed', async (route) => { await new Promise((r) => setTimeout(r, 1500)); await route.continue(); });
  await page.locator('#set-on-mock-fixed').uncheck();
  await page.locator('#set-wkind').selectOption('wyoming');
  await page.locator('#set-wurl').fill('tcp://typed-during-wait:1');
  await expect(status(page)).toHaveText('Mock-fixed is off.');
  await expect(page.locator('#set-wkind')).toHaveValue('wyoming');
  await expect(page.locator('#set-wurl')).toHaveValue('tcp://typed-during-wait:1');
});

const stored = async (request) => (await request.get('/api/settings')).json();
const reset = ({ request }) => request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } });
test.afterEach(reset);

test('turning off the engine of the saved default voice keeps it, says what is used meanwhile, and Save keeps it', async ({ page, request }) => {
  const id = await createVoice(request, 'Anna', 'x001', 'mock-cloned');
  try {
    expect((await request.patch('/api/settings', { data: { default_voice: id, default_lang: 'x001' } })).ok()).toBe(true);
    await page.goto('/#settings');
    await expect(page.locator('#set-lang')).toHaveValue('x001');
    await page.locator('#set-on-mock-cloned').uncheck();
    await expect(status(page)).toHaveText('Mock-cloned is off.');
    await expect(page.locator('#set-voice')).toHaveValue(id);
    await expect(page.locator('#set-voice option:checked')).toHaveText(/Anna.*turned off — .* is used meanwhile/);
    await expect(page.locator('#set-lang option:checked')).toContainText('turned off — ');
    await page.locator('#set-save').click();
    await expect(status(page)).toHaveText('Saved.');
    await expect(page.locator('#set-voice')).toHaveValue(id);
    expect(await stored(request)).toMatchObject({ default_voice: id, default_lang: 'x001' }); // what the server kept
  } finally { await deleteVoice(request, id); }
});

test('off then on again without Save: the default is back, not flagged', async ({ page, request }) => {
  const id = await createVoice(request, 'Anna', 'x001', 'mock-cloned');
  try {
    await request.patch('/api/settings', { data: { default_voice: id, default_lang: 'x001' } });
    await page.goto('/#settings');
    await page.locator('#set-on-mock-cloned').uncheck();
    await expect(status(page)).toHaveText('Mock-cloned is off.');
    await page.locator('#set-on-mock-cloned').check();
    await expect(status(page)).toHaveText('Mock-cloned is on.');
    await expect(page.locator('#set-voice')).toHaveValue(id);
    await expect(page.locator('#set-lang')).toHaveValue('x001');
    await expect(page.locator('#set-voice option:checked')).not.toContainText('turned off');
    await expect(page.locator('#set-voice-why')).toBeHidden();
  } finally { await deleteVoice(request, id); }
});

test('an unsaved default voice pick of the engine turned off is flagged, and Save stores it', async ({ page, request }) => {
  const id = await createVoice(request, 'Pick', 'lv', 'mock-cloned');
  try {
    await page.goto('/#settings');
    await page.locator('#set-voice').selectOption(id);
    await page.locator('#set-on-mock-cloned').uncheck();
    await expect(status(page)).toHaveText('Mock-cloned is off.');
    await expect(page.locator('#set-voice')).toHaveValue(id);
    await expect(page.locator('#set-voice option:checked')).toContainText('turned off');
    await expect(page.locator('#set-voice-why')).toBeVisible();
    await page.locator('#set-save').click();
    await expect(status(page)).toHaveText('Saved.');
    expect((await stored(request)).default_voice).toBe(id);
  } finally { await deleteVoice(request, id); }
});

test('the speech-recognition section being typed in stays open when the last cloning engine is turned off', async ({ page, request }) => {
  await patch(request, 'mock-cloned', false);
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await page.locator('#set-wkind').selectOption('wyoming');
  await page.route('**/api/models/mock-fixed', async (route) => { await new Promise((r) => setTimeout(r, 1000)); await route.continue(); });
  await page.locator('#set-whisper').evaluate((d) => { d.open = true; }); // the user opened it to type
  await page.locator('#set-on-mock-fixed').uncheck();
  await page.locator('#set-wurl').click();
  await page.keyboard.type('tcp://a');
  await expect(status(page)).toHaveText('Mock-fixed is off.');
  await page.keyboard.type('bc');
  await expect(page.locator('#set-wurl')).toHaveValue('tcp://abc');
  expect(await page.locator('#set-whisper').evaluate((d) => d.open)).toBe(true);
});

test('Save during a turn-on download: the block still ends up complete', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await page.locator('#set-on-mock-fixed').check();
  await expect(legend(page)).toContainText('downloading');
  await page.locator('#set-save').click();
  await expect(status(page)).toHaveText('Mock-fixed is on.', { timeout: 10000 });
  await expect(legend(page)).toContainText('ready');
  await expect(legend(page)).not.toContainText('0 kB');
  await expect(page.locator('#set-rm-mock-fixed')).toBeEnabled();
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toBeAttached();
});

test('a download already failing when Settings opens shows its error', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#voice option').first()).toBeAttached(); // booted: only Settings reads the models from here on
  let opened = false; // the page's own reads (before Settings has its settings) say "downloading", every later one says it failed: status-bar polls cannot shift this
  await page.route('**/api/settings', async (route) => { const r = await route.fetch(); await route.fulfill({ response: r }); setTimeout(() => { opened = true; }, SETTLE_MS); });
  await page.route('**/api/models', async (route) => {
    const r = await route.fetch(), j = await r.json(), state = opened ? 'error' : 'downloading';
    await route.fulfill({ response: r, json: j.map((m) => (m.engine === 'mock-fixed' ? { ...m, state, error: 'disk full while downloading' } : m)) });
  });
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(legend(page)).toContainText('Mock-fixed reported: disk full while downloading'); // engine errors are state of its block (c47 D2)
  await expect(status(page)).toHaveText('');
});

test('after a turn-on download focus stays in the field being typed in, and typing a space does not switch the engine', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeAttached();
  await page.locator('#set-wkind').selectOption('wyoming');
  await page.locator('#set-on-mock-fixed').check();
  await page.locator('#set-wurl').click();
  await page.keyboard.type('tcp://a');
  await expect(status(page)).toHaveText('Mock-fixed is on.');
  await page.keyboard.type(' b');
  await expect(page.locator('#set-wurl')).toHaveValue('tcp://a b');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
});

test('the speech-recognition hint follows turning a cloning engine on', async ({ page, request }) => {
  await patch(request, 'mock-cloned', false);
  await patch(request, 'mock-fixed', false);
  await page.goto('/#settings');
  await expect(page.locator('#set-whisper-hint')).toContainText('turned off, so nothing uses this');
  await page.locator('#set-on-mock-cloned').check();
  await expect(status(page)).toHaveText('Mock-cloned is on.');
  await expect(page.locator('#set-whisper-hint')).toContainText('Fills in the reference text');
  await expect(page.locator('#set-whisper-h')).toContainText('for Mock-cloned voice cloning');
});

test('an engine turned off by someone else during its turn-on is reported as off, not on', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await page.locator('#set-on-mock-fixed').check();
  await expect(legend(page)).toContainText('downloading');
  await patch(request, 'mock-fixed', false);
  await expect(status(page)).toHaveText('Mock-fixed was turned off meanwhile.');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
});

test('Remove is not offered for the last engine that is on', async ({ page, request }) => {
  await patch(request, 'mock', false);
  await patch(request, 'mock-cloned', false);
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).toBeDisabled();
  await expect(page.locator('#set-rm-mock-fixed')).toBeDisabled();
  await expect(page.locator('#set-rm-mock-fixed-why')).toContainText('cannot be removed');
});

test('Settings entered after an engine was turned on elsewhere reads the engines again', async ({ page, request }) => {
  await patch(request, 'mock-cloned', false);
  await patch(request, 'mock-fixed', false);
  await page.goto('/');
  await expect(page.locator('#voice optgroup')).toHaveCount(1); // booted with one engine on
  await patch(request, 'mock-fixed', true); // the menu bar's "Turn on"
  await page.locator('[data-nav="settings"]').click();
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await expect(page.locator('#set-on-mock')).toBeEnabled(); // not the last one on any more
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toBeAttached();
});

test('the language of an engine that is turned off keeps its name', async ({ page, request }) => {
  const id = await createVoice(request, 'Anna', 'x001', 'mock-cloned');
  try {
    await request.patch('/api/settings', { data: { default_voice: id, default_lang: 'x001' } });
    await page.goto('/#settings');
    const opt = page.locator('#set-lang option[value="x001"]');
    const on = await opt.textContent();
    await page.locator('#set-on-mock-cloned').uncheck();
    await expect(status(page)).toHaveText('Mock-cloned is off.');
    expect(await opt.textContent()).toContain(on.replace(/\s*\(.*$/, ''));
  } finally { await request.patch('/api/settings', { data: { default_voice: '', default_lang: '' } }); await deleteVoice(request, id); }
});

test('the remove warning is the description of its group and of the confirming button', async ({ page }) => {
  await page.goto('/#settings');
  await page.locator('#set-rm-mock-fixed').click();
  await expect(page.getByRole('button', { name: 'Remove files' })).toHaveAccessibleDescription(/downloaded files .* are deleted/);
  await expect(page.getByRole('group', { name: 'Remove Mock-fixed files' })).toHaveAccessibleDescription(/downloaded files .* are deleted/);
});

test('the legend of an engine switched off while it downloads says it is turning off', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await page.locator('#set-on-mock-fixed').check();
  await expect(legend(page)).toContainText('downloading');
  await patch(request, 'mock-fixed', false);
  await expect(legend(page)).toContainText(/turning off · downloading/);
  await expect(legend(page)).toHaveText(/off$/);
});

test('a block stays locked while its action runs, also when Settings is entered again', async ({ page }) => {
  await page.goto('/#settings');
  await page.route('**/api/models/mock-fixed', async (route) => { await new Promise((r) => setTimeout(r, 1500)); await route.continue(); });
  const old = await page.locator('.set-engine[data-engine="mock-fixed"]').elementHandle();
  await page.locator('#set-on-mock-fixed').uncheck();
  await page.evaluate(() => { location.hash = '#files'; });
  await page.evaluate(() => { location.hash = '#settings'; });
  await page.waitForFunction((o) => !o.isConnected, old); // the page was rendered again
  await expect(page.locator('.set-engine[data-engine="mock-fixed"]')).toHaveJSProperty('disabled', true); // a fieldset: Playwright's toBeDisabled does not see it
  await expect(status(page)).toHaveText('Mock-fixed is off.');
  await expect(page.locator('.set-engine[data-engine="mock-fixed"]')).toHaveJSProperty('disabled', false);
});

test('a failed refresh after a download that was already running is shown', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await patch(request, 'mock-fixed', true); // downloading, started elsewhere
  await page.goto('/#settings');
  await expect(legend(page)).toContainText('downloading');
  await page.route('**/api/settings', (route) => route.abort());
  await expect(status(page)).toContainText('Couldn\'t refresh the page');
});

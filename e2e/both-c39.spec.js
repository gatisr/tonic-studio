// Cycle 39: every request that writes into, or is judged against, user-editable fields LOCKS them (inert + aria-busy) while it runs.
// While held: nothing can be typed; after the answer: the view is the server state, the dirty marker is right, focus is back on the same control, a second Save applies.
const { test, expect } = require('@playwright/test');
const sineWav = require('./wav');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const POLL = 2_500; // longer than the 2 s page poll: a redraw must not drop the lock
const gate = async (page, glob, method) => {
  let release; const g = new Promise((r) => { release = r; });
  await page.route(glob, async (r) => { if (r.request().method() === method) await g; await r.continue(); });
  return release;
};
const locked = (loc) => loc.evaluate((e) => !!e.closest('[inert]') && !!e.closest('[aria-busy="true"]'));
const expectLocked = async (loc) => expect.poll(() => locked(loc), T).toBe(true);
const focusId = (page) => page.evaluate(() => document.activeElement.id);
const cell = (page, i, f) => page.locator(`#norm-lists [data-kind="replace"] li[data-i="${i}"] input[data-f="${f}"]`);
const focusCell = (page) => page.evaluate(() => { const a = document.activeElement; return `${a.closest('li')?.dataset.i}:${a.dataset.f}`; });
const rules = (request) => request.get('/api/normalizers').then((r) => r.json()).then((j) => j.rules['*'].replace.map((r) => r.join('>')));
const putRules = (request, n = 5, extra = {}) => request.put('/api/normalizers', { data: { rules: { '*': { replace: Array.from({ length: n }, (_, i) => [`a${i}`, `b${i}`]), regex: [], ...extra } } } });
const typeDuring = async (page) => { await page.keyboard.type('ZZ'); await page.keyboard.press('Enter'); }; // body has the focus: nothing receives it

test('rules Save (Ctrl+S in a cell): locked, status Saving, view = server, focus back in the same cell, second Save applies', async ({ page, request }) => {
  await putRules(request);
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 0)).toHaveValue('a0', T);
  await cell(page, 2, 1).click(); await page.keyboard.press('End'); await page.keyboard.type('X');
  const release = await gate(page, '**/api/normalizers', 'PUT');
  await page.keyboard.press('Control+s');
  await expect(page.locator('#norm-status')).toContainText('Saving', T);
  await expectLocked(cell(page, 2, 1));
  await typeDuring(page); await page.waitForTimeout(POLL);
  expect(await locked(cell(page, 2, 1))).toBe(true);
  expect(await cell(page, 3, 1).inputValue()).toBe('b3');
  expect(await page.locator('#norm-lists li').count()).toBe(5);
  release();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  expect(await locked(cell(page, 2, 1))).toBe(false);
  expect(await focusCell(page)).toBe('2:1');
  await expect(cell(page, 2, 1)).toHaveValue('b2X');
  await expect(page.locator('#norm-dirty')).toBeHidden();
  expect(await rules(request)).toContain('a2>b2X');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await page.keyboard.type('Y'); await page.keyboard.press('Control+s');
  await expect.poll(() => rules(request), T).toContain('a2>b2XY');
  await request.delete('/api/normalizers');
});

test('rules Save with an empty row that is dropped: focus goes to the status line, never into another rule', async ({ page, request }) => {
  await putRules(request, 3);
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 0)).toHaveValue('a0', T);
  await cell(page, 2, 1).click(); await page.keyboard.press('End'); await page.keyboard.type('X'); await page.keyboard.press('Enter'); // dirty, and a new empty row 3 that Save drops
  const release = await gate(page, '**/api/normalizers', 'PUT');
  await page.keyboard.press('Control+s');
  await expectLocked(cell(page, 2, 1));
  await typeDuring(page);
  release();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  expect(await focusId(page)).toBe('norm-status');
  expect(await page.locator('#norm-lists li').count()).toBe(3);
  await request.delete('/api/normalizers');
});

for (const [name, sec, box] of [['half-typed JSON', 'chapter_words', '#norm-json-chapter_words'], ['Keep-as-words', 'letters', '#norm-keep']]) {
  test(`rules Save: the ${name} section is locked too; after the answer it shows the saved text`, async ({ page, request }) => {
    await putRules(request, 1, { letters: { names: { a: 'a' }, vowels: 'a', max_len: 3, keep: ['NATO'] } });
    await page.goto('/#normalizers');
    await expect(cell(page, 0, 0)).toHaveValue('a0', T);
    await cell(page, 0, 1).click(); await page.keyboard.press('End'); await page.keyboard.type('X');
    await page.locator(`#norm-json details[data-sec="${sec}"] summary`).click();
    const ta = page.locator(box);
    await expect(ta).toBeVisible(T);
    const was = await ta.inputValue();
    await ta.click();
    const release = await gate(page, '**/api/normalizers', 'PUT');
    await page.keyboard.press('Control+s');
    await expectLocked(ta);
    await typeDuring(page);
    expect(await ta.inputValue()).toBe(was);
    release();
    await expect(page.locator('#norm-status')).toContainText('Saved', T);
    await expect(ta).toHaveValue(was);
    expect(await focusId(page)).toBe(box.slice(1));
    await expect(page.locator('#norm-dirty')).toBeHidden();
    await request.delete('/api/normalizers');
  });
}

test('rules load on entry: locked, status Loading, then the server rules; typing meanwhile changes nothing', async ({ page, request }) => {
  await putRules(request, 1);
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 1)).toHaveValue('b0', T);
  await page.evaluate(() => { location.hash = '#'; });
  await request.put('/api/normalizers', { data: { rules: { '*': { replace: [['a0', 'NEW']], regex: [] } } } });
  const release = await gate(page, '**/api/normalizers', 'GET');
  await page.evaluate(() => { location.hash = '#normalizers'; });
  await expect(page.locator('#norm-status')).toContainText('Loading', T);
  await expectLocked(page.locator('#norm-q'));
  await page.locator('#norm-q').click({ force: true }); await typeDuring(page);
  await expect(page.locator('#norm-q')).toHaveValue('');
  release();
  await expect(cell(page, 0, 1)).toHaveValue('NEW', T);
  await expect(page.locator('#norm-dirty')).toBeHidden();
  expect(await locked(page.locator('#norm-q'))).toBe(false);
  await request.delete('/api/normalizers');
});

test('rules load retry: the timed retry is locked too and shows the server rules', async ({ page, request }) => {
  await putRules(request, 1);
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 1)).toHaveValue('b0', T);
  await page.evaluate(() => { location.hash = '#'; });
  let n = 0, release; const g = new Promise((r) => { release = r; });
  await page.route('**/api/normalizers', async (r) => { if (r.request().method() !== 'GET') return r.continue(); if (++n === 1) return r.abort(); await g; return r.continue(); });
  await page.evaluate(() => { location.hash = '#normalizers'; });
  await expect.poll(() => n, { timeout: 30_000 }).toBeGreaterThanOrEqual(2);
  await expectLocked(page.locator('#norm-q'));
  release();
  await expect.poll(() => locked(page.locator('#norm-q')), T).toBe(false);
  await expect(cell(page, 0, 1)).toHaveValue('b0');
  await expect(page.locator('#norm-dirty')).toBeHidden();
  await request.delete('/api/normalizers');
});

test('rules Reset: locked while it runs; afterwards the built-in rules, no stale draft, focus on the language', async ({ page, request }) => {
  await putRules(request, 1);
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 1)).toHaveValue('b0', T);
  await page.locator('#norm-reset').click();
  const release = await gate(page, '**/api/normalizers', 'DELETE');
  await page.locator('[data-confirm="yes"]').click();
  await expect(page.locator('#norm-status')).toContainText('Resetting', T);
  await expectLocked(cell(page, 0, 1));
  await typeDuring(page);
  release();
  await expect(page.locator('#norm-status')).toContainText('Reset to the built-in', T);
  await expect(page.locator('#norm-dirty')).toBeHidden();
  expect(await focusId(page)).toBe('norm-lang');
  expect((await rules(request)).join()).not.toContain('ZZ');
});

const openSettings = async (page) => {
  await page.goto('/#settings');
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  await page.evaluate(() => { document.querySelector('#set-whisper').open = true; });
};

test('Settings Save (Enter in a field): locked through the 2 s poll, view = server, focus back in the field, second Save applies', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { whisper_kind: 'wyoming', whisper_url: 'tcp://127.0.0.1:1' } });
  await openSettings(page);
  const url = page.locator('#set-wurl');
  await url.fill('tcp://127.0.0.1:2');
  const release = await gate(page, '**/api/settings', 'PATCH');
  await url.press('Enter');
  await expect(page.locator('#set-status')).toContainText('Saving', T);
  await expectLocked(url);
  await typeDuring(page); await page.waitForTimeout(POLL);
  expect(await locked(url)).toBe(true);
  await expect(url).toHaveValue('tcp://127.0.0.1:2');
  release();
  await expect(page.locator('#set-status')).toContainText('Saved', T);
  expect(await locked(url)).toBe(false);
  expect(await focusId(page)).toBe('set-wurl');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await url.fill('tcp://127.0.0.1:3'); await url.press('Enter');
  await expect.poll(async () => (await (await request.get('/api/settings')).json()).whisper_url, T).toBe('tcp://127.0.0.1:3');
  await request.patch('/api/settings', { data: { whisper_kind: 'off', whisper_url: '' } });
});

test('Settings Save of an engine field: the form is locked; afterwards the field shows the server value', async ({ page, request }) => {
  const m = (await (await request.get('/api/models')).json()).find((x) => x.enabled);
  await openSettings(page);
  const mode = page.locator(`fieldset[data-engine="${m.engine}"] [data-f="mode"]`), was = await mode.inputValue();
  const other = (await mode.locator('option').evaluateAll((o) => o.map((x) => x.value))).find((v) => v !== was);
  await mode.selectOption(other);
  const release = await gate(page, `**/api/models/${m.engine}`, 'PATCH');
  await page.locator('#settings-form button[type="submit"]').first().click();
  await expectLocked(mode);
  await page.locator('#set-lang').click({ force: true }); await page.keyboard.press('ArrowDown');
  release();
  await expect(page.locator('#set-status')).toContainText('Saved', T);
  await expect(mode).toHaveValue(other);
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await mode.selectOption(was);
  await page.locator('#settings-form button[type="submit"]').first().click();
  await expect.poll(async () => (await (await request.get('/api/models')).json()).find((x) => x.engine === m.engine).mode, T).toBe(was);
});

test('Whisper Test: the form is locked for the save and the test; focus back on the button', async ({ page, request }) => {
  await request.patch('/api/settings', { data: { whisper_kind: 'wyoming', whisper_url: 'tcp://127.0.0.1:1' } });
  await openSettings(page);
  await page.locator('#set-wurl').fill('tcp://127.0.0.1:2');
  const release = await gate(page, '**/api/settings', 'PATCH');
  await page.locator('#set-wtest').click();
  await expect(page.locator('#set-status')).toContainText('Testing', T);
  await expectLocked(page.locator('#set-wurl'));
  await typeDuring(page);
  release();
  await expect(page.locator('#set-status')).toContainText('Whisper', T);
  await expect(page.locator('#set-wurl')).toHaveValue('tcp://127.0.0.1:2');
  expect(await locked(page.locator('#set-wurl'))).toBe(false);
  expect(await focusId(page)).toBe('set-wtest');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await request.patch('/api/settings', { data: { whisper_kind: 'off', whisper_url: '' } });
});

test('clone Edit Save: the form is locked, closes with the saved name, a second Edit + Save applies', async ({ page, request }) => {
  const id = await createVoice(request, 'Probe39', 'lv', 'mock-cloned');
  await page.goto('/#voices');
  await page.locator(`li[data-id="${id}"] [data-cv="edit"]`).click(T);
  await page.locator('#ce-name').fill('Saved39');
  const release = await gate(page, `**/api/voices/${id}`, 'PATCH');
  await page.locator('.clone-edit button[type="submit"]').click();
  await expectLocked(page.locator('#ce-notes'));
  await page.locator('#ce-notes').click({ force: true }); await typeDuring(page);
  await expect(page.locator('#ce-notes')).toHaveValue('');
  release();
  await expect(page.locator('[data-clone-status]:visible')).toContainText('Saved “Saved39”', T);
  await expect(page.locator('.clone-edit')).toHaveCount(0);
  expect((await (await request.get(`/api/voices/${id}`)).json()).notes ?? '').toBe('');
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await page.locator(`li[data-id="${id}"] [data-cv="edit"]`).click(T);
  await page.locator('#ce-notes').fill('second');
  await page.locator('.clone-edit button[type="submit"]').click();
  await expect.poll(async () => (await (await request.get(`/api/voices/${id}`)).json()).notes, T).toBe('second');
  await deleteVoice(request, id);
});

test('clone Edit Save: a clone-list redraw (an engine switched) during the request keeps the form locked', async ({ page, request }) => {
  const id = await createVoice(request, 'Probe39r', 'lv', 'mock-cloned');
  await page.goto('/#voices');
  await page.locator(`li[data-id="${id}"] [data-cv="edit"]`).click(T);
  await page.locator('#ce-name').fill('Redraw39');
  const release = await gate(page, `**/api/voices/${id}`, 'PATCH');
  await page.locator('.clone-edit button[type="submit"]').click();
  await expectLocked(page.locator('#ce-notes'));
  await page.locator('#ce-notes').evaluate((e) => { e.dataset.old = '1'; });
  const other = await createVoice(request, 'Other39', 'lv', 'mock-cloned'); // the list markup changes: the poll redraws it, the form is a new element
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } }); // an engine change makes the page reload its lists
  await page.waitForTimeout(POLL);
  await request.patch('/api/models/mock-fixed', { data: { enabled: true } });
  await expect(page.locator(`li[data-id="${other}"]`)).toBeVisible(T);
  await expect(page.locator('#ce-notes')).not.toHaveAttribute('data-old', '1', T);
  expect(await locked(page.locator('#ce-notes'))).toBe(true);
  await page.locator('#ce-notes').click({ force: true }); await typeDuring(page);
  await expect(page.locator('#ce-notes')).toHaveValue('');
  release();
  await expect(page.locator('[data-clone-status]:visible')).toContainText('Saved “Redraw39”', T);
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await deleteVoice(request, id); await deleteVoice(request, other);
});

test('clone Recognize: the reference text and the button are locked; the answer fills the text; focus stays', async ({ page }) => {
  let release; const g = new Promise((r) => { release = r; });
  await page.route('**/api/transcribe/status', (r) => r.fulfill({ json: { configured: true, reachable: true, detail: 'ok' } }));
  await page.route('**/api/transcribe', async (r) => { await g; await r.fulfill({ json: { text: 'Recognized words.' } }); });
  await page.goto('/#voices');
  await page.locator('details.vd:has([data-slot="clone"])').first().locator('summary').click();
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-recognize')).toBeEnabled(T);
  await page.locator('#cv-recognize').click();
  await expect(page.locator('#cv-status')).toContainText('Recognizing', T);
  await expectLocked(page.locator('#cv-text')); await expectLocked(page.locator('#cv-recognize'));
  expect(await locked(page.locator('#cv-name'))).toBe(false); // only the text and the button
  await page.locator('#cv-text').click({ force: true }); await typeDuring(page);
  await expect(page.locator('#cv-text')).toHaveValue('');
  release();
  await expect(page.locator('#cv-text')).toHaveValue('Recognized words.', T);
  expect(await locked(page.locator('#cv-text'))).toBe(false);
  expect(await focusId(page)).toBe('cv-recognize');
});

test('voices style import: the form is locked; afterwards it is reset and the status says Imported', async ({ page }) => {
  await page.goto('/#voices');
  let release; const g = new Promise((r) => { release = r; });
  await page.route('**/v1/styles/import*', async (r) => { await g; await r.fulfill({ json: { name: 'c39' } }); });
  await page.getByText('Import a .json style…').first().click(T);
  await page.locator('#imp-file').setInputFiles({ name: 'c39.json', mimeType: 'application/json', buffer: Buffer.from('{}') });
  await page.locator('#imp-name').click();
  await page.locator('#import-form button[type="submit"]').click();
  await expect(page.locator('#imp-status')).toContainText('Importing', T);
  await expectLocked(page.locator('#imp-name'));
  await typeDuring(page);
  expect(await page.locator('#imp-name').inputValue()).toBe('');
  release();
  await expect(page.locator('#imp-status')).toContainText('Imported “c39”', T);
  expect(await locked(page.locator('#imp-name'))).toBe(false);
  await expect(page.locator('#imp-name')).toHaveValue('');
});

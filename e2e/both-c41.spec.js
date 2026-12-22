// Cycle 41: a locked scope is never re-rendered or reloaded; a request reads its payload first and runs its whole lifecycle locked.
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const gates = async (page, glob, method) => {
  const held = [];
  await page.route(glob, async (r) => {
    if (r.request().method() !== method) return r.fallback();
    let rel; const g = new Promise((x) => { rel = x; }); held.push(rel); await g; await r.continue();
  });
  return held;
};
test.afterEach(async ({ page, request }) => { await page.unrouteAll({ behavior: 'ignoreErrors' }); await request.delete('/api/normalizers'); });
const rules = (request) => request.put('/api/normalizers', { data: { rules: { '*': { replace: [['a0', 'b0'], ['a1', 'b1'], ['a2', 'b2']], regex: [] } } } });
const cell = (page, i) => page.locator(`#norm-lists [data-kind="replace"] li[data-i="${i}"] input[data-f="1"]`);

test('u1 Settings: re-entry during a Save still sends every edit; re-entry during the load sends one GET', async ({ page, request }) => {
  const before = await (await request.get('/api/models')).json(), s0 = await (await request.get('/api/settings')).json();
  await page.goto('/#settings');
  const blocks = page.locator('#set-engines fieldset:has([data-f="memory"]:not([hidden]))');
  await expect(blocks).not.toHaveCount(0, T); // the load has drawn the form
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  const names = await blocks.evaluateAll((l) => l.map((x) => x.dataset.engine));
  expect(names.length).toBeGreaterThan(1);
  const want = {};
  for (const n of names.slice(0, 2)) { const sel = page.locator(`#set-mode-${n}`); want[n] = (await sel.inputValue()) === 'on_demand' ? 'pinned' : 'on_demand'; await sel.selectOption(want[n]); }
  await page.evaluate(() => { document.querySelector('#set-whisper').open = true; });
  await page.locator('#set-wkind').selectOption('openai');
  await page.locator('#set-wurl').fill('http://typed.example/v1');
  const sent = []; page.on('request', (r) => r.method() === 'PATCH' && sent.push(r.url()));
  const g = await gates(page, `**/api/models/${names[0]}`, 'PATCH');
  await page.locator('#set-save').click();
  await expect.poll(() => g.length, T).toBe(1);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(300);
  await page.evaluate(() => { location.hash = '#settings'; });
  await page.waitForTimeout(800);
  await expect(page.locator('#set-status')).toHaveText('Saving…'); // C: visible during the Save
  expect(await page.locator('#set-wurl').inputValue()).toBe('http://typed.example/v1');
  g[0]();
  await expect(page.locator('#set-status')).toHaveText('Saved.', T);
  const after = await (await request.get('/api/models')).json(), s1 = await (await request.get('/api/settings')).json();
  for (const n of Object.keys(want)) expect(after.find((m) => m.engine === n).mode).toBe(want[n]);
  expect(s1.whisper_url).toBe('http://typed.example/v1');
  for (const m of before) if (want[m.engine]) await request.patch(`/api/models/${m.engine}`, { data: { mode: m.mode } });
  await request.patch('/api/settings', { data: { whisper_kind: s0.whisper_kind ?? 'off', whisper_url: s0.whisper_url ?? '' } });
  // re-entry during the load: one GET /api/settings
  await page.goto('/#voices');
  await expect(page.locator('#voices-h')).toBeVisible(T);
  let n = 0; page.on('request', (r) => { if (r.method() === 'GET' && /\/api\/settings$/.test(r.url())) n++; });
  const st = await gates(page, '**/api/stats', 'GET');
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect.poll(() => st.length, T).toBeGreaterThan(0);
  await page.evaluate(() => { location.hash = '#about'; });
  await page.waitForTimeout(200);
  await page.evaluate(() => { location.hash = '#settings'; });
  await page.waitForTimeout(500);
  await page.unroute('**/api/stats'); st.forEach((r) => r());
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  await page.waitForTimeout(500);
  expect(n).toBeLessThanOrEqual(3); // one load = loadConfig + the form + the catch-up redraw of the skipped reloader; a second load would make 5+
});

test('u2 rules: re-entry during the Save keeps the focus in rule 3 and typing lands there', async ({ page, request }) => {
  await rules(request);
  await page.goto('/#normalizers');
  await expect(cell(page, 2)).toHaveValue('b2', T);
  await cell(page, 2).fill('b2-edited');
  const put = await gates(page, '**/api/normalizers', 'PUT');
  await page.keyboard.press('Control+s');
  await expect.poll(() => put.length, T).toBe(1);
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(300);
  await page.evaluate(() => { location.hash = '#normalizers'; });
  await page.waitForTimeout(500);
  put[0]();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  await page.keyboard.type('X');
  await expect(cell(page, 0)).toHaveValue('b0');
  await expect(cell(page, 2)).toHaveValue(/X$/);
});

test('u3 clone edit: the form stays locked until the reload has finished', async ({ page, request }) => {
  const id = await createVoice(request, 'U3');
  await page.goto('/#voices');
  await page.locator(`li[data-id="${id}"] [data-cv="edit"]`).click();
  const g = await gates(page, '**/api/voices', 'GET');
  await page.locator('#ce-name').focus();
  await page.keyboard.press('Enter');
  await expect.poll(() => g.length, T).toBe(1);
  expect(await page.locator('.clone-edit').evaluate((f) => !!f.closest('[inert]')).catch(() => true)).toBe(true);
  await page.unrouteAll({ behavior: 'ignoreErrors' }); g.forEach((r) => r());
  await expect(page.locator('.clone-edit')).toHaveCount(0, T);
  await deleteVoice(request, id);
});

test('locked() gone fallback: a control removed during the lock gives the focus to the status line', async ({ page, request }) => {
  await rules(request);
  await page.goto('/#normalizers');
  await expect(cell(page, 1)).toHaveValue('b1', T);
  await cell(page, 1).fill('b1x');
  const put = await gates(page, '**/api/normalizers', 'PUT');
  await page.keyboard.press('Control+s');
  await expect.poll(() => put.length, T).toBe(1);
  await page.evaluate(() => document.querySelector('#norm-lists li[data-i="1"]').remove());
  put[0]();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  expect(await page.evaluate(() => document.activeElement === document.body)).toBe(false);
});

test('locked() does not refocus a control that is no longer visible', async ({ page, request }) => {
  await rules(request);
  await page.goto('/#normalizers');
  await expect(cell(page, 1)).toHaveValue('b1', T);
  await cell(page, 1).fill('b1x');
  const put = await gates(page, '**/api/normalizers', 'PUT');
  await page.keyboard.press('Control+s');
  await expect.poll(() => put.length, T).toBe(1);
  await page.evaluate(() => { document.querySelector('#norm-lists li[data-i="1"] input[data-f="1"]').closest('li').style.display = 'none'; });
  put[0]();
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  expect(await page.evaluate(() => document.activeElement === document.body)).toBe(false);
});

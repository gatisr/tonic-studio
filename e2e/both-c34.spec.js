const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const mk = async (request, text, extra = {}) => {
  const id = (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: 0, ...extra } })).json()).id;
  return id;
};
const done = (request, id) => expect.poll(async () => (await (await request.get(`/api/jobs/${id}`)).json()).status, T).toBe('completed');
const clean = (request, ...ids) => Promise.all(ids.map((id) => request.delete(`/api/jobs/${id}?delete_output=true`)));
const LONG = Array.from({ length: 30 }, (_, i) => `Sentence number ${i} is here.`).join(' ');

// D2: every focusable thing, <details>, <select> and <input> inside a container patch() manages has an identity key
// (id, or data-* inside its row) that is unique in that container: patch() carries state only by identity, never by position.
const audit = (page) => page.evaluate(async () => {
  const { idKey } = await import('/core.js');
  const bad = [];
  for (const box of document.querySelectorAll('[data-patched]')) {
    const seen = new Set();
    for (const f of box.querySelectorAll('a[href],button,input,select,textarea,summary,details,[tabindex]')) {
      const k = idKey(f);
      if (!k || seen.has(k)) bad.push(`${box.id || box.className}: ${k ? 'duplicate' : 'no key'}: ${f.outerHTML.slice(0, 90)}`);
      else if (f.localName !== 'details' && box.querySelector(k) !== f) bad.push(`${box.id || box.className}: ${k} selects another element`);
      seen.add(k);
    }
  }
  return bad;
});

test('every focusable element in a patched container has a unique identity key', async ({ page, request }) => {
  const a = await mk(request, 'First finished document. It has two sentences.'), b = await mk(request, 'Second finished document. Also two sentences.');
  await done(request, a); await done(request, b);
  const slow = await mk(request, LONG, { throttle_ms: 1500 });
  await request.post(`/api/jobs/${slow}/pause`);
  const vid = await createVoice(request, 'c34-voice');
  const bad = [];
  const view = async (hash, ready) => { await page.goto(hash); await expect(page.locator(ready).first()).toBeVisible(T); await page.waitForTimeout(400); bad.push(...await audit(page)); };
  await view('/', `#job-${a} a[download]`);
  await expect(page.locator(`#job-${slow} #thr-${slow}`)).toBeVisible(T);
  bad.push(...await audit(page));
  await page.goto('/#voices');
  await page.locator('details.vd', { hasText: 'Mix a style' }).locator('summary').click();
  await expect(page.locator('#mix-rows select')).toHaveCount(2, T);
  await page.locator('[data-mix="add"]').click();
  await expect(page.locator('#mix-rows select')).toHaveCount(3, T);
  await expect(page.locator('.clone-list li')).not.toHaveCount(0, T);
  bad.push(...await audit(page));
  await view('/#files', '#files-body tr a[download]');
  await view('/#activity', '#activity-list details.act');
  await view('/#settings', '#set-lang');
  await view('/#normalizers', '#norm-lists li');
  // Settings with ONE engine on (two reasons in one power box) and a power action running
  const rm = (e) => page.locator(`#set-rm-${e}`);
  await request.patch('/api/models/mock-cloned', { data: { enabled: false } }); await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  await page.route('**/api/models/mock-fixed/files', () => {}); // never answers: the removal stays running
  await view('/#settings', '#set-lang');
  await expect(page.locator('#set-on-mock-why:not([hidden]) .info, #set-rm-mock-why:not([hidden]) .info')).toHaveCount(2, T);
  if (await rm('mock-fixed').isEnabled()) { await rm('mock-fixed').click(); await page.locator('[data-engine="mock-fixed"] [data-act="remove-yes"]').click(); await page.waitForTimeout(400); bad.push(...await audit(page)); }
  await page.unroute('**/api/models/mock-fixed/files');
  for (const e of ['mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: true } });
  await view('/#about', '#about-engines li');
  await page.setViewportSize({ width: 480, height: 900 });
  await view('/', '#sb-items details.sb-more');
  expect(bad).toEqual([]);
  await clean(request, a, b, slow); await deleteVoice(request, vid);
});

const active = (page) => page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'BODY' : `${a.tagName}#${a.id}[${a.dataset.f ?? ''}${a.dataset.rule ?? ''}] ${a.getAttribute('aria-label') ?? ''} in ${a.closest('li[data-i]')?.dataset.i ?? '-'}`; });
const REPLACE = (n) => Array.from({ length: n }, (_, i) => [`a${i}`, `b${i}`]);
const putRules = (request, replace) => request.put('/api/normalizers', { data: { rules: { '*': { replace, regex: [] } } } });
const cell = (page, i, f) => page.locator(`#norm-lists [data-kind="replace"] li[data-i="${i}"] input[data-f="${f}"]`);
const saved = async (page) => { await page.keyboard.press('Control+s'); await expect(page.locator('#norm-status')).toContainText('Saved', T); };

// u1: Save drops the empty rows; the caret stays in the SAME rule (index remapped), and typing edits that rule
test('after Ctrl+S the focus and the next typing stay in the same rule, an empty row above was dropped', async ({ page, request }) => {
  await putRules(request, REPLACE(5));
  await page.goto('/#normalizers');
  await expect(cell(page, 0, 0)).toHaveValue('a0', T);
  await cell(page, 0, 0).press('Enter'); // a new empty row 1
  await expect(cell(page, 1, 0)).toBeFocused();
  await cell(page, 4, 1).click(); // a3 -> b3 (index 4 with the empty row above)
  await page.keyboard.press('End'); await page.keyboard.type('X');
  await saved(page);
  await expect(cell(page, 3, 1)).toBeFocused(); // the empty row is gone: a3 is index 3 now
  await page.keyboard.type('Y');
  await saved(page);
  expect((await (await request.get('/api/normalizers')).json()).rules['*'].replace.map((r) => r[1])).toEqual(['b0', 'b1', 'b2', 'b3XY', 'b4']);
  await request.delete('/api/normalizers');
});

// u1b: the focused row itself is dropped, or the server answers with another list: the focus never lands in a rule
test('when the focused row is dropped, or the answer differs, Ctrl+S puts the focus on the status, not into a rule', async ({ page, request }) => {
  await putRules(request, REPLACE(3));
  await page.goto('/#normalizers');
  await cell(page, 0, 0).press('Enter');
  await cell(page, 1, 1).focus(); // the empty row, about to be dropped
  await page.locator('#norm-lists [data-kind="replace"] li[data-i="2"] input[data-f="1"]').fill('z'); // make it dirty ...
  await cell(page, 1, 1).focus(); // ... and focus the empty row again
  await saved(page);
  await expect(page.locator('#norm-status')).toBeFocused();
  await cell(page, 2, 1).click(); await page.keyboard.type('Q'); // dirty again, focus in row 2
  await page.route('**/api/normalizers', (r) => (r.request().method() === 'PUT'
    ? r.fulfill({ contentType: 'application/json', body: JSON.stringify({ custom: true, rules: { '*': { replace: [...REPLACE(3), ['x', 'y']], regex: [] } } }) }) : r.continue()));
  await page.keyboard.press('Control+s');
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  await expect(page.locator('#norm-status')).toBeFocused();
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await request.delete('/api/normalizers');
});

// u5: every kind of control the rules page re-finds after a redraw (id, data-add, data-rule, data-f) keeps the focus through Ctrl+S
test('Ctrl+S keeps the focus on an id control, the add button, a rule button and a cell', async ({ page, request }) => {
  await putRules(request, REPLACE(3));
  await page.goto('/#normalizers');
  const dirty = async () => { await cell(page, 0, 1).click(); await page.keyboard.type('!'); };
  for (const [name, loc] of [['id', page.locator('#norm-q')], ['data-add', page.locator('[data-kind="replace"] [data-add]')],
    ['data-rule', page.locator('[data-kind="replace"] li[data-i="1"] [data-rule="down"]')], ['data-f', cell(page, 2, 0)]]) {
    await dirty();
    await loc.focus();
    await page.keyboard.press('Control+s');
    await expect(page.locator('#norm-status')).toContainText('Saved', T);
    expect(await active(page), name).toBe(await loc.evaluate((a) => `${a.tagName}#${a.id}[${a.dataset.f ?? ''}${a.dataset.rule ?? ''}] ${a.getAttribute('aria-label') ?? ''} in ${a.closest('li[data-i]')?.dataset.i ?? '-'}`));
    await dirty(); await page.locator('#norm-q').focus(); await page.keyboard.press('Control+s'); // reset the "Saved" text for the next round
    await expect(page.locator('#norm-status')).toContainText('Saved', T);
  }
  await request.delete('/api/normalizers');
});

// u2: removing a mixer row must not move a slider's value into another row (ids are stable row ids)
test('removing a mixer row keeps every slider at its own weight', async ({ page }) => {
  await page.goto('/#voices');
  await page.locator('details.vd', { hasText: 'Mix a style' }).locator('summary').click();
  await page.locator('[data-mix="add"]').click();
  await expect(page.locator('#mix-rows .mix-row')).toHaveCount(3, T);
  await page.locator('#mix-rows .mix-row').nth(1).locator('input[type=range]').focus();
  for (let i = 0; i < 30; i++) await page.keyboard.press('ArrowRight'); // row 1: 50 -> 80
  await page.locator('#mix-rows [data-mix="rm"]').first().click();
  const vals = () => page.locator('#mix-rows input[type=range]').evaluateAll((s) => s.map((x) => x.value));
  expect(await vals()).toEqual(['80', '50']);
  await expect(page.locator('#mix-result')).toContainText('62 %');
  await expect(page.locator('#mix-rows output').first()).toHaveText('62 %');
  await page.locator('[data-mix="add"]').click(); // a new row gets a fresh id, not a recycled one
  expect(await vals()).toEqual(['80', '50', '50']);
});

const fileRow = (name) => ({ name, size_bytes: 1000, modified_at: 1700000000, job_id: null, job_title: null });
// u3: a new file on top does not move the focus to another file's Download link
test('Files: the focused Download link stays on its own file when a new file arrives', async ({ page }) => {
  let files = [fileRow('a.mp3'), fileRow('b.mp3')];
  await page.route('**/api/files', (r) => r.fulfill({ contentType: 'application/json', body: JSON.stringify({ files }) }));
  await page.goto('/#files');
  await expect(page.locator('#files-body tr')).toHaveCount(2, T);
  await page.locator('#files-body tr[data-name="b.mp3"] a[download]').focus();
  files = [fileRow('c.mp3'), ...files];
  await page.evaluate(() => document.querySelector('#files-refresh').click()); // no focus change
  await expect(page.locator('#files-body tr')).toHaveCount(3, T);
  await expect(page.locator('#files-body tr[data-name="b.mp3"] a[download]')).toBeFocused();
  files = [fileRow('c.mp3')]; // its file is gone: the focus is not handed to a neighbour
  await page.evaluate(() => document.querySelector('#files-refresh').click());
  await expect(page.locator('#files-body tr')).toHaveCount(1, T);
  expect(await active(page)).toBe('BODY');
});

const act = (id) => ({ id, ts_ms: Date.now() - (10 - id) * 1000, method: 'POST', path: '/v1/tts', status: 200, duration_ms: 100 + id, client: 'HomeAssistant/1', error: null, audio_ms: null });
// u3b: Activity: a focused entry pushed out leaves the focus nowhere (Enter must not open its neighbour); a staying entry keeps it
test('Activity: the focus follows its own entry and never moves to a neighbour', async ({ page }) => {
  let entries = [3, 2, 1].map(act);
  await page.route('**/api/logs', (r) => r.fulfill({ contentType: 'application/json', body: JSON.stringify({ entries, capacity: 3 }) }));
  await page.goto('/#activity');
  await expect(page.locator('#activity-list details.act')).toHaveCount(3, T);
  await page.locator('#activity-list details.act[data-id="2"] > summary').focus();
  entries = [4, 3, 2].map(act);
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect(page.locator('#activity-list details.act[data-id="4"]')).toHaveCount(1, T);
  await expect(page.locator('#activity-list details.act[data-id="2"] > summary')).toBeFocused();
  await page.locator('#activity-list details.act[data-id="2"] > summary').focus();
  entries = [5, 4, 3].map(act); // id 2 leaves
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect(page.locator('#activity-list details.act[data-id="5"]')).toHaveCount(1, T);
  expect(await active(page)).toBe('BODY');
  await page.keyboard.press('Enter');
  expect(await page.locator('#activity-list details.act[open]').count()).toBe(0);
});

// u4: an opened <details> of a status-bar chip (narrow screen) stays open when the chip's shape changes
test('the status bar Details stay open when the chip changes shape', async ({ page, request }) => {
  await page.setViewportSize({ width: 480, height: 900 });
  await page.goto('/');
  const d = page.locator('#sb-items [data-engine="mock"] details.sb-more');
  await expect(d).toBeVisible(T);
  await d.locator('summary').click();
  expect(await d.evaluate((x) => x.open)).toBe(true);
  try {
    await request.post('/api/models/mock/unload');
    await expect(page.locator('#sb-items [data-engine="mock"] .sb-state')).toContainText('unloaded', T);
    expect(await page.locator('#sb-items [data-engine="mock"] details.sb-more').evaluate((x) => x.open)).toBe(true);
  } finally { await request.post('/api/models/mock/load'); }
});

// nit: a "Custom…" throttle choice that has no server call yet survives a change of the card's controls
test('a half-chosen Custom… throttle survives a controls change of the card', async ({ page, request }) => {
  const id = await mk(request, LONG, { throttle_ms: 1500 });
  await request.post(`/api/jobs/${id}/pause`);
  await page.goto('/');
  const sel = page.locator(`#thr-${id}`), custom = page.locator(`#job-${id} [data-action="throttle-custom"]`);
  await expect(page.locator(`#job-${id}`)).toHaveClass(/paused/, T);
  await sel.selectOption('custom');
  await expect(custom).toBeVisible();
  await page.evaluate((i) => document.querySelector(`#job-${i} [data-action="text"]`)?.click(), id); // unrelated: Show text
  await request.post(`/api/jobs/${id}/resume`); // status -> controls change
  await expect(page.locator(`#job-${id}`)).not.toHaveClass(/paused/, T);
  await expect(sel).toHaveValue('custom');
  await expect(custom).toBeVisible();
  await expect(custom).toHaveValue('1500');
  await clean(request, id);
});

// u5: Settings redraws its blocks; a focused data-act button without an id is found again by that key inside ITS engine's block
test('Settings Save keeps the focus out of another engine block', async ({ page }) => {
  await page.goto('/#settings');
  await page.locator('#set-rm-mock-fixed').click();
  const no = page.locator('[data-engine="mock-fixed"] [data-act="remove-no"]');
  await expect(no).toBeVisible(T);
  await no.focus();
  await page.evaluate(() => { const l = document.querySelector('#set-lang'); l.selectedIndex = l.options.length - 1; l.dispatchEvent(new Event('change', { bubbles: true })); document.querySelector('#set-save').click(); });
  await expect(page.locator('#set-status')).toContainText('Saved', T);
  const where = await page.evaluate(() => document.activeElement.closest('fieldset')?.dataset.engine ?? 'none');
  expect(['mock-fixed', 'none']).toContain(where);
});

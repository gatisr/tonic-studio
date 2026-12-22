const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice, settle } = require('./helpers');
const wav = require('./wav');
settle(test);
test.describe.configure({ mode: 'serial' });
const T = { timeout: 15_000 };
const ENGINE = 'mock-cloned';
const edit = (page, id) => page.locator(`li[data-id="${id}"] [data-cv="edit"]`).click();

// u1: two voices of one engine with the same name, text and notes: the Edit form of one must not carry its input into the other.
test('the Edit form of a voice does not take the input of its twin', async ({ page, request }) => {
  const [a, b] = [await createVoice(request, 'Twin', 'lv', ENGINE), await createVoice(request, 'Twin', 'lv', ENGINE)];
  try {
    const writes = [];
    page.on('request', (r) => r.url().includes('/api/voices/') && r.method() !== 'GET' && writes.push(`${r.method()} ${r.url().split('/').pop()}`));
    await page.goto('/#voices');
    await edit(page, a);
    await page.locator('#ce-name').fill('Changed in A');
    await page.locator('#ce-notes').fill('notes typed for A');
    await page.locator('#ce-audio').setInputFiles({ name: 'a.wav', mimeType: 'audio/wav', buffer: wav(4) });
    await edit(page, b);
    await expect(page.locator('.clone-edit')).toHaveCount(1);
    await expect(page.locator(`li[data-id="${b}"] .clone-edit`)).toBeVisible();
    await expect(page.locator('#ce-name')).toHaveValue('Twin');
    await expect(page.locator('#ce-notes')).toHaveValue('');
    expect(await page.locator('#ce-audio').evaluate((i) => i.files.length)).toBe(0);
    await page.locator('.clone-edit').getByRole('button', { name: 'Save changes' }).click();
    await page.waitForTimeout(500);
    expect(writes).toEqual([]); // B had no change: nothing is sent for either voice
    const all = await (await request.get('/api/voices')).json();
    expect(all.find((v) => v.id === a).name).toBe('Twin');
  } finally { await deleteVoice(request, a); await deleteVoice(request, b); }
});

// nit 4: a new voice appearing redraws the list while an Edit form is open: its language filter stays.
test('the language filter of an open Edit form survives a list redraw', async ({ page, request }) => {
  const a = await createVoice(request, 'Filtered', 'lv', ENGINE);
  let other = null;
  try {
    await page.goto('/#voices');
    await edit(page, a);
    const q = page.locator('.lang-q[data-for="ce-lang"]');
    await q.evaluate((i) => { i.value = 'lat'; i.dispatchEvent(new Event('input', { bubbles: true })); }); // the box is hidden for a short language list
    other = await createVoice(request, 'Newcomer', 'lv', ENGINE);
    await request.patch('/api/models/mock', { data: { enabled: false } }); // an engine change makes the page reload its engines and voices
    await expect(page.locator(`li[data-id="${other}"]`)).toBeVisible(T);
    await expect(q).toHaveValue('lat');
  } finally { await request.patch('/api/models/mock', { data: { enabled: true } }); await deleteVoice(request, a); if (other) await deleteVoice(request, other); }
});

// nit 3 (rules page): a focused ⓘ keeps focus across a redraw. (Nit 1, no insertAdjacentHTML into a patch()-owned element, is held by static-catch.spec.js.)
// an engine switched off and on makes the page reload its engines (and redraw the rules page)
const blink = async (request, on) => request.patch('/api/models/mock-fixed', { data: { enabled: on } });
const rulesOn = async ({ request }) => { for (const e of ['mock', 'mock-cloned']) await request.patch(`/api/models/${e}`, { data: { text_rules: true } }); };
test.describe('rules page', () => {
  test.afterEach(async ({ request }) => { await rulesOn({ request }); await blink(request, true); });
  test('a focused ⓘ keeps focus when another engine\'s switch is redrawn', async ({ page, request }) => {
    await page.goto('/#normalizers');
    await page.locator('#norm-apply input[data-engine="mock"]').uncheck();
    await page.locator('#norm-apply .info').focus();
    await blink(request, false);
    await expect(page.locator('#norm-apply input[data-engine="mock-fixed"]')).toHaveCount(0, T);
    await expect(page.locator('#norm-apply .info').first()).toBeFocused();
  });
});

// nit 5: an open "Remove files" confirm closes, with the reason, once Remove is not available any more (the last engine on).
test('an open Remove confirm closes when its engine becomes the last one on', async ({ page, request }) => {
  const all = async (on) => { for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: on || e === 'mock-cloned' } }); };
  await all(true);
  try {
    await page.goto('/#settings');
    await page.locator('#set-rm-mock-cloned').click();
    const box = page.locator('.set-engine[data-engine="mock-cloned"] .set-confirm');
    await expect(box).toBeVisible();
    await request.patch('/api/models/mock', { data: { enabled: false } });
    await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
    await expect(page.locator('#set-rm-mock-cloned')).toBeDisabled(T);
    await expect(box).toBeHidden();
    await expect(page.locator('#set-rm-mock-cloned-why')).toContainText('last engine');
  } finally { await all(true); }
});

// c28 u2: a focused ⓘ of a LATER engine stays on its own engine's ⓘ when an earlier engine goes away.
test('a focused ⓘ stays on its engine when an earlier engine disappears', async ({ page, request }) => {
  const engines = ['mock', 'mock-fixed'];
  try {
    for (const e of engines) await request.patch(`/api/models/${e}`, { data: { text_rules: false } });
    await page.goto('/#normalizers');
    await expect(page.locator('#norm-apply .info')).toHaveCount(2, T);
    await expect(page.locator('#norm-lists [data-kind]').first()).toBeVisible(T); // loaded
    await expect(page.locator('main[data-view="normalizers"]')).not.toHaveAttribute('aria-busy', 'true', T); // the rules load locks the page
    const info = page.locator('#norm-apply .info[data-engine="mock-fixed"]');
    await info.focus();
    const label = await info.getAttribute('aria-label');
    await request.patch('/api/models/mock', { data: { enabled: false } });
    await expect(page.locator('#norm-apply input[data-engine="mock"]')).toHaveCount(0, T);
    expect(await page.evaluate(() => document.activeElement.getAttribute('aria-label'))).toBe(label);
  } finally { await request.patch('/api/models/mock', { data: { enabled: true } }); for (const e of engines) await request.patch(`/api/models/${e}`, { data: { text_rules: true } }); }
});

// c28 nit: the language filter typed in one voice's Edit form is not carried into another voice's, and the Edit form never takes the filter of another form on the page.
test('the language filter does not follow to another voice\'s Edit form', async ({ page, request }) => {
  const [a, b] = [await createVoice(request, 'FilterA', 'lv', ENGINE), await createVoice(request, 'FilterB', 'lv', ENGINE)];
  try {
    await page.goto('/#voices');
    await page.locator('.lang-q[data-for="lang"]').evaluate((i) => { i.value = 'zzz'; }); // the main form's own filter box
    await edit(page, a);
    await expect(page.locator('.lang-q[data-for="ce-lang"]')).toHaveValue('');
    await page.locator('.lang-q[data-for="ce-lang"]').evaluate((i) => { i.value = 'lat'; i.dispatchEvent(new Event('input', { bubbles: true })); });
    await edit(page, b);
    await expect(page.locator(`li[data-id="${b}"] .clone-edit`)).toBeVisible(T);
    await expect(page.locator('.lang-q[data-for="ce-lang"]')).toHaveValue('');
  } finally { await deleteVoice(request, a); await deleteVoice(request, b); }
});

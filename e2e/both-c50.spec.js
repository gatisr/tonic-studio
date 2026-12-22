// Cycle 50: a reload racing an "Apply to" save; focus after skipped redraws; live listening after a failed part; one-write error line; playing mark; focus after deleting a document.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const PAUSE_MS = 1500; // between parts: the listener plays each one before the next is done, so the job does not finish under it
const LONG = { timeout: 90_000 };
const S = 'This sentence is read by the mock engine in about ten milliseconds per character. ';
const sw = (page) => page.locator('#norm-apply input[data-engine="mock-fixed"]');
const model = async (request, engine) => (await (await request.get('/api/models')).json()).find((m) => m.engine === engine);
const reload = (page) => page.evaluate(async () => (await import('/engines-changed.js')).enginesChanged());
const job = async (request, text, throttle_ms = 0) => (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms } })).json()).id;
const status = async (request, id) => (await (await request.get(`/api/jobs/${id}`)).json()).status;
const gate = () => { let open; const p = new Promise((r) => { open = r; }); return { p, open }; };
const openRules = async (page) => { await page.goto('/#normalizers'); await expect(sw(page)).toBeChecked(T); await page.waitForLoadState('networkidle'); };

test('u1 a reload that read api/models before the save does not undo it', async ({ page, request }) => {
  const held = gate(), release = gate(), mode = { hold: false };
  await page.route('**/api/models', async (r) => {
    if (r.request().method() !== 'GET' || !mode.hold) return r.fallback();
    mode.hold = false;
    const response = await r.fetch(); // the OLD snapshot
    held.open();
    await release.p;
    return r.fulfill({ response });
  });
  await openRules(page);
  try {
    mode.hold = true;
    const stale = reload(page);
    await held.p;
    await sw(page).uncheck(); // the PATCH lands while the stale read is still on its way
    await expect.poll(async () => (await model(request, 'mock-fixed')).text_rules, T).toBe(false);
    release.open();
    await stale;
    await page.waitForLoadState('networkidle');
    await expect(sw(page)).not.toBeChecked();
    await expect(page.locator('#norm-apply-status')).toHaveText('Text rules off for Mock-fixed.');
  } finally { release.open(); await request.patch('/api/models/mock-fixed', { data: { text_rules: true } }); }
});

for (const fail of [false, true]) {
  test(`u2 the switch disappears during the save (${fail ? 'failure' : 'success'}): focus goes to the status line, not the page`, async ({ page, request }) => {
    const release = gate();
    await page.route('**/api/models/mock-fixed', async (r) => {
      if (r.request().method() !== 'PATCH') return r.fallback();
      await release.p;
      return fail ? r.fulfill({ status: 500, json: { error: { message: 'nope' } } }) : r.fallback();
    });
    await openRules(page);
    try {
      await sw(page).focus();
      await page.keyboard.press('Space');
      await expect(page.locator('#norm-apply-status')).toHaveText('Saving…');
      await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
      await reload(page); // the redraw is skipped: locked
      release.open();
      await expect(page.locator('#norm-apply')).not.toHaveAttribute('aria-busy', 'true', T);
      await expect(sw(page)).toHaveCount(0);
      await expect(page.locator('#norm-apply-status')).toBeFocused();
    } finally {
      release.open();
      await request.patch('/api/models/mock-fixed', { data: { enabled: true } });
      await request.patch('/api/models/mock-fixed', { data: { text_rules: true } });
      await expect.poll(async () => (await model(request, 'mock-fixed')).state, T).not.toBe('disabled');
    }
  });
}

// A document whose second part fails; the listener catches up with it, then the part is fixed (or skipped).
async function stuck(page, request) {
  const text = [`Part zero. ${S.repeat(2)}`, `Part one FAIL here. ${S}`, `Part two. ${S}`, `Part three. ${S}`].join('\n\n');
  const id = await job(request, text, PAUSE_MS), reqs = [];
  page.on('request', (q) => { const m = q.url().match(new RegExp(`/${id}/chunks/(\\d+)/audio`)); if (m && !reqs.includes(Number(m[1]))) reqs.push(Number(m[1])); });
  await page.goto('/#documents');
  await page.locator(`[data-id="${id}"] [data-action="listen"]`).click();
  await expect.poll(() => status(request, id), LONG).toBe('paused_error');
  await expect(page.locator('#player-sub')).toHaveText(/Conversion stopped at this part.*skip it/, T);
  return { id, reqs };
}
test('u3 live listening waits on a failed part and plays it, then the rest, in order', async ({ page, request }) => {
  test.setTimeout(180_000);
  const { id, reqs } = await stuck(page, request);
  try {
    await page.locator(`#edit-${id}`).fill('Part one fixed here.');
    await page.locator(`[data-id="${id}"] [data-action="save-chunk"]`).click();
    await expect.poll(() => reqs.join(','), LONG).toMatch(/^0,1,2(,3)?$/); // in order; the last part may be taken over by the merged file
  } finally { await request.delete(`/api/jobs/${id}`); }
});
test('u3 skipping the failed part moves the listener on (coverage)', async ({ page, request }) => {
  test.setTimeout(180_000);
  const { id, reqs } = await stuck(page, request);
  try {
    await page.locator(`[data-id="${id}"] [data-action="skip-chunk"]`).click();
    await expect.poll(() => reqs.join(','), LONG).toMatch(/^0,2(,3)?$/);
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('u4 an unchanged action error is not rewritten on every job update', async ({ page, request }) => {
  test.setTimeout(90_000);
  const id = await job(request, Array.from({ length: 8 }, (_, i) => `Part ${i}. ${S}`).join('\n\n'), 1000);
  try {
    await page.route('**/pause', (r) => r.fulfill({ status: 500, json: { error: { message: 'pause refused' } } }));
    await page.goto('/#documents');
    const card = page.locator(`[data-id="${id}"]`);
    await card.locator('[data-action="pause"]').click();
    await expect(card.locator('.act-error')).toHaveText('pause refused');
    await page.evaluate((id) => {
      window.__muts = 0;
      new MutationObserver((l) => { window.__muts += l.length; }).observe(document.querySelector(`[data-id="${id}"] .act-error`), { childList: true, characterData: true, subtree: true });
    }, id);
    const before = (await (await request.get(`/api/jobs/${id}`)).json()).done_chunks;
    await expect.poll(async () => (await (await request.get(`/api/jobs/${id}`)).json()).done_chunks, T).toBeGreaterThan(before + 1); // updates did arrive
    expect(await page.evaluate(() => window.__muts)).toBe(0);
  } finally { await request.delete(`/api/jobs/${id}`); }
});

test('u5 starting another document clears the previous text view\'s playing mark', async ({ page, request }) => {
  test.setTimeout(90_000);
  const b = await job(request, `Bee. ${S}`);
  await expect.poll(() => status(request, b), LONG).toBe('completed');
  const a = await job(request, Array.from({ length: 6 }, (_, i) => `Part ${i}. ${S.repeat(2)}`).join('\n\n'), 3000);
  try {
    await page.goto('/#documents');
    await expect.poll(async () => (await (await request.get(`/api/jobs/${a}`)).json()).done_chunks, LONG).toBeGreaterThan(0);
    await page.locator(`[data-id="${a}"] [data-action="text"]`).click();
    await page.locator(`[data-id="${a}"] [data-action="listen"]`).click();
    await expect(page.locator(`[data-id="${a}"] .chunk.playing`)).toHaveCount(1, T);
    await request.post(`/api/jobs/${a}/pause`);
    await page.locator(`[data-id="${b}"] [data-action="play"]`).click();
    await expect(page.locator('#player-title')).toContainText('Bee');
    await expect(page.locator(`[data-id="${a}"] .chunk.playing`)).toHaveCount(0);
  } finally { await request.delete(`/api/jobs/${a}`); await request.delete(`/api/jobs/${b}`); }
});

test('n1 deleting a document from the keyboard keeps the focus on the page', async ({ page, request }) => {
  const ids = [await job(request, 'One. Short text.'), await job(request, 'Two. Short text.')];
  try {
    for (const id of ids) await expect.poll(() => status(request, id), LONG).toBe('completed');
    await page.goto('/#documents');
    const card = page.locator(`[data-id="${ids[0]}"]`);
    await card.locator('[data-action="delete"]').focus();
    await page.keyboard.press('Enter');
    await card.locator('[data-action="delete-keep"]').focus();
    await page.keyboard.press('Enter');
    await expect(card).toHaveCount(0, T);
    const where = await page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'body' : a.id === 'jobs-h' ? 'heading' : a.closest('.job')?.dataset.id ?? 'elsewhere'; });
    expect(where).not.toBe('body');
    expect(where).not.toBe(ids[0]);
  } finally { for (const id of ids) await request.delete(`/api/jobs/${id}`); }
});

// Cycle 43: a Settings page that never loaded cannot be saved (S6); every overlapping load is latest-wins (S7).
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SETTLE_MS = 2500;
const held = () => { let rel; const p = new Promise((r) => { rel = r; }); return [p, rel]; };

// u1: the first Settings GET fails; Save is disabled with a reason until the retry's full load, and nothing stored is wiped.
test('u1 a Settings page that failed to load cannot be saved; the retry loads it fully', async ({ page, request }) => {
  const want = { whisper_kind: 'wyoming', whisper_url: 'tcp://10.0.0.9:10300', default_lang: 'lv' };
  expect((await request.patch('/api/settings', { data: want })).ok()).toBeTruthy();
  try {
    await page.goto('/');
    await page.waitForTimeout(SETTLE_MS);
    let n = 0;
    await page.route('**/api/settings', (r) => (r.request().method() === 'GET' && !n++ ? r.abort() : r.fallback()));
    await page.evaluate(() => { location.hash = '#settings'; });
    await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
    await expect(page.locator('#set-save')).toBeDisabled();
    await expect(page.locator('#set-save-why')).toContainText('could not be loaded');
    await expect(page.locator('#set-wtest')).toBeDisabled();
    await expect(page.locator('#set-engines fieldset').first()).toBeAttached(T); // the retry: the FULL load
    await expect(page.locator('#set-save')).toBeEnabled();
    await expect(page.locator('#set-wkind')).toHaveValue('wyoming');
    const sent = [];
    page.on('request', (q) => q.method() === 'PATCH' && sent.push(q.postData()));
    await page.locator('#set-wurl').fill('tcp://10.0.0.10:10300');
    await page.locator('#set-save').click();
    await expect(page.locator('#set-status')).toHaveText('Saved.', T);
    expect(sent).toEqual(['{"whisper_url":"tcp://10.0.0.10:10300"}']);
    const s = await (await request.get('/api/settings')).json();
    expect([s.whisper_kind, s.default_lang]).toEqual(['wyoming', 'lv']);
  } finally {
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await request.patch('/api/settings', { data: { whisper_kind: 'off', whisper_url: '', default_lang: '' } });
  }
});

// u2: an older answer delivered late must not bring a deleted voice back.
test('u2 a late older /api/voices answer does not restore a deleted voice', async ({ page, request }) => {
  const a = await createVoice(request, 'c43-a'), x = await createVoice(request, 'c43-x');
  try {
    await page.goto('/#voices');
    await expect(page.locator(`li[data-id="${x}"]`).first()).toBeAttached(T);
    await page.waitForTimeout(SETTLE_MS);
    let n = 0; const [gate, rel] = held();
    await page.route('**/api/voices', async (r) => {
      if (r.request().method() !== 'GET' || n++) return r.fallback();
      const res = await r.fetch(); await gate; await r.fulfill({ response: res });
    });
    const first = page.evaluate(async () => (await import('/clone-list.js')).loadClones());
    await expect.poll(() => n, T).toBe(1);
    await page.locator(`li[data-id="${x}"] [data-cv="delete"]`).first().click();
    await page.locator(`li[data-id="${x}"] [data-cv="delete-yes"]`).first().click();
    await expect(page.locator(`li[data-id="${x}"]`)).toHaveCount(0, T);
    rel(); await first;
    await page.locator(`li[data-id="${a}"] [data-cv="edit"]`).first().click(); // any render()
    await expect(page.locator(`li[data-id="${a}"] form[data-edit]`)).toBeVisible(T);
    await expect(page.locator(`li[data-id="${x}"]`)).toHaveCount(0);
  } finally { await page.unrouteAll({ behavior: 'ignoreErrors' }); await deleteVoice(request, a); await deleteVoice(request, x); }
});

test('u2 a late older /v1/styles answer does not restore a deleted style', async ({ page, request }) => {
  const st = (await (await request.get('/v1/styles')).json()).styles.filter((s) => s.engine === 'mock' || !s.engine).map((s) => s.name);
  expect((await request.post('/v1/styles/mix', { data: { name: 'c43_mix', parts: [{ style: st[0], weight: 1 }, { style: st[1], weight: 1 }], overwrite: true } })).ok()).toBeTruthy();
  try {
    await page.goto('/#voices');
    const row = page.locator('#voice-list li[data-name="c43_mix"]');
    await expect(row).toBeAttached(T);
    await page.waitForTimeout(SETTLE_MS);
    let n = 0; const [gate, rel] = held();
    await page.route('**/v1/styles', async (r) => {
      if (r.request().method() !== 'GET' || n++) return r.fallback();
      const res = await r.fetch(); await gate; await r.fulfill({ response: res });
    });
    const first = page.evaluate(async () => (await import('/voices.js')).loadStyles());
    await expect.poll(() => n, T).toBe(1);
    await row.locator('[data-voice="delete"]').click();
    await row.locator('[data-voice="delete-yes"]').click();
    await expect(page.locator('#style-status')).toHaveText('Deleted “c43_mix”.', T);
    await expect(row).toHaveCount(0, T);
    rel(); await first;
    await expect(row).toHaveCount(0);
    await expect(page.locator('#voice option[value="c43_mix"]')).toHaveCount(0);
  } finally { await page.unrouteAll({ behavior: 'ignoreErrors' }); await request.delete('/api/voices/c43_mix'); }
});

// S7 (generic, a loader outside the two above): an older Files answer arriving after a newer one is dropped.
test('S7 a late older /api/files answer does not overwrite the newer list', async ({ page }) => {
  await page.goto('/#files');
  await expect(page.locator('#files-status')).toContainText('MP3 file', T);
  await page.waitForTimeout(SETTLE_MS);
  let n = 0; const [gate, rel] = held();
  const old = { files: [{ name: 'stale-c43.mp3', size_bytes: 1, modified_at: 1, job_id: null, job_title: null }] };
  await page.route('**/api/files', async (r) => {
    if (r.request().method() !== 'GET' || n++) return r.fallback();
    await gate; await r.fulfill({ json: old });
  });
  const first = page.evaluate(async () => (await import('/files.js')).loadFiles());
  await expect.poll(() => n, T).toBe(1);
  await page.locator('#files-refresh').click(); // the newer load, answered at once
  await expect.poll(() => n, T).toBe(2);
  await page.waitForTimeout(500);
  rel(); await first;
  await expect(page.locator('#files-body tr[data-name="stale-c43.mp3"]')).toHaveCount(0);
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

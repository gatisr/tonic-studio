// Cycle 44: a never-loaded Settings page stays locked and quiet while it retries (S6'); latest-wins means "no newer answer applied yet" (S7').
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SETTLE_MS = 2500;
const RETRY_WAIT_MS = 7000; // two retry rounds (RETRY_MS is 3 s)
const held = () => { let rel; const p = new Promise((r) => { rel = r; }); return [p, rel]; };

// u1 (S6'): locked from the first entry, Whisper not folded, the status written once, the user's nothing replaced; recovery unlocks.
test('u1 a never-loaded Settings page stays locked; retries do not fold Whisper or rewrite the status', async ({ page }) => {
  await page.goto('/');
  await page.waitForTimeout(SETTLE_MS);
  let fail = true;
  await page.route('**/api/settings', (r) => (r.request().method() === 'GET' && fail ? r.abort() : r.fallback()));
  await page.evaluate(() => { location.hash = '#settings'; });
  await expect(page.locator('#set-status')).toContainText("Couldn't load the settings", T);
  await expect(page.locator('#settings-form')).toHaveAttribute('inert', ''); // nothing to edit yet
  await expect(page.locator('#settings-form')).toHaveAttribute('aria-busy', 'true');
  await page.evaluate(() => {
    document.querySelector('#set-whisper').open = true;
    window.__w = 0;
    new MutationObserver(() => { window.__w++; }).observe(document.querySelector('#set-status'), { childList: true, characterData: true, subtree: true });
  });
  await page.waitForTimeout(RETRY_WAIT_MS);
  expect(await page.locator('#set-whisper').evaluate((d) => d.open)).toBe(true); // not folded by the retries
  expect(await page.evaluate(() => window.__w)).toBe(0); // one message, written once
  await expect(page.locator('#settings-form')).toHaveAttribute('inert', '');
  fail = false;
  await expect(page.locator('#set-engines fieldset').first()).toBeAttached(T);
  await expect(page.locator('#settings-form')).not.toHaveAttribute('inert', '');
  await expect(page.locator('#set-status')).toHaveText('');
  await expect(page.locator('#set-save')).toBeEnabled();
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

// u2 (S7'): the older good answer after a newer FAILED one is applied: the deleted voice disappears.
test('u2 an older good /api/voices answer after a newer failed one is applied', async ({ page, request }) => {
  const x = await createVoice(request, 'c44-x');
  try {
    await page.goto('/#voices');
    await expect(page.locator(`li[data-id="${x}"]`).first()).toBeAttached(T);
    await page.waitForTimeout(SETTLE_MS);
    let n = 0; const [gate, rel] = held();
    await page.route('**/api/voices', async (r) => {
      if (r.request().method() !== 'GET') return r.fallback();
      const k = n++;
      if (k === 0) { const res = await r.fetch(); await gate; return r.fulfill({ response: res }); } // the delete's reload: good but slow
      return k === 1 ? r.abort() : r.fallback(); // a later reload fails
    });
    await page.locator(`li[data-id="${x}"] [data-cv="delete"]`).first().click();
    await page.locator(`li[data-id="${x}"] [data-cv="delete-yes"]`).first().click();
    await expect.poll(() => n, T).toBe(1);
    await page.evaluate(async () => (await import('/clone-list.js')).loadClones().catch(() => {}));
    rel();
    await expect(page.locator(`li[data-id="${x}"]`)).toHaveCount(0, T);
    await expect(page.locator('[data-clone-status]').first()).not.toContainText("Can't reach"); // the failed newer load's message is gone
  } finally { await page.unrouteAll({ behavior: 'ignoreErrors' }); await deleteVoice(request, x); }
});

// u2 (S7', generic: Files shares the helper).
test('u2 an older good /api/files answer after a newer failed one is applied', async ({ page }) => {
  await page.goto('/#files');
  await expect(page.locator('#files-status')).toContainText('MP3 file', T);
  await page.waitForTimeout(SETTLE_MS);
  let n = 0; const [gate, rel] = held();
  const old = { files: [{ name: 'older-c44.mp3', size_bytes: 1, modified_at: 1, job_id: null, job_title: null }] };
  await page.route('**/api/files', async (r) => {
    if (r.request().method() !== 'GET') return r.fallback();
    if (!n++) { await gate; return r.fulfill({ json: old }); }
    return r.abort();
  });
  const first = page.evaluate(async () => (await import('/files.js')).loadFiles());
  await expect.poll(() => n, T).toBe(1);
  await page.locator('#files-refresh').click();
  await expect.poll(() => n, T).toBe(2);
  rel(); await first;
  await expect(page.locator('#files-body tr[data-name="older-c44.mp3"]')).toHaveCount(1, T);
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

// nit: a style delete whose reload was overtaken does not pull the focus back (the newer render owns the list).
test('a style delete whose reload was overtaken leaves the focus alone', async ({ page, request }) => {
  const st = (await (await request.get('/v1/styles')).json()).styles.filter((s) => s.engine === 'mock' || !s.engine).map((s) => s.name);
  expect((await request.post('/v1/styles/mix', { data: { name: 'c44_mix', parts: [{ style: st[0], weight: 1 }, { style: st[1], weight: 1 }], overwrite: true } })).ok()).toBeTruthy();
  try {
    await page.goto('/#voices');
    const row = page.locator('#voice-list li[data-name="c44_mix"]');
    await expect(row).toBeAttached(T);
    await page.waitForTimeout(SETTLE_MS);
    let n = 0; const [gate, rel] = held();
    await page.route('**/v1/styles', async (r) => {
      if (r.request().method() !== 'GET' || n++) return r.fallback();
      const res = await r.fetch(); await gate; await r.fulfill({ response: res });
    });
    await row.locator('[data-voice="delete"]').click();
    await row.locator('[data-voice="delete-yes"]').click();
    await expect.poll(() => n, T).toBe(1);
    await page.evaluate(async () => (await import('/voices.js')).loadStyles()); // the newer load, applied first
    await page.locator('#voices-h').focus(); // a field the user moved to meanwhile
        rel();
    await page.waitForTimeout(500);
    await expect(page.locator('#voices-h')).toBeFocused();
  } finally { await page.unrouteAll({ behavior: 'ignoreErrors' }); await request.delete('/api/voices/c44_mix'); }
});

// nit: an empty log on the first visit shows the empty state, not "Loading…".
test('an empty activity log on the first visit shows the empty state', async ({ page }) => {
  await page.route('**/api/logs', (r) => r.fulfill({ json: { entries: [], capacity: 3 } }));
  await page.goto('/#activity');
  await expect(page.locator('#activity-list')).toContainText('No API calls yet', T);
});

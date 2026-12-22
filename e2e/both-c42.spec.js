// Cycle 42: ONE engine-set reloader (Save goes through it), and a render skipped under a lock catches up after the unlock.
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const SETTLE_MS = 1500;
const fixed = (page, sel) => page.locator(`${sel} option`).evaluateAll((os) => os.filter((o) => /Mock-fixed/.test(o.closest('optgroup')?.label ?? o.textContent)).length);
const gate = async (page, glob, method) => {
  const held = [];
  await page.route(glob, async (r) => {
    if (r.request().method() !== method) return r.fallback();
    let rel; const g = new Promise((x) => { rel = x; }); held.push(rel); await g; await r.continue();
  });
  return held;
};
const on = (request, name, enabled) => request.patch(`/api/models/${name}`, { data: { enabled } });
test.afterEach(async ({ request }) => { await on(request, 'mock-fixed', true); await on(request, 'mock-cloned', true); });

// Opens Settings, edits one mode, then switches `name` elsewhere right after a poll (before the next one) and Saves. `hold`: the PATCH is held while the poll runs.
async function saveAfter(page, request, name, enabled, hold) {
  await page.goto('/#settings');
  await expect(page.locator('#settings-form')).not.toHaveJSProperty('inert', true, T);
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  const first = await page.locator('#set-engines fieldset').first().getAttribute('data-engine'), s = page.locator(`#set-mode-${first}`);
  await s.selectOption((await s.inputValue()) === 'pinned' ? 'on_demand' : 'pinned');
  const g = hold ? await gate(page, `**/api/models/${first}`, 'PATCH') : [];
  if (!hold) await page.waitForResponse((r) => r.url().endsWith('/api/stats'), T);
  if (!hold) await on(request, name, enabled);
  await page.locator('#set-save').click();
  if (hold) { await expect.poll(() => g.length, T).toBe(1); await on(request, name, enabled); }
  if (hold) { await page.waitForTimeout(4500); g[0](); } // 2+ polls see the change while the Save holds the lock
  await expect(page.locator('#set-status')).toHaveText('Saved.', T);
  await page.waitForTimeout(SETTLE_MS);
}

test('u1 Save absorbs an engine turned off elsewhere (no gating, within one poll)', async ({ page, request }) => {
  await saveAfter(page, request, 'mock-fixed', false, false);
  expect(await fixed(page, '#set-voice')).toBe(0);
  await page.goto('/#');
  await expect(page.locator('#voice option').first()).toBeAttached(T);
  expect(await fixed(page, '#voice')).toBe(0);
});

test('u1 Save absorbs an engine turned on elsewhere', async ({ page, request }) => {
  await on(request, 'mock-fixed', false);
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  expect(await fixed(page, '#set-voice')).toBe(0);
  await saveAfter(page, request, 'mock-fixed', true, false);
  expect(await fixed(page, '#set-voice')).toBeGreaterThan(0);
  await page.goto('/#');
  expect(await fixed(page, '#voice')).toBeGreaterThan(0);
});

test('S5 a reloader run skipped during the Save lock catches up after it (voice lists)', async ({ page, request }) => {
  await saveAfter(page, request, 'mock-fixed', false, true);
  expect(await fixed(page, '#set-voice')).toBe(0);
  expect(await fixed(page, '#voice')).toBe(0);
});

test('u2 Whisper hint follows the engine set after a Save, without re-entry', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(3, T);
  const before = await page.locator('#set-whisper-hint').textContent();
  await on(request, 'mock-cloned', false);
  await saveAfter(page, request, 'mock-fixed', false, true);
  await expect.poll(() => page.locator('#set-whisper-hint').textContent(), T).not.toBe(before);
  const shown = await page.locator('#set-whisper-hint').textContent();
  await page.evaluate(() => { location.hash = '#voices'; });
  await page.waitForTimeout(300);
  await page.evaluate(() => { location.hash = '#settings'; });
  await page.waitForTimeout(SETTLE_MS);
  expect(await page.locator('#set-whisper-hint').textContent()).toBe(shown);
});

test('loadClones: an older answer arriving after a newer one is ignored', async ({ page, request }) => {
  const a = await createVoice(request, 'c42-a');
  let b;
  try {
    await page.goto('/#voices');
    await expect(page.locator('#voices-h')).toBeVisible(T);
    await expect(page.locator(`li[data-id="${a}"]`).first()).toBeAttached(T);
    await page.waitForTimeout(2500); // past a status-bar poll: no other reload of the list is on its way
    let n = 0, rel; const held = new Promise((x) => { rel = x; });
    await page.route('**/api/voices', async (r) => {
      if (r.request().method() !== 'GET' || n++) return r.fallback();
      const res = await r.fetch(); await held; await r.fulfill({ response: res }); // the first answer: the old list, delivered late
    });
    const first = page.evaluate(async () => (await import('/clone-list.js')).loadClones());
    await expect.poll(() => n, T).toBe(1);
    b = await createVoice(request, 'c42-b');
    await page.evaluate(async () => (await import('/clone-list.js')).loadClones());
    await expect(page.locator(`li[data-id="${b}"]`).first()).toBeAttached(T);
    rel(); await first;
    await page.waitForTimeout(500);
    await expect(page.locator(`li[data-id="${b}"]`).first()).toBeAttached();
  } finally { await page.unrouteAll({ behavior: 'ignoreErrors' }); await deleteVoice(request, a); if (b) await deleteVoice(request, b); }
});

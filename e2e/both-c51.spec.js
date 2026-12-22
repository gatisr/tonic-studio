// Cycle 51: focus after deleting a document goes to the next card; the style mixer is single-flight; the clone form keeps the user's language; Play cancels another row's delete confirmation.
const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
const LONG = { timeout: 30_000 };
const DELAY_MS = 300; // the DELETE answer arrives after the SSE `deleted` event
const job = async (request, text) => (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: 0 } })).json()).id;
const status = async (request, id) => (await (await request.get(`/api/jobs/${id}`)).json()).status;

for (const slow of [false, true]) {
  test(`u1 deleting the top card from the keyboard focuses the next card${slow ? ' (answer held)' : ''}`, async ({ page, request }) => {
    const ids = [await job(request, 'One. Short text.'), await job(request, 'Two. Short text.')];
    try {
      for (const id of ids) await expect.poll(() => status(request, id), LONG).toBe('completed');
      await page.route('**/api/jobs/*', async (r) => {
        if (!slow || r.request().method() !== 'DELETE') return r.fallback();
        const response = await r.fetch();
        await new Promise((x) => setTimeout(x, DELAY_MS));
        return r.fulfill({ response });
      });
      await page.goto('/#documents');
      const order = async () => page.evaluate(() => [...document.querySelectorAll('#jobs .job')].map((a) => a.dataset.id));
      await expect.poll(async () => (await order()).length, T).toBeGreaterThan(1);
      await page.waitForLoadState('networkidle');
      const [top, next] = await order(); // the newest first
      const card = page.locator(`#jobs [data-id="${top}"]`);
      await card.locator('[data-action="delete"]').focus();
      await page.keyboard.press('Enter');
      await card.locator('[data-action="delete-keep"]').focus();
      await page.keyboard.press('Enter');
      await expect(card).toHaveCount(0, T);
      await expect.poll(() => page.evaluate(() => document.activeElement.closest('.job')?.dataset.id), T).toBe(next);
      expect(await page.evaluate(() => document.activeElement.tagName)).toBe('BUTTON');
    } finally { for (const id of ids) await request.delete(`/api/jobs/${id}`); }
  });
}

test('u2 a double click on Save style sends one request and keeps the "Saved" line', async ({ page, request }) => {
  const name = `dbl${Date.now() % 100_000}`;
  let posts = 0;
  await page.route('**/v1/styles/mix', (r) => { posts++; return r.fallback(); });
  try {
    await page.goto('/#voices');
    await page.locator('summary', { hasText: 'Mix a style' }).click();
    await expect(page.locator('#mix-rows select')).toHaveCount(2, T);
    await page.waitForLoadState('networkidle');
    await page.locator('#mix-name').fill(name);
    await page.locator('#mixer button[type=submit]').dblclick();
    await expect(page.locator('#mix-status')).toContainText(`Saved “${name}”`, T);
    await page.waitForTimeout(DELAY_MS);
    expect(posts).toBe(1);
    await expect(page.locator('#mix-status')).toContainText(`Saved “${name}”`);
    await expect(page.locator('#mix-replace')).toBeHidden();
  } finally { await request.delete(`/api/voices/${name}`); }
});

test('u3 the language the user picked comes back when the engine has it again', async ({ page }) => {
  const open = (eng) => page.locator(`#vsec-${eng} summary`, { hasText: 'New voice from a recording' }).click();
  await page.goto('/#voices');
  await open('mock-cloned');
  await expect(page.locator('#vsec-mock-cloned #cv-lang')).toHaveCount(1, T);
  await page.waitForLoadState('networkidle');
  await page.locator('#cv-lang').selectOption('x005');
  await open('mock-fixed');
  await expect(page.locator('#vsec-mock-fixed #cv-lang')).toHaveCount(1, T);
  const note = () => page.locator('#cv-lang').evaluate((s) => s.closest('.field').textContent);
  expect(await page.locator('#cv-lang').inputValue()).not.toBe('x005');
  expect(await note()).toContain('switched to');
  await open('mock-cloned');
  await expect(page.locator('#vsec-mock-cloned #cv-lang')).toHaveCount(1, T);
  await expect(page.locator('#cv-lang')).toHaveValue('x005');
  expect(await note()).not.toContain('switched to');
});

test('n1 Play on another row closes the first row\'s delete confirmation', async ({ page }) => {
  const files = ['a-c51.mp3', 'b-c51.mp3'].map((name) => ({ name, size_bytes: 1, modified_at: 1, job_id: null, job_title: null }));
  await page.route('**/api/files', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { files } }) : r.fallback()));
  await page.goto('/#files');
  await expect(page.locator('#files-body tr')).toHaveCount(2, T);
  await page.waitForLoadState('networkidle');
  await page.locator('#files-body tr[data-name="a-c51.mp3"] [data-file="delete"]').click();
  await expect(page.getByText('Delete this MP3?')).toHaveCount(1);
  await page.locator('#files-body tr[data-name="b-c51.mp3"] [data-file="play"]').click();
  await expect(page.getByText('Delete this MP3?')).toHaveCount(0);
});

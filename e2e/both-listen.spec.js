const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

// Listening while converting plays the done parts; when the job completes, playback continues at the
// same spot in the merged file instead of starting over.
const SENTENCE = 'This sentence is read by the mock engine in about ten milliseconds per character. ';
const state = (page) => page.evaluate(() => {
  const a = document.querySelector('#audio');
  return { t: a.currentTime, stream: a.src.endsWith('/stream'), paused: a.paused };
});

for (const [name, throttle] of [['behind the conversion', 1500], ['caught up and waiting', 5000]]) {
  test(`listening ${name} continues at the same spot when the job completes`, async ({ page, request }) => {
    test.setTimeout(60000);
    const text = Array.from({ length: 3 }, (_, i) => `Part ${i}. ${SENTENCE.repeat(3)}`).join('\n\n');
    const r = await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: throttle } });
    expect(r.ok()).toBeTruthy();
    const id = (await r.json()).id;
    try {
      await page.goto('/#documents');
      await page.locator(`[data-id="${id}"] [data-action="listen"]`).click();
      await expect.poll(async () => (await (await request.get(`/api/jobs/${id}`)).json()).status, { timeout: 45000 }).toBe('completed');
      await expect.poll(async () => (await state(page)).stream).toBe(true);
      const s = await state(page);
      expect(s.paused).toBe(false);
      expect(s.t).toBeGreaterThan(2); // past the first part, not back at 0
    } finally { await request.delete(`/api/jobs/${id}`); }
  });
}

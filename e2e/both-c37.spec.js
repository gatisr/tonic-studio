const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20000 };
test('u3: pressing play while waiting does not skip the awaited part', async ({ page, request }) => {
  test.setTimeout(90000);
  const S = 'This sentence is read by the mock engine. ';
  const text = Array.from({ length: 4 }, (_, i) => `Part ${i}. ${S}`).join('\n\n');
  const id = (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: 9000 } })).json()).id;
  await page.goto('/#documents');
  await page.evaluate(() => { window.__srcs = []; const a = document.querySelector('#audio'); a.addEventListener('loadstart', () => window.__srcs.push(a.src.replace(/^.*\/chunks\//, ''))); });
  await page.locator(`[data-id="${id}"] [data-action="listen"]`).click({ timeout: 30000 });
  await expect(page.locator('#player-sub')).toContainText('Waiting for the next part', { timeout: 30000 });
  const dur = await page.evaluate(() => document.querySelector('#audio').duration);
  await page.evaluate(() => document.querySelector('#audio').play());
  await page.waitForTimeout(dur * 1000 + 600);
  await expect.poll(async () => (await (await request.get(`/api/jobs/${id}`)).json()).done_chunks, { timeout: 40000 }).toBeGreaterThanOrEqual(3);
  await page.waitForTimeout(1500);
  const parts = (await page.evaluate(() => window.__srcs)).map((s) => s.match(/^(\d+)\/audio/)?.[1]).filter(Boolean).map(Number);
  expect(parts.slice(0, 3)).toEqual([0, 1, 2]);
  await request.delete(`/api/jobs/${id}`);
});

test('u5: the new routes read in words on the Activity page', async ({ page, request }) => {
  const [m] = await (await request.get('/api/models')).json();
  await request.patch(`/api/models/${m.engine}`, { data: { text_rules: m.text_rules } });
  await request.post(`/api/models/${m.engine}/unload`);
  await request.post(`/api/models/${m.engine}/load`);
  await page.goto('/#activity');
  const list = page.locator('#activity-list'), name = (await (await request.get('/api/engines')).json()).find((e) => e.name === m.engine).display ?? m.engine[0].toUpperCase() + m.engine.slice(1);
  await expect(list).toContainText(`Loaded the ${name} engine`, T);
  await expect(list).toContainText(`Unloaded the ${name} engine`);
  await expect(list).toContainText(`Changed settings of the ${name} engine`);
});


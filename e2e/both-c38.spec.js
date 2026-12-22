const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20000 };

test('u6: POST /v1/styles/mix reads in words on the Activity page', async ({ page, request }) => {
  const st = (await (await request.get('/v1/styles')).json()).styles.filter((s) => s.engine === 'mock' || !s.engine).map((s) => s.name);
  const r = await request.post('/v1/styles/mix', { data: { name: 'c38_mix', parts: [{ style: st[0], weight: 1 }, { style: st[1], weight: 1 }], overwrite: true } });
  expect(r.ok()).toBeTruthy();
  await page.goto('/#activity');
  await expect(page.locator('#activity-list')).toContainText('Mixed a voice', T);
  await request.delete('/api/voices/c38_mix').catch(() => {});
});


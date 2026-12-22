const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };

// u2: one engine on: the power box explains two things; each ⓘ has its own key
test('one engine on: the two explanations in a power box have different keys', async ({ page, request }) => {
  for (const e of ['mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: false } });
  try {
    await page.goto('/#settings');
    await expect(page.locator('#set-on-mock-why .info')).toBeVisible(T);
    await expect(page.locator('#set-rm-mock-why .info')).toBeVisible(T);
    const keys = await page.locator('[data-engine="mock"] .info').evaluateAll((l) => l.map((e) => e.dataset.key));
    expect(new Set(keys).size).toBe(keys.length);
  } finally { for (const e of ['mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: true } }); }
});

// nit: a carried (half-chosen) select value yields when the server changes the selection
test('a half-chosen Custom… throttle yields to a throttle changed elsewhere', async ({ page, request }) => {
  const text = Array.from({ length: 30 }, (_, i) => `Sentence ${i} here.`).join(' ');
  const id = (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: 1500 } })).json()).id;
  await request.post(`/api/jobs/${id}/pause`);
  await page.goto('/');
  const sel = page.locator(`#thr-${id}`);
  await expect(page.locator(`#job-${id}`)).toHaveClass(/paused/, T);
  await sel.selectOption('custom');
  await request.patch(`/api/jobs/${id}`, { data: { throttle_ms: 4000 } });
  await expect(sel).toHaveValue('4000', T);
  await expect(page.locator(`#job-${id} [data-action="throttle-custom"]`)).toBeHidden();
  await request.delete(`/api/jobs/${id}?delete_output=true`);
});

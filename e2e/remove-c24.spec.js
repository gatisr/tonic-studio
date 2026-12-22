const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

// Server: --both (own server, files are deleted). The saved mode must apply after a turn-on.
const POLL = { timeout: 10_000 };
const POLL_MS = 3000; // longer than a status-bar poll
const allOn = async ({ request }) => { for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await request.patch(`/api/models/${e}`, { data: { enabled: true } }); };
test.beforeEach(allOn);
test.afterEach(allOn);

test('one Settings turn-on reloads the engines and voices exactly once', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files'); // a real download: the turn-on lasts longer than a status-bar poll
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
  const n = { engines: 0, styles: 0 };
  page.on('request', (r) => { const u = new URL(r.url()).pathname; if (u === '/api/engines') n.engines++; if (u === '/v1/styles') n.styles++; });
  await page.locator('#set-on-mock-fixed').check();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is on.', POLL);
  await page.waitForTimeout(POLL_MS); // a second, hook-driven reload would show up
  expect(n).toEqual({ engines: 1, styles: 1 });
  await expect(page.locator('#set-mode-mock-fixed')).toHaveValue('pinned'); // the saved mode applies after turn-on
});

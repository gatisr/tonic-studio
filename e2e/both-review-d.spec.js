const { test, expect } = require('@playwright/test');

// Review cycle 13, c1: a programming error behind a catch must reach the console (the settle() guard in the other specs fails on it).
// No settle() here: these tests provoke the errors on purpose and assert them.
const logged = (page) => { const l = []; page.on('pageerror', (e) => l.push(e.message)); page.on('console', (m) => m.type() === 'error' && l.push(m.text())); return l; };
const droppingFirstEngine = (page, url) => page.route(url, async (route) => route.fulfill({ json: (await (await route.fetch()).json()).slice(1) }));

test('c1: a render TypeError in the resource bar is logged, not turned into "Resource usage unavailable" silently', async ({ page }) => {
  const l = logged(page);
  await droppingFirstEngine(page, '**/api/models');
  await page.goto('/');
  await expect.poll(() => l.some((m) => /TypeError/.test(m))).toBe(true);
});

test('c1: an API error is still handled quietly', async ({ page }) => {
  const l = logged(page);
  await page.route('**/api/stats', (route) => route.fulfill({ status: 500, json: { error: { message: 'boom' } } }));
  await page.goto('/');
  await expect(page.locator('#sb-items')).toContainText('Resource usage unavailable');
  expect(l.filter((m) => !m.startsWith('Failed to load resource'))).toEqual([]);
});

test.describe('guarded by the page-error guard', () => { // c4: only the two deliberate-error tests above skip it
  require('./helpers').settle(test);

  test('c-nits: the busy Load button has an ⓘ and its own tooltip text, and Voice is described by its hint', async ({ page }) => {
    await page.route('**/api/models', async (route) => {
      const models = await (await route.fetch()).json();
      await route.fulfill({ json: models.map((m) => (m.engine === 'mock-cloned' ? { ...m, state: 'loading' } : m)) });
    });
    await page.goto('/');
    await expect(page.locator('#statusbar [data-engine="mock-cloned"] .info')).toHaveAttribute('title', /finished loading/);
    await expect(page.locator('#statusbar [data-engine="mock-cloned"] button[data-act]')).toHaveAttribute('title', 'Available once the model has finished loading'); // c2: not a literal ${BUSY_NOTE}
    await expect(page.locator('#voice')).toHaveAttribute('aria-describedby', /voice-hint/);
  });
});

test('c1: a programming error in the settings save is logged, not shown as a status', async ({ page }) => {
  const l = logged(page);
  await page.route('**/api/settings', (route) => (route.request().method() === 'PATCH' ? route.fulfill({ status: 204 }) : route.continue())); // the UI reads null
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset').first()).toBeVisible(); // loaded: a later load would reset the field
  await page.locator('#set-wkind').selectOption('openai'); // a changed field to save; the reply is null
  await page.locator('#set-save').click();
  await expect.poll(() => l.some((m) => /TypeError/.test(m))).toBe(true);
});

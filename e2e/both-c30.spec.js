const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 15_000 };
const patch = (request, engine, data) => request.patch(`/api/models/${engine}`, { data });
const allOn = async ({ request }) => {
  for (const e of ['mock', 'mock-cloned', 'mock-fixed']) await patch(request, e, { enabled: true, mode: 'pinned' });
};
test.beforeEach(allOn);
test.afterAll(allOn);
const active = (page) => page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'BODY' : (a.closest('p')?.id || a.id || a.tagName); });

// c30 u1: a focused ⓘ keeps the focus through every redraw; a Settings action does not pull the focus to the switch.
test('a focused ⓘ survives a Settings turn-on and the one that follows', async ({ page, request }) => {
  await patch(request, 'mock-cloned', { enabled: false });
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-cloned')).not.toBeChecked(T);
  await page.locator('#set-on-mock-cloned').check();
  const info = page.locator('#set-rm-mock-why .info');
  await info.focus();
  await expect(page.locator('#set-status')).toContainText(/is on|turned off|Couldn/, T);
  await page.waitForTimeout(300);
  expect(await active(page)).toBe('set-rm-mock-why');
});

test('a focused ⓘ survives an engine switched elsewhere (the status bar poll)', async ({ page, request }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-cloned')).toBeChecked(T);
  await page.locator('#set-rm-mock-why .info').focus();
  await patch(request, 'mock-cloned', { enabled: false });
  await expect(page.locator('#set-on-mock-cloned')).not.toBeChecked(T);
  await page.waitForTimeout(500);
  expect(await active(page)).toBe('set-rm-mock-why');
});

test('the Documents form ⓘ keeps the focus when another engine is switched', async ({ page, request }) => {
  await page.goto('/');
  await expect(page.locator('#voice option[value="xx-female"]')).toBeAttached(T);
  await page.selectOption('#voice', 'xx-female');
  await page.locator('#advanced summary').click();
  await expect(page.locator('#speed-why .info')).toBeVisible();
  await page.locator('#speed-why .info').focus();
  await patch(request, 'mock-cloned', { enabled: false });
  await expect(page.locator('#sb-items [data-engine="mock-cloned"]')).toContainText('Off', T);
  await page.waitForTimeout(4500); // the reloader's turn
  expect(await active(page)).toBe('speed-why');
});

// c30 u1 root (b): act() gives the focus back only if it was the action's before, and the redraw lost it.
test('Settings does not take the focus after an action started elsewhere', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-cloned')).toBeChecked(T);
  await page.locator('#set-wurl').focus(); // typing here; the switch is flipped by code, no focus on it
  await page.evaluate(() => {
    const sw = document.querySelector('#set-on-mock-cloned');
    sw.checked = false; sw.dispatchEvent(new Event('change', { bubbles: true }));
    document.activeElement.blur(); // a redraw dropping the focus to the body
  });
  await expect(page.locator('#set-status')).toContainText(/is off|Couldn/, T);
  await page.waitForTimeout(300);
  expect(await active(page)).toBe('BODY');
});

// c30 u2: the focused button of one engine stays while another engine's chip changes shape.
test('a status bar button keeps the focus while another engine turns on', async ({ page, request }) => {
  await patch(request, 'mock-cloned', { enabled: false });
  await page.goto('/#files');
  const b = page.locator('#sb-items .sb-engine').first().locator('button');
  await expect(b).toBeVisible(T);
  await b.focus();
  const was = await b.evaluate((n) => n.closest('.sb-engine').dataset.engine);
  await patch(request, 'mock-cloned', { enabled: true });
  await expect(page.locator('#sb-items [data-engine="mock-cloned"] button')).toBeAttached(T);
  expect(await page.evaluate(() => document.activeElement.closest('.sb-engine')?.dataset.engine)).toBe(was);
});

// c30 nit: a locked switch says why.
test('the switch locked during a turn-on explains itself', async ({ page, request }) => {
  await patch(request, 'mock-cloned', { enabled: false });
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-cloned')).not.toBeChecked(T);
  await page.locator('#set-on-mock-cloned').check();
  await expect(page.locator('#set-on-mock-cloned-why')).toContainText('Locked while this runs', T);
  await expect(page.locator('#set-status')).toContainText(/is on|Couldn/, T);
  await expect(page.locator('#set-on-mock-cloned-why')).toBeHidden(T);
});

// c30 nit: a document whose voice's engine is off shows the voice's name, not its id.
test('a document of a turned-off engine names its voice', async ({ page, request }) => {
  const id = (await (await request.post('/api/jobs', { data: { text: 'Hello there.', voice: 'xx-female', lang: 'en', steps: 2, throttle_ms: 0 } })).json()).id;
  try {
    await page.goto('/#files');
    await expect(page.locator('.meta').first()).toContainText('(Mock-fixed)', T); // loaded while on: the label is known
    await patch(request, 'mock-fixed', { enabled: false });
    await expect(page.locator('#sb-items [data-engine="mock-fixed"]')).toContainText('Off', T);
    await expect(page.locator('.meta').first()).toContainText('engine off', T);
    await expect(page.locator('.meta').first()).not.toContainText('xx-female');
  } finally { await request.delete(`/api/jobs/${id}`); }
});

// c30 nit: the form moved off a turned-off voice remembers the new voice, so its steps match.
test('the form moved off a turned-off voice remembers the new one', async ({ page, request }) => {
  await page.goto('/');
  await expect(page.locator('#voice option[value="xx-female"]')).toBeAttached(T);
  await page.selectOption('#voice', 'xx-female');
  await patch(request, 'mock-fixed', { enabled: false });
  await expect(page.locator('#voice')).not.toHaveValue('xx-female', { timeout: 8000 });
  const v = await page.locator('#voice').inputValue();
  expect(await page.evaluate(() => localStorage.getItem('form:voice'))).toBe(v);
});

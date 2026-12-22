const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });

// The third mock engine, "mock-fixed", has built-in voices (xx-female, xx-male), no speed and no steps.
const FIXED = '#voice optgroup[label="Mock-fixed"]';
const withLatvian = (page) => page.route('**/v1/styles', async (route) => {
  const res = await route.fetch();
  const body = await res.json();
  body.styles.push({ name: 'lv-female', engine: 'mock-fixed', kind: 'builtin', path: null }, { name: 'lv-male', engine: 'mock-fixed', kind: 'builtin', path: null });
  await route.fulfill({ response: res, json: body });
});

// Mock-fixed's own languages are Supertonic's: "xx" is no language of it unless a test adds it.
const withXx = (page) => page.route('**/api/engines', async (route) => {
  const res = await route.fetch();
  await route.fulfill({ response: res, json: (await res.json()).map((e) => (e.name === 'mock-fixed' ? { ...e, languages: [...e.languages, { code: 'xx', name: 'xx' }] } : e)) });
});

test('the picker groups built-in voices under their engine, with display names', async ({ page }) => {
  await withLatvian(page);
  await page.goto('/');
  await expect(page.locator(FIXED)).toHaveCount(1);
  await expect(page.locator(`${FIXED} option`)).toHaveText(['Latvian · female', 'Latvian · male', 'xx · female', 'xx · male']);
});

test('a big built-in list puts the voices of the form\'s language first', async ({ page }) => {
  await withLatvian(page);
  await page.goto('/');
  await expect(page.locator(`${FIXED} option`)).toHaveCount(4); // loaded; English: none of them speak it, so no language group
  await expect(page.locator('#voice optgroup[label="Mock-fixed · Latvian (lv)"]')).toHaveCount(0);
  await page.locator('#lang').selectOption('lv');
  await expect(page.locator('#voice optgroup[label="Mock-fixed · Latvian (lv)"] option')).toHaveText(['Latvian · female', 'Latvian · male']);
  await expect(page.locator('#voice optgroup[label="Mock-fixed · other languages"] option')).toHaveText(['xx · female', 'xx · male']);
  await expect(page.locator('#voice optgroup').nth(1)).toHaveAttribute('label', 'Mock-fixed · Latvian (lv)'); // right after Mock's own group
});

test('a built-in voice turns steps off with an explanation and leaves them out of the summary', async ({ page }) => {
  await page.goto('/');
  await page.locator('#voice').selectOption('xx-female');
  await expect(page.locator('#voice-hint')).toHaveText('Mock-fixed · built-in voice · fast · no speed or steps control');
  await page.locator('#advanced summary').click();
  await expect(page.locator('#steps')).toBeVisible();
  await expect(page.locator('#steps')).toBeDisabled();
  await expect(page.locator('#steps-why')).toContainText('Mock-fixed has no quality steps.');
  await expect(page.locator('#steps-why .info')).toBeVisible();
  await expect(page.locator('#adv-summary')).not.toContainText('steps');
  await page.locator('#voice').selectOption('M1');
  await expect(page.locator('#steps')).toBeEnabled();
  await expect(page.locator('#steps-why')).toBeHidden();
  await expect(page.locator('#adv-summary')).toContainText('steps');
});

test('the language select of the built-in voices lists every language of a voice, marking those the engine cannot speak', async ({ page }) => {
  await withLatvian(page);
  await page.goto('/#voices');
  await expect(page.locator('#vsec-mock-fixed #bi-lang option')).toHaveText(['Latvian (lv)', 'xx (xx) (voice only)']); // hiding xx-female/xx-male would lose voices silently
});

test('the Voices page has a section with a language select, Try and Set as default, and no forms', async ({ page, request }) => {
  await withLatvian(page);
  await withXx(page);
  await page.goto('/#voices');
  const sec = page.locator('#vsec-mock-fixed');
  await expect(sec).toContainText('33 languages · built-in voices · fast');
  await expect(sec.locator('#import-form, #mixer')).toHaveCount(0);
  await expect(sec.locator('details')).toHaveCount(1); // only "New voice from a recording": it clones, so it has its own list
  await expect(sec.locator('.clone-list')).toContainText('No cloned voices yet');
  await expect(sec.locator('#bi-lang option')).toHaveText(['Latvian (lv)', 'xx (xx)']);
  await expect(sec.locator('#builtin-list li')).toHaveCount(2); // only the chosen language, not every voice
  await sec.locator('#bi-lang').selectOption('xx');
  await expect(sec.locator('#builtin-list li')).toHaveText([/xx · female/, /xx · male/]);
  const preview = page.waitForRequest((r) => r.url().endsWith('/api/preview'));
  await sec.getByRole('button', { name: /Try.*xx · female/ }).click();
  expect((await preview).postDataJSON()).toMatchObject({ voice: 'xx-female', steps: 1 });
  try {
    await sec.getByRole('button', { name: /Set as default.*xx · male/ }).click();
    await expect(page.locator('#builtin-status')).toContainText('“xx · male” is now the default voice.');
    await expect(sec.locator('#builtin-list li[data-name="xx-male"]')).toContainText('Default');
    await expect(page.locator('#voice-default')).toContainText('Default voice: xx · male');
    await expect(sec.locator('#bi-lang')).toHaveValue('xx');
  } finally { await request.patch('/api/settings', { data: { default_voice: '' } }); }
});

test('Settings offers built-in voices by display name', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator(`#set-voice optgroup[label="Mock-fixed"] option`)).toHaveText(['xx · female', 'xx · male']);
});

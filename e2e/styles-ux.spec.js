const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

// UX review with one engine only (the Styles mock).
test('without a cloning engine: one rules switch, Whisper folded with its reason, one engine in About', async ({ page }) => {
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-apply input')).toHaveCount(1);
  await expect(page.locator('#norm-apply input')).toBeEnabled(); // Supertonic can switch its rules off
  await page.goto('/#settings');
  await expect(page.locator('#set-engines fieldset')).toHaveCount(1);
  await expect(page.locator('#set-whisper')).toHaveJSProperty('open', false);
  await expect(page.locator('#set-whisper-hint')).toBeHidden();
  await page.locator('#set-whisper > summary').click();
  await expect(page.locator('#set-whisper-hint')).toContainText('No voice-cloning engine is installed');
  await page.goto('/#about');
  await expect(page.locator('#about-engines li')).toHaveCount(1);
  await expect(page.locator('#about-facts')).toContainText('2 styles · 0 cloned');
});

test('the form hint has no clone wording and the summary keeps the speed', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#voice-hint')).toHaveText('Mock · style · fast');
  await expect(page.locator('#adv-summary')).toContainText('×');
});

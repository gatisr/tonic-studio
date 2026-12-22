const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test('voices page lists the styles and keeps the import', async ({ page }) => {
  await page.goto('/#voices');
  await expect(page.locator('#voice-list')).toContainText('M1');
  await expect(page.locator('#voice-list')).toContainText('F1');
  await page.getByText('Import a .json style').click();
  await expect(page.locator('#import-form')).toBeVisible();
  await expect(page.locator('#imp-file')).toBeEnabled();
});

test('each missing cloning engine is one muted line saying it is not installed', async ({ page }) => {
  await page.goto('/#voices');
  await expect(page.locator('#voice-sections > section')).toHaveCount(1);
  await expect(page.locator('.vsec-missing')).toHaveCount(2);
  await expect(page.locator('.vsec-missing').first()).toContainText('OmniVoice is not installed. It clones a voice from a short recording');
  await expect(page.locator('.vsec-missing').last()).toContainText('VoXtream is not installed. It speaks many languages with built-in voices and can also clone a voice (Tonic Metal).');
  await expect(page.locator('#clone-form')).toBeHidden();
  await expect(page.locator('.clone-list')).toHaveCount(0);
});

test('speed is enabled and the text rules have no notice', async ({ page }) => {
  await page.goto('/');
  await page.locator('#advanced > summary').click();
  await expect(page.locator('#speed')).toBeEnabled();
  await expect(page.locator('#speed-why')).toBeHidden();
  await expect(page.locator('#steps')).toHaveAttribute('max', '50');
  await expect(page.locator('#steps')).toHaveValue('2'); // the server's default_steps
  await expect(page.locator('#voice option')).toHaveCount(2);
  await page.goto('/#normalizers');
  await expect(page.locator('#norm-source-why')).toBeHidden();
  await expect(page.locator('#statusbar')).toContainText('MB');
});

test('a voice preview shows a player that can stop it', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#preview-audio')).toBeHidden();
  await expect(page.locator('#preview-btn')).toBeEnabled();
  await page.locator('#preview-btn').click();
  await expect(page.locator('#preview-audio')).toBeVisible();
});

test('the resource bar and the settings show the one engine; its text rules can be switched', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#statusbar [data-engine]')).toHaveCount(1);
  await expect(page.locator('#statusbar')).toContainText('● ready');
  await page.goto('/#settings');
  await expect(page.locator('#set-voice optgroup')).toHaveCount(1);
  await expect(page.locator('#set-engines fieldset')).toHaveCount(1);
  await expect(page.locator('#set-rules-mock')).toBeEnabled(); // the Styles mock can switch its rules off, like Supertonic
  await expect(page.locator('#set-rules-mock-why')).toBeHidden();
});

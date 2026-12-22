const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });

// Server: --both --fresh. Only "mock" is on; "mock-cloned" and "mock-fixed" start off with nothing downloaded.
const FIXED = '#voice optgroup[label="Mock-fixed"]';
const block = (page, name) => page.locator(`.set-engine[data-engine="${name}"]`);

test('an engine that is off says so everywhere and offers no voices', async ({ page }) => {
  await page.goto('/');
  await expect(page.locator('#voice optgroup')).toHaveCount(1);
  await expect(page.locator(FIXED)).toHaveCount(0);
  await expect(page.locator('.sb-engine[data-engine="mock-fixed"]')).toContainText('Off — turn on in Settings');
  await expect(page.locator('.sb-engine[data-engine="mock-fixed"] button')).toHaveCount(0);
  await page.goto('/#voices');
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toContainText('Off — turn on in Settings');
  await expect(page.locator('#vsec-mock-fixed')).toHaveCount(0);
});

test('Settings: the speech-recognition hint says the cloning engines are off, and leads to their switch', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-whisper-hint')).toContainText('Mock-cloned and Mock-fixed can clone voices but are turned off');
  await page.locator('#set-whisper-h').click(); // folded: no engine can clone yet
  await page.locator('#set-whisper-hint button').click();
  await expect(page.locator('#set-on-mock-cloned')).toBeFocused();
});

test('Settings: the last engine on cannot be turned off, and unavailable removal says why', async ({ page }) => {
  await page.goto('/#settings');
  const sw = page.locator('#set-on-mock');
  await expect(sw).toBeChecked();
  await expect(sw).toBeDisabled();
  await expect(page.locator('#set-on-mock-why')).toContainText('The last engine that is turned on cannot be turned off.');
  await expect(page.locator('#set-rm-mock')).toBeDisabled();
  await expect(page.locator('#set-rm-mock-why')).toContainText('managed outside Tonic Studio');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
  await expect(page.locator('#set-rm-mock-fixed')).toBeDisabled();
  await expect(page.locator('#set-rm-mock-fixed-why')).toContainText('Nothing is downloaded yet.');
  await expect(block(page, 'mock-fixed').locator('[data-f="mode"]')).toBeHidden(); // an off engine has no memory settings
});

test('turning an engine on brings its voices, turning it off takes them away', async ({ page, request }) => {
  await page.goto('/#settings');
  await page.locator('#set-on-mock-fixed').check();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is on.');
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked();
  await expect(page.locator('#set-on-mock')).toBeEnabled(); // no longer the last one
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"] option')).toHaveText(['xx · female', 'xx · male']);
  await page.goto('/#voices');
  await expect(page.locator('#vsec-mock-fixed')).toBeVisible();
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toHaveCount(0);
  await page.goto('/');
  await expect(page.locator(`${FIXED} option`)).toHaveText(['xx · female', 'xx · male']);
  await page.goto('/#settings'); // back to the fresh state: the repeat run starts from it
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is off.');
  await expect(page.locator('#set-voice optgroup[label="Mock-fixed"]')).toHaveCount(0);
  await expect(page.locator('#set-on-mock')).toBeDisabled();
  await request.delete('/api/models/mock-fixed/files'); // turning it on downloaded its files: fresh again
});

test('Settings: an engine whose files are managed elsewhere shows no size on its Remove button', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-rm-mock')).not.toContainText('(');
  await expect(page.locator('#set-rm-mock-fixed')).toContainText('Remove downloaded files ('); // a removable engine shows its size
});

test('Voices: a section opened while its engine downloads follows it to ready', async ({ page, request }) => {
  const READY_MS = 15_000; // the mock's download plus load, and a status-bar poll
  await page.goto('/#settings');
  await page.locator('#set-on-mock-fixed').check();
  await expect(page.locator('.set-engine[data-engine="mock-fixed"] .set-state')).toContainText(/downloading|loading/);
  await page.goto('/#voices');
  const badge = page.locator('#vsec-mock-fixed .vsec-state');
  await expect(badge).toContainText(/downloading|loading|ready/);
  await expect(page.locator('#sb-items [data-engine="mock-fixed"] .sb-state')).toContainText('ready', { timeout: READY_MS });
  await expect(badge).toContainText('ready'); // in step with the status bar, without leaving the page
  await page.goto('/#settings'); // back to the fresh state
  await page.locator('#set-on-mock-fixed').uncheck();
  await expect(page.locator('#set-status')).toHaveText('Mock-fixed is off.');
  await request.delete('/api/models/mock-fixed/files');
});

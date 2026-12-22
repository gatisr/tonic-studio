const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

// Server: --both. The files are removed for good, but turning the engine on again downloads them (the mock "downloads" 2 kB), so every repetition starts as the first did.
const [engine, label] = ['mock-cloned', 'Mock-cloned'];

test('removing an engine\'s files asks first, turns it off and keeps its cloned voices', async ({ page, request }) => {
  const id = await createVoice(request, 'Keeper', 'lv', engine);
  try {
    await page.goto('/#settings');
    const rm = page.locator(`#set-rm-${engine}`), box = page.locator(`.set-engine[data-engine="${engine}"] .set-confirm`);
    await expect(rm).toContainText('Remove downloaded files (2 kB)');
    await rm.click();
    await expect(box).toContainText(`${label} turns off and its downloaded files (2 kB) are deleted. 1 voice is kept — they come back when you turn the engine on again.`);
    await box.getByRole('button', { name: 'Keep the files' }).click();
    await expect(box).toBeHidden();
    await expect(rm).toBeVisible();
    await rm.click();
    await box.getByRole('button', { name: 'Remove files' }).click();
    await expect(page.locator('#set-status')).toHaveText(`Removed the files of ${label}.`);
    await expect(page.locator(`#set-on-${engine}`)).not.toBeChecked();
    await expect(page.locator(`#set-rm-${engine}`)).toBeDisabled();
    await expect(page.locator(`#set-rm-${engine}-why`)).toContainText('Nothing is downloaded yet.');
    await expect(page.locator('#set-voice option', { hasText: 'Keeper' })).toHaveCount(0); // its voices are not offered while it is off
    await page.goto('/#voices');
    await expect(page.locator(`.vsec-off[data-engine="${engine}"]`)).toContainText('Off — turn on in Settings');
    await page.goto('/#settings');
    await page.locator(`#set-on-${engine}`).check();
    await expect(page.locator('#set-status')).toHaveText(`${label} is on.`);
    await expect(page.locator(`#set-voice optgroup[label="Your voices"] option`, { hasText: `Keeper · ${label}` })).toHaveCount(1); // the voice came back
  } finally { await deleteVoice(request, id); }
});

test('turning an engine on or off keeps what was typed elsewhere on the page', async ({ page }) => {
  await page.goto('/#settings');
  await expect(page.locator('#set-idle-mock-fixed')).toBeAttached(); // the form is filled in
  const url = page.locator('#set-wurl'), idle = page.locator('#set-idle-mock-fixed');
  await page.locator('#set-wkind').selectOption('wyoming');
  await url.fill('tcp://typed:1');
  await page.locator('#set-mode-mock-fixed').selectOption('idle');
  await idle.fill('77');
  const sw = page.locator('#set-on-mock-cloned'), was = await sw.isChecked(); // the other test leaves it on or off
  await sw.click();
  await expect(page.locator('#set-status')).toHaveText(`Mock-cloned is ${was ? 'off' : 'on'}.`);
  await expect(url).toHaveValue('tcp://typed:1');
  await expect(idle).toHaveValue('77');
  await sw.click(); // as found
  await expect(page.locator('#set-status')).toHaveText(`Mock-cloned is ${was ? 'on' : 'off'}.`);
  await expect(url).toHaveValue('tcp://typed:1');
});

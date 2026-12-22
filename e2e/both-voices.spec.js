const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const sineWav = require('./wav');

test.describe.configure({ mode: 'serial' });

const mixer = (page) => page.locator('#mixer');
const openMixer = async (page) => { await page.goto('/#voices'); await page.getByText('Mix a style').click(); };
const save = async (page, name) => { await page.locator('#mix-name').fill(name); await mixer(page).getByRole('button', { name: 'Save style' }).click(); };
const drop = (request, name) => request.delete(`/api/voices/${name}`);

test('the default voice is named at the top and any style can be made the default', async ({ page, request }) => {
  await page.goto('/#voices');
  await expect(page.locator('#voice-default')).toContainText('Default voice: M1');
  await expect(page.locator('#voice-default')).toContainText('(Mock)');
  await expect(page.locator('#voice-default a')).toHaveAttribute('href', '#settings');
  const row = page.locator('#voice-list li[data-name="F1"]');
  try {
    await row.getByRole('button', { name: /Set as default/ }).click();
    await expect(page.locator('#voice-default')).toContainText('Default voice: F1');
    await expect(row).toContainText('Default');
    await expect(row.getByRole('button', { name: /Set as default/ })).toHaveCount(0);
  } finally { await request.patch('/api/settings', { data: { default_voice: '' } }); }
});

test('mixer: two styles with weights make a custom style that the form offers', async ({ page, request }) => {
  await openMixer(page);
  await expect(mixer(page).locator('.mix-row')).toHaveCount(2);
  await page.locator('#mix-s0').selectOption('M1');
  await page.locator('#mix-s1').selectOption('F1');
  await page.locator('#mix-w0').fill('75');
  await page.locator('#mix-w1').fill('25');
  await expect(page.locator('#mix-result')).toHaveText('Result: M1 75 % · F1 25 %');
  await expect(page.getByLabel('Weight of F1')).toBeVisible();
  const body = page.waitForRequest((r) => r.url().endsWith('/v1/styles/mix'));
  try {
    await save(page, 'Blend1');
    expect((await body).postDataJSON()).toEqual({ name: 'Blend1', parts: [{ style: 'M1', weight: 75 }, { style: 'F1', weight: 25 }], overwrite: false });
    await expect(page.locator('#mix-status')).toContainText('Saved “Blend1”');
    await expect(page.locator('#voice-list li[data-name="Blend1"]')).toBeVisible();
    await page.goto('/');
    await expect(page.locator('#voice option[value="Blend1"]')).toHaveCount(1);
    await expect(page.locator('#voice optgroup[label="Mock"]')).toHaveCount(1);
  } finally { await drop(request, 'Blend1'); }
});

test('mixer: 2 to 4 rows, and an existing custom name offers Replace', async ({ page, request }) => {
  await openMixer(page);
  await expect(mixer(page).getByRole('button', { name: /Remove/ }).first()).toBeDisabled();
  await mixer(page).getByRole('button', { name: '+ Add a style' }).click();
  await mixer(page).getByRole('button', { name: '+ Add a style' }).click();
  await expect(mixer(page).locator('.mix-row')).toHaveCount(4);
  await expect(mixer(page).getByRole('button', { name: '+ Add a style' })).toBeDisabled();
  await mixer(page).getByRole('button', { name: /Remove/ }).last().click();
  await mixer(page).getByRole('button', { name: /Remove/ }).last().click();
  await expect(mixer(page).locator('.mix-row')).toHaveCount(2);
  try {
    await save(page, 'Blend2');
    await expect(page.locator('#mix-status')).toContainText('Saved');
    await save(page, 'Blend2');
    await expect(page.locator('#mix-status')).toContainText('already exists');
    await expect(page.locator('#mix-replace')).toBeVisible();
    const post = page.waitForRequest((r) => r.url().endsWith('/v1/styles/mix'));
    await page.locator('#mix-replace').click();
    expect((await post).postDataJSON().overwrite).toBe(true);
    await expect(page.locator('#mix-status')).toContainText('Saved “Blend2”');
    await save(page, 'M1'); // a built-in name is refused by the server and its message is shown
    await expect(page.locator('#mix-status')).toHaveClass(/error/);
  } finally { await drop(request, 'Blend2'); }
});

test('a ▶ sample pauses the main player and plays in the preview player', async ({ page }) => {
  await page.goto('/#voices');
  await page.locator('#voice-list li[data-name="M1"]').waitFor();
  await page.evaluate(async (b64) => {
    const a = document.getElementById('audio');
    a.src = `data:audio/wav;base64,${b64}`; a.loop = true;
    await a.play();
  }, sineWav(2).toString('base64'));
  expect(await page.evaluate(() => document.getElementById('audio').paused)).toBe(false);
  await page.locator('#voice-list li[data-name="M1"]').getByRole('button', { name: /▶ Try/ }).click();
  await expect(page.locator('#style-status + audio.preview-audio')).toBeVisible();
  expect(await page.evaluate(() => document.getElementById('audio').paused)).toBe(true);
});

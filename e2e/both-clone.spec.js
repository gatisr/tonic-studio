const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const sineWav = require('./wav');

test.describe.configure({ mode: 'serial' });

// The clone form sits in a closed <details> of the OmniVoice section.
const openClone = async (page, eng = 'mock-cloned') => { await page.goto('/#voices'); await page.locator(`#vsec-${eng}`).getByText('New voice from a recording').click(); };

test('both: one section per engine, the forms are closed details inside them', async ({ page }) => {
  await page.goto('/#voices');
  await expect(page.locator('#voice-sections > section')).toHaveCount(3);
  await expect(page.locator('#vsec-mock')).toContainText('Mock');
  await expect(page.locator('#vsec-mock #voice-list')).toContainText('M1');
  await expect(page.locator('#vsec-mock-cloned .clone-list')).toBeVisible();
  await expect(page.locator('.vsec-missing')).toHaveCount(0);
  await expect(page.locator('#import-form')).toBeHidden(); // closed <details>
  await expect(page.locator('#clone-form')).toBeHidden();
  await page.getByText('Import a .json style').click();
  await expect(page.locator('#imp-file')).toBeEnabled();
  await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click();
  await expect(page.locator('#cv-name')).toBeEnabled();
  await expect(page.locator('#cv-lang option').first()).toHaveText(/English/);
});

test('recognize is disabled with an explanation when Whisper is off', async ({ page }) => {
  await openClone(page);
  await expect(page.locator('#cv-recognize')).toBeDisabled();
  await expect(page.locator('#cv-recognize-why')).toContainText('Speech recognition is off');
  await expect(page.locator('#cv-recognize-why a')).toHaveAttribute('href', '#settings');
  await expect(page.locator('#cv-text')).toBeEditable();
});

test('new voice: upload, trim, save, edit, delete', async ({ page }) => {
  await openClone(page);
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-len')).toContainText('4.0 s selected');
  await page.locator('#cv-start').fill('0.5');
  await page.locator('#cv-start').dispatchEvent('change');
  await expect(page.locator('#cv-len')).toContainText('3.5 s selected');
  await page.locator('#cv-name').fill('Anna');
  await page.locator('#cv-lang').selectOption('lv');
  await page.locator('#cv-text').fill('Labdien, es esmu Anna.');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('Saved “Anna”');
  await expect(page.locator('#cv-try')).toBeVisible();
  const preview = page.waitForResponse((r) => r.url().includes('/api/preview'));
  await page.locator('#cv-try').click();
  expect((await preview).status()).toBe(200);
  await expect(page.locator('#cv-status')).not.toContainText('failed');
  await expect(page.locator('#cv-status + audio.preview-audio')).toBeVisible();
  const row = page.locator('#vsec-mock-cloned .clone-list li', { hasText: 'Anna' });
  await expect(row).toBeVisible();
  await expect(page.locator('#voice optgroup[label="Your voices"] option', { hasText: 'Anna' })).toHaveCount(1);

  await row.getByRole('button', { name: /Set as default/ }).click();
  await expect(row).toContainText('Default');
  await row.getByRole('button', { name: /^Edit/ }).click();
  await page.locator('#ce-name').fill('Anna B');
  await page.getByRole('button', { name: 'Save changes' }).click();
  const renamed = page.locator('#vsec-mock-cloned .clone-list li', { hasText: 'Anna B' });
  await expect(renamed).toBeVisible();

  await renamed.getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-cloned .clone-list')).toContainText('No cloned voices yet');
});

test('recording shows a timer and gives a selection', async ({ page }) => {
  await openClone(page);
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-time')).toHaveText('0:01', { timeout: 5000 });
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-len')).toContainText('s selected');
  await expect(page.locator('#cv-save')).toBeEnabled();
});

// ---- editing a cloned voice: only changed fields are sent ----
const { createVoice, deleteVoice } = require('./helpers');
const openEdit = async (page, name) => {
  await page.goto('/#voices');
  const row = page.locator('#vsec-mock-cloned .clone-list li', { hasText: name });
  await row.getByRole('button', { name: /^Edit/ }).click();
  return row;
};
const withVoice = (name, fn) => async ({ page, request }) => {
  const id = await createVoice(request, name);
  try { await fn(page, request, id); } finally { await deleteVoice(request, id); }
};

test('renaming a voice sends only the name (works while the voice is in use)', withVoice('Rena', async (page, request, id) => {
  const bodies = [];
  await page.route(`**/api/voices/${id}`, (route) => {
    if (route.request().method() !== 'PATCH') return route.continue();
    bodies.push(route.request().postDataJSON());
    return bodies.at(-1).ref_text !== undefined ? route.fulfill({ status: 400, json: { error: { message: 'voice is in use' } } }) : route.continue(); // the server's rule for a voice in use
  });
  await openEdit(page, 'Rena');
  await page.locator('#ce-name').fill('Rena B');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.locator('#clone-list-status-mock-cloned')).toContainText('Saved “Rena B”');
  expect(bodies).toEqual([{ name: 'Rena B' }]);
}));

test('a replacement audio sends the transcript with the PUT; a failed PUT changes nothing', withVoice('Repl', async (page, request, id) => {
  const patches = [];
  await page.route(`**/api/voices/${id}`, (route) => { if (route.request().method() === 'PATCH') patches.push(1); return route.continue(); });
  await page.route(`**/api/voices/${id}/audio`, (route) => (route.request().method() === 'PUT' ? route.fulfill({ status: 500, json: { error: { message: 'disk full' } } }) : route.continue()));
  await openEdit(page, 'Repl');
  await page.locator('#ce-text').fill('Jauns teksts.');
  await page.locator('#ce-audio').setInputFiles({ name: 'new.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.locator('#clone-list-status-mock-cloned')).toContainText('disk full');
  expect(patches).toHaveLength(0);
  expect((await (await request.get('/api/voices')).json()).find((v) => v.id === id).ref_text).toBe('Labdien.');
}));

test('a replacement audio longer than 30 s is cut; one shorter than 2 s is refused', withVoice('Cut', async (page, request, id) => {
  await openEdit(page, 'Cut');
  await page.locator('#ce-audio').setInputFiles({ name: 'short.wav', mimeType: 'audio/wav', buffer: sineWav(1) });
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.locator('#clone-list-status-mock-cloned')).toContainText('shorter than 2 s');
  await page.locator('#ce-audio').setInputFiles({ name: 'long.wav', mimeType: 'audio/wav', buffer: sineWav(35) });
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.locator('#clone-list-status-mock-cloned')).toContainText('Saved “Cut”');
  const size = (await (await request.get(`/api/voices/${id}/audio`)).body()).length;
  expect(size).toBeGreaterThan(29 * 24000 * 2);
  expect(size).toBeLessThan(31 * 24000 * 2);
}));

test('without a Styles engine its section is one line saying it is not installed', async ({ page }) => {
  await page.route('**/api/engines', async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).filter((e) => e.cloning) });
  });
  await page.goto('/#voices');
  await expect(page.locator('.vsec-missing').filter({ hasText: 'Supertonic' })).toContainText('Supertonic is not installed');
  await expect(page.locator('#voice-list')).toHaveCount(0);
  await expect(page.locator('#import-form')).toBeHidden();
});

test('a browser that cannot feed the recorder says so, not a ReferenceError', async ({ page }) => {
  await page.addInitScript(() => { AudioContext.prototype.createMediaStreamSource = () => { throw new DOMException('no', 'NotSupportedError'); }; });
  await openClone(page);
  await page.locator('#cv-rec').click();
  await expect(page.locator('#cv-status')).toHaveText('Can\'t record: This browser cannot record audio here. Choose a file instead.');
});

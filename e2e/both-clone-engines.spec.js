const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);
const sineWav = require('./wav');
const { createVoice, deleteVoice } = require('./helpers');

test.describe.configure({ mode: 'serial' });
// Every test here starts with no voices and may fail before it deletes its own: leave none behind.
test.afterEach(async ({ request }) => {
  for (const v of await (await request.get('/api/voices')).json()) await deleteVoice(request, v.id);
});

// Both cloning engines (mock-cloned like OmniVoice, mock-fixed like VoXtream) get their own list and clone details.
const open = async (page, eng) => { await page.goto('/#voices'); await page.locator(`#vsec-${eng}`).getByText('New voice from a recording').click(); };
// Playwright cannot read a multipart body with a file: the page notes the `engine` field itself.
const spyEngine = (page) => page.addInitScript(() => {
  const f = window.fetch;
  window.fetch = (u, o) => { if (o?.body instanceof FormData && String(u).endsWith('api/voices')) window.sentEngine = o.body.get('engine'); return f(u, o); };
});
const clone = async (page, name) => {
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
  await expect(page.locator('#cv-len')).toContainText('4.0 s selected');
  await page.locator('#cv-name').fill(name);
};

test('each cloning engine has its own list and details; one form moves to the opened section', async ({ page }) => {
  await page.goto('/#voices');
  for (const eng of ['mock-cloned', 'mock-fixed']) {
    await expect(page.locator(`#vsec-${eng} .clone-list`)).toContainText('No cloned voices yet');
    await expect(page.locator(`#vsec-${eng} details`, { hasText: 'New voice from a recording' })).toHaveCount(1);
  }
  await expect(page.locator('#vsec-mock details', { hasText: 'New voice from a recording' })).toHaveCount(0); // Supertonic does not clone
  await open(page, 'mock-fixed');
  await expect(page.locator('#vsec-mock-fixed #clone-form')).toBeVisible();
  await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click();
  await expect(page.locator('#vsec-mock-cloned #clone-form')).toBeVisible();
  await expect(page.locator('#vsec-mock-fixed details[open]', { hasText: 'New voice from a recording' })).toHaveCount(0);
  await expect(page.locator('#clone-form')).toHaveCount(1);
});

test('mock-fixed: transcript is not asked for, the first clone says it installs a component, the voice lands in its section and picker group', async ({ page, request }) => {
  await spyEngine(page);
  await open(page, 'mock-fixed');
  await expect(page.locator('#cv-text')).toBeHidden();
  await expect(page.locator('#cv-recognize')).toBeHidden();
  await expect(page.locator('#cv-text-why')).toContainText('not needed');
  await expect(page.locator('#cv-save-why')).toContainText('one-time component of about 1 GB');
  await expect(page.locator('#cv-save-why .info')).toBeVisible();
  await clone(page, 'Fixed Fiona');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('Saved “Fixed Fiona”');
  expect(await page.evaluate(() => window.sentEngine)).toBe('mock-fixed');
  await expect(page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Fixed Fiona' })).toBeVisible();
  await expect(page.locator('#vsec-mock-cloned .clone-list')).not.toContainText('Fixed Fiona');
  await expect(page.locator('#cv-save-why')).toBeHidden(); // no longer the first clone
  await expect(page.locator('#voice optgroup[label="Your voices"] option', { hasText: 'Fixed Fiona' })).toHaveCount(1);
  await expect(page.locator('#vsec-mock-fixed #builtin-list')).not.toContainText('Fixed Fiona'); // not a built-in voice
  const id = (await (await request.get('/api/voices')).json()).find((v) => v.name === 'Fixed Fiona');
  expect(id.engine).toBe('mock-fixed');
  expect(id.ref_text).toBe(''); // the name is no longer sent as a stand-in transcript
  await page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Fixed Fiona' }).getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-fixed .clone-list')).toContainText('No cloned voices yet');
});

test('mock-cloned: the clone form sends its engine and still asks for the transcript', async ({ page }) => {
  await spyEngine(page);
  await open(page, 'mock-cloned');
  await expect(page.locator('#cv-text')).toBeVisible();
  await expect(page.locator('#cv-save-why')).toBeHidden();
  await clone(page, 'Cloned Cora');
  await page.locator('#cv-text').fill('Labdien.');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('Saved “Cloned Cora”');
  expect(await page.evaluate(() => window.sentEngine)).toBe('mock-cloned');
  await expect(page.locator('#vsec-mock-cloned .clone-list li', { hasText: 'Cloned Cora' })).toBeVisible();
  await expect(page.locator('#vsec-mock-fixed .clone-list')).not.toContainText('Cloned Cora');
  await expect(page.locator('#voice optgroup[label="Your voices"] option', { hasText: 'Cloned Cora' })).toHaveCount(1);
  await page.locator('#vsec-mock-cloned .clone-list li', { hasText: 'Cloned Cora' }).getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-cloned .clone-list')).toContainText('No cloned voices yet');
});

test('a long clone shows a working state and the UI keeps waiting', async ({ page }) => {
  await open(page, 'mock-fixed');
  await page.route('**/api/voices', async (route) => { if (route.request().method() === 'POST') await new Promise((r) => setTimeout(r, 2500)); await route.continue(); });
  await clone(page, 'Slow Sam');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('Installing the component');
  await expect(page.locator('#clone-fields')).toHaveAttribute('aria-busy', 'true');
  await expect(page.locator('#clone-fields')).toHaveAttribute('inert', ''); // S13: locked, not disabled
  await expect(page.locator('#cv-status')).toContainText('Saved “Slow Sam”');
  await expect(page.locator('#clone-fields')).not.toHaveAttribute('aria-busy', 'true');
  await page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Slow Sam' }).getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-fixed .clone-list')).toContainText('No cloned voices yet');
});

const upload = async (page, secs) => {
  await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(secs) });
  await expect(page.locator('#cv-status')).toContainText('Drag over the waveform');
};

test('the clone length window is the engine\'s own: hint, selection note and validation', async ({ page }) => {
  await open(page, 'mock-fixed');
  await expect(page.locator('#cv-hint')).toContainText('needs at least 3 s and uses the first 20 s');
  await upload(page, 25);
  await page.locator('#cv-start').fill('0'); await page.locator('#cv-start').dispatchEvent('change');
  await page.locator('#cv-end').fill('25'); await page.locator('#cv-end').dispatchEvent('change');
  await expect(page.locator('#cv-len')).toContainText('only the first 20 s are used');
  await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click(); // another engine, same audio: 2–30 s, all used
  await expect(page.locator('#cv-hint')).toContainText('needs at least 2 s and uses the first 30 s');
  await expect(page.locator('#cv-len')).not.toContainText('only the first');
  await page.locator('#vsec-mock-fixed').getByText('New voice from a recording').click();
  await page.locator('#cv-start').fill('0'); await page.locator('#cv-start').dispatchEvent('change');
  await page.locator('#cv-end').fill('2.5'); await page.locator('#cv-end').dispatchEvent('change');
  await expect(page.locator('#cv-len')).toContainText('needs at least 3 s');
  await page.locator('#cv-name').fill('Too Short');
  await page.locator('#cv-save').click();
  await expect(page.locator('#cv-status')).toContainText('it must be 3–30 s');
});

test('while a voice is being saved Save stays off, the fields are locked and the form stays in its section', async ({ page }) => {
  let posts = 0;
  await open(page, 'mock-fixed');
  await page.route('**/api/voices', async (route) => { if (route.request().method() === 'POST') { posts++; await new Promise((r) => setTimeout(r, 2000)); } await route.continue(); });
  await clone(page, 'Dup Dan');
  await page.locator('#cv-save').click();
  await expect(page.locator('#clone-fields')).toHaveAttribute('inert', ''); // S13: the fields are locked (inert), not disabled
  await page.locator('#cv-start').evaluate((el) => { el.disabled = false; el.value = '0.5'; el.dispatchEvent(new Event('change')); }); // a selection change must not unlock the form
  await expect(page.locator('#clone-fields')).toHaveAttribute('inert', '');
  await page.locator('#vsec-mock-cloned').getByText('New voice from a recording').click(); // the form must not move now
  await expect(page.locator('#vsec-mock-fixed #clone-form')).toBeVisible();
  await expect(page.locator('#vsec-mock-cloned details[open]', { hasText: 'New voice from a recording' })).toHaveCount(0);
  await expect(page.locator('#vsec-mock-cloned [data-clone-status]')).toContainText('being saved');
  await expect(page.locator('#cv-status')).toContainText('Saved “Dup Dan”');
  expect(posts).toBe(1);
  await expect(page.locator('#cv-save')).toBeEnabled();
  await page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Dup Dan' }).getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Delete voice' }).click();
  await expect(page.locator('#vsec-mock-fixed .clone-list')).toContainText('No cloned voices yet');
});

test('the edit form asks for the transcript only when the engine reads it', async ({ page, request }) => {
  const fixed = await createVoice(request, 'Edit Fixed', 'en', 'mock-fixed'), cloned = await createVoice(request, 'Edit Cloned', 'en', 'mock-cloned');
  try {
    await page.goto('/#voices');
    await page.locator('#vsec-mock-fixed .clone-list li', { hasText: 'Edit Fixed' }).getByRole('button', { name: /^Edit/ }).click();
    await expect(page.locator('#ce-text')).toBeHidden();
    await expect(page.locator('.clone-edit')).toContainText('does not need the transcript');
    await expect(page.locator('.clone-edit .hint').last()).toContainText('at least 3 s');
    await page.locator('#vsec-mock-cloned .clone-list li', { hasText: 'Edit Cloned' }).getByRole('button', { name: /^Edit/ }).click();
    await expect(page.locator('#ce-text')).toBeVisible();
  } finally { await deleteVoice(request, fixed); await deleteVoice(request, cloned); }
});

test('the clone form says when it switches the language for another engine', async ({ page }) => {
  await open(page, 'mock-cloned');
  await page.locator('#cv-lang').selectOption('x005'); // a language only OmniVoice-like engines have
  await page.locator('#vsec-mock-fixed').getByText('New voice from a recording').click();
  await expect(page.locator('#cv-lang')).not.toHaveValue('x005');
  await expect(page.locator('#cv-lang-why')).toContainText('not available for Mock-fixed; switched to');
});

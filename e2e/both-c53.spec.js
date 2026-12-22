// Cycle 53: self-saving fields lock only themselves (S14), list actions follow S13, no drop during Create, final messages are announced.
const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
const sineWav = require('./wav');
require('./helpers').settle(test);

const T = { timeout: 20_000 };
const MS = (n) => new Promise((r) => setTimeout(r, n));
const PRESS_MS = 80, LATE_MS = 200, SETTLE_MS = 400; // a human press, a slow answer, time for a wrong late effect to show
const SLOW = Array.from({ length: 60 }, (_, i) => `Sentence number ${i} is here and it is a bit longer than usual.`).join(' ');
const job = async (request, text, throttle = 0) => (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: throttle } })).json()).id;
const get = async (request, id) => (await request.get(`/api/jobs/${id}`)).json();
const where = (page) => page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'body' : `${a.closest('[data-name],[data-id]:not([data-action])')?.dataset.name ?? a.closest('[data-id]')?.dataset.id ?? ''}#${a.id} ${a.dataset.action ?? a.dataset.file ?? a.dataset.cv ?? a.dataset.voice ?? ''}`; });
// One handler per URL: `mode.gate` holds the matching request until release(), `mode.fail` answers it with a 500, `mode.ms` delays it.
const holdOn = async (page, glob, method) => {
  const mode = { gate: null, fail: false, ms: 0, n: 0 };
  await page.route(glob, async (r) => {
    if (r.request().method() !== method) return r.fallback();
    mode.n++;
    const { gate, fail, ms } = mode;
    if (gate) await gate;
    if (ms) await MS(ms);
    return fail ? r.fulfill({ status: 500, json: { error: { message: 'held failure' } } }) : r.fallback();
  });
  mode.arm = () => { let open; mode.gate = new Promise((x) => { open = x; }); mode.release = () => { mode.gate = null; open(); }; };
  return mode;
};
const load = async (page, url = '/#documents') => { await page.goto(url); await page.waitForLoadState('networkidle'); };
test.afterEach(async ({ request }) => { for (const j of (await (await request.get('/api/jobs')).json()).jobs) await request.delete(`/api/jobs/${j.id}`); });

// A queued job behind a running one: its card stays still.
const queued = async (request) => { await job(request, SLOW, 3000); return job(request, SLOW, 1500); };
const typePause = async (page, id, ms) => {
  const c = page.locator(`#jobs [data-id="${id}"]`);
  await c.locator('[data-action="throttle"]').selectOption('custom');
  await c.locator('[data-action="throttle-custom"]').fill(String(ms));
  return c;
};

test('u1a Tab after typing a custom pause: the next control has the focus, the value is saved', async ({ page, request }) => {
  const id = await queued(request);
  await load(page);
  const patch = await holdOn(page, '**/api/jobs/*', 'PATCH');
  patch.arm();
  await typePause(page, id, 2500);
  await page.keyboard.press('Tab');
  await expect.poll(() => patch.n, T).toBe(1);
  expect(await where(page)).toBe(`${id}# pause`);
  patch.release();
  await expect.poll(async () => (await get(request, id)).throttle_ms, T).toBe(2500);
  await page.waitForLoadState('networkidle');
  expect(await where(page)).toBe(`${id}# pause`);
});

for (const lat of [0, LATE_MS]) {
  test(`u1b click Pause right after typing a custom pause (answer after ${lat} ms): both requests are sent`, async ({ page, request }) => {
    const id = await queued(request);
    await load(page);
    const patch = await holdOn(page, '**/api/jobs/*', 'PATCH');
    patch.ms = lat;
    const c = await typePause(page, id, 2500);
    const b = await c.locator('[data-action="pause"]').boundingBox();
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2); await page.mouse.down(); await MS(PRESS_MS); await page.mouse.up();
    await expect.poll(async () => { const j = await get(request, id); return `${j.status} ${j.throttle_ms}`; }, T).toBe('paused 2500');
  });
}

test('u1c a failed Pause keeps an opened "Custom…"; a failed pause change snaps back', async ({ page, request }) => {
  const id = await queued(request);
  await load(page);
  const pause = await holdOn(page, '**/api/jobs/*/pause', 'POST'), patch = await holdOn(page, '**/api/jobs/*', 'PATCH');
  pause.fail = patch.fail = true;
  const c = page.locator(`#jobs [data-id="${id}"]`), sel = c.locator('[data-action="throttle"]');
  await sel.selectOption('custom');
  await c.locator('[data-action="pause"]').click();
  await expect(c.locator('.act-error')).toContainText('held failure', T);
  await expect(sel).toHaveValue('custom');
  await expect(c.locator('[data-action="throttle-custom"]')).toBeVisible();
  await sel.selectOption('4000');
  await expect(sel).toHaveValue('1500', T);
});

test('u1d a pause changed elsewhere shows on the card, without rebuilding its buttons', async ({ page, request }) => {
  const id = await queued(request);
  await request.post(`/api/jobs/${id}/pause`);
  await load(page);
  const c = page.locator(`#jobs [data-id="${id}"]`);
  await c.locator('[data-action="resume"]').evaluate((b) => { b.dataset.mark = '1'; });
  await request.patch(`/api/jobs/${id}`, { data: { throttle_ms: 2500 } });
  await expect(c.locator('[data-action="throttle-custom"]')).toHaveValue('2500', T);
  await expect(c.locator('[data-action="throttle"]')).toHaveValue('custom');
  await request.patch(`/api/jobs/${id}`, { data: { throttle_ms: 4000 } });
  await expect(c.locator('[data-action="throttle"]')).toHaveValue('4000', T);
  await expect(c.locator('[data-action="throttle-custom"]')).toBeHidden();
  await expect(c.locator('[data-action="resume"][data-mark]')).toHaveCount(1);
  // a pause being typed (no `change` yet) is not overwritten
  await c.locator('[data-action="throttle"]').selectOption('custom');
  await c.locator('[data-action="throttle-custom"]').press('ControlOrMeta+a'); await page.keyboard.type('3333');
  await request.patch(`/api/jobs/${id}`, { data: { throttle_ms: 1500 } });
  await MS(SETTLE_MS);
  await expect(c.locator('[data-action="throttle-custom"]')).toHaveValue('3333');
});

// Confirm a delete from the keyboard while the answer is held; the row is locked (not disabled) meanwhile.
const failedDelete = async (page, del, row, attr, key) => {
  del.arm(); del.fail = true;
  await row.locator(`[${attr}="delete"]`).focus(); await page.keyboard.press('Enter');
  await row.locator(`[${attr}="delete-yes"]`).focus(); await page.keyboard.press('Enter');
  await expect.poll(() => row.evaluate((e) => e.inert), T).toBe(true);
  del.release();
  await expect.poll(() => where(page), T).toBe(`${key}# delete`);
};

test('u2a a failed delete in Files: focus on the same row\'s Delete', async ({ page, request }) => {
  const ids = [await job(request, 'One. Short.'), await job(request, 'Two. Short.')];
  for (const id of ids) await expect.poll(async () => (await get(request, id)).status, T).toBe('completed');
  await load(page, '/#files');
  const del = await holdOn(page, '**/api/files/*', 'DELETE');
  const row = page.locator('#files-body tr[data-name]').nth(1), name = await row.getAttribute('data-name');
  await failedDelete(page, del, row, 'data-file', name);
  await expect(page.locator('#files-status')).toContainText('held failure');
});

test('u2b a failed delete of a cloned voice: focus on the same row\'s Delete', async ({ page, request }) => {
  const a = await createVoice(request, 'Anna'), b = await createVoice(request, 'Bert');
  try {
    await load(page, '/#voices');
    const del = await holdOn(page, '**/api/voices/*', 'DELETE');
    await failedDelete(page, del, page.locator(`li[data-id="${b}"]`), 'data-cv', b);
    await expect(page.locator('#vsec-mock-cloned [data-clone-status]')).toContainText('held failure');
  } finally { await deleteVoice(request, a); await deleteVoice(request, b); }
});

test('u2c a failed delete of a style: focus on the same row\'s Delete', async ({ page, request }) => {
  const names = ['anna53', 'bert53'];
  try {
    for (const name of names) await request.post('/v1/styles/mix', { data: { name, parts: [{ style: 'M1', weight: 1 }, { style: 'F1', weight: 1 }] } });
    await load(page, '/#voices');
    const del = await holdOn(page, '**/api/voices/*', 'DELETE');
    await failedDelete(page, del, page.locator('#voice-list li[data-name="bert53"]'), 'data-voice', 'bert53');
    await expect(page.locator('#style-status')).toContainText('held failure');
  } finally { for (const n of names) await request.delete(`/api/voices/${n}`); }
});

test('u2d two Try clicks with a slow first answer: only the second plays, no line is left synthesizing', async ({ page, request }) => {
  const a = await createVoice(request, 'Anna'), b = await createVoice(request, 'Bert');
  try {
    await page.addInitScript(() => { window.plays = 0; const o = HTMLMediaElement.prototype.play; HTMLMediaElement.prototype.play = function () { window.plays++; return o.call(this); }; });
    await load(page, '/#voices');
    const pre = await holdOn(page, '**/api/preview', 'POST');
    pre.arm();
    const first = pre.release;
    await page.locator(`li[data-id="${a}"] [data-cv="try"]`).click();
    await expect.poll(() => pre.n, T).toBe(1);
    pre.gate = null;
    await page.locator(`li[data-id="${b}"] [data-cv="try"]`).click();
    await expect.poll(() => page.evaluate(() => window.plays), T).toBe(1);
    await page.locator(`li[data-id="${b}"] [data-cv="edit"]`).focus();
    const late = page.waitForResponse('**/api/preview');
    first(); await late; await MS(SETTLE_MS);
    expect(await page.evaluate(() => window.plays)).toBe(1);
    expect(await where(page)).toBe(`${b}# edit`); // the older answer does not pull the focus back
    await expect(page.locator('#voice-sections')).not.toContainText('Synthesizing');
  } finally { await deleteVoice(request, a); await deleteVoice(request, b); }
});

test('u2e Set as default: a second choice (in any list) is refused while the first is saved; page matches server', async ({ page, request }) => {
  const a = await createVoice(request, 'Anna'), b = await createVoice(request, 'Bert');
  const server = async () => (await (await request.get('/api/settings')).json()).default_voice;
  try {
    await load(page, '/#voices');
    const set = await holdOn(page, '**/api/settings', 'PATCH');
    set.arm();
    const other = await page.locator(`li[data-id="${b}"] [data-cv="default"]`).boundingBox();
    await page.locator(`li[data-id="${a}"] [data-cv="default"]`).click();
    await expect.poll(() => page.locator('#voice-sections').evaluate((e) => e.inert), T).toBe(true);
    await page.mouse.click(other.x + other.width / 2, other.y + other.height / 2);
    await page.locator('#voice-list [data-voice="default"]').first().evaluate((e) => e.focus()); // inert: not focusable
    await page.keyboard.press('Enter'); await MS(SETTLE_MS);
    expect(set.n).toBe(1);
    set.release();
    await expect(page.locator('#vsec-mock-cloned [data-clone-status]')).toContainText('Anna” is now the default', T);
    await expect(page.locator(`li[data-id="${a}"] .badge`)).toHaveText('Default');
    expect(await server()).toBe(a);
    await expect.poll(() => where(page), T).toBe(`${a}# edit`);
  } finally { await deleteVoice(request, a); await deleteVoice(request, b); await request.patch('/api/settings', { data: { default_voice: '' } }); }
});

const drop = (page, selector, name) => page.evaluate(([sel, file]) => {
  const d = new DataTransfer(); d.items.add(new File(['Book two. Text.'], file, { type: 'text/plain' }));
  for (const type of ['dragover', 'drop']) document.querySelector(sel).dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: d }));
}, [selector, name]);
const txt = (name) => ({ name, mimeType: 'text/plain', buffer: Buffer.from('Book one. Text.') });

for (const target of ['#drop', 'main']) {
  test(`u3a a drop on ${target} while Create runs is refused; the created job is unaffected`, async ({ page, request }) => {
    await load(page);
    await page.locator('#voice').selectOption('M1');
    await page.locator('#tab-file').click(); await page.locator('#file').setInputFiles(txt('one.txt'));
    await expect(page.locator('#file-info')).toContainText('chapters', T);
    const create = await holdOn(page, '**/api/jobs', 'POST');
    let parses = 0; page.on('request', (r) => { if (r.url().endsWith('/api/parse')) parses++; });
    create.arm();
    await page.locator('#submit-btn').click();
    await expect.poll(() => create.n, T).toBe(1);
    await drop(page, target, 'two.txt');
    await MS(SETTLE_MS);
    expect(parses).toBe(0);
    await expect(page.locator('#file-info')).toContainText('one.txt');
    create.release();
    await expect(page.locator('#form-status')).toContainText('Queued “one”', T);
    expect((await (await request.get('/api/jobs')).json()).jobs.map((j) => j.title)).toEqual(['one']);
  });
}

test('u3b a drop while a file is parsed takes the newer file (coverage)', async ({ page }) => {
  await load(page);
  const parse = await holdOn(page, '**/api/parse', 'POST');
  parse.arm();
  await page.locator('#tab-file').click(); await page.locator('#file').setInputFiles(txt('one.txt'));
  await expect.poll(() => parse.n, T).toBe(1);
  await drop(page, 'main', 'two.txt');
  await expect.poll(() => parse.n, T).toBe(2);
  parse.release();
  await expect(page.locator('#file-info')).toContainText('two.txt —', T);
  await expect(page.locator('#file-info')).toContainText('chapters');
});

// Records, for every text written into a status line, whether it was inside an inert scope at that moment.
const watch = (page, ...ids) => page.evaluate((list) => {
  window.said = [];
  for (const id of list) { const el = document.getElementById(id); new MutationObserver(() => window.said.push([id, el.textContent, !!el.closest('[inert]')])).observe(el, { childList: true }); }
}, ids);
const hidden = (page, re) => page.evaluate((src) => window.said.filter(([, text]) => new RegExp(src).test(text)).map(([id, , inert]) => `${id} ${inert}`), re.source);

test('n1a the parse result and Create\'s message are written when the form is no longer inert', async ({ page }) => {
  await load(page);
  await watch(page, 'form-status', 'file-info');
  await page.locator('#voice').selectOption('M1');
  await page.locator('#tab-file').click(); await page.locator('#file').setInputFiles(txt('one.txt'));
  await expect(page.locator('#file-info')).toContainText('chapters', T);
  await page.locator('#submit-btn').click();
  await expect(page.locator('#form-status')).toContainText('Queued', T);
  const create = await holdOn(page, '**/api/jobs', 'POST');
  create.fail = true;
  await page.locator('#tab-paste').click(); await page.locator('#text').fill('Pasted text.');
  await page.locator('#submit-btn').click();
  await expect(page.locator('#form-status')).toContainText('held failure', T);
  expect(await hidden(page, /chapters|Queued|held failure/)).toEqual(['file-info false', 'form-status false', 'form-status false']);
});

test('n1b "Saved …" of a new voice is written when its fields are no longer inert', async ({ page, request }) => {
  const name = `Anna${Date.now() % 100_000}`;
  try {
    await page.goto('/#voices');
    await page.locator('#vsec-mock-cloned summary', { hasText: 'New voice from a recording' }).click();
    await page.locator('#cv-file').setInputFiles({ name: 'ref.wav', mimeType: 'audio/wav', buffer: sineWav(4) });
    await expect(page.locator('#cv-len')).toContainText('4.0 s selected', T);
    await page.waitForLoadState('networkidle');
    await watch(page, 'cv-status');
    await page.locator('#cv-name').fill(name); await page.locator('#cv-text').fill('Hello there.');
    await page.locator('#cv-save').click();
    await expect(page.locator('#cv-status')).toContainText('Saved', T);
    expect(await hidden(page, /Saved/)).toEqual(['cv-status false']);
  } finally { for (const v of await (await request.get('/api/voices')).json()) if (v.name === name) await deleteVoice(request, v.id); }
});

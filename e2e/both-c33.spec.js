const { test, expect } = require('@playwright/test');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 15_000 };
const reject = (page, id, message) => page.route(`**/api/jobs/${id}`, (r) => (r.request().method() === 'PATCH'
  ? r.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ error: { message } }) }) : r.continue()));

// u1: a throttle change the server rejects snaps the card's controls back to the job's value
test('a rejected throttle choice snaps the select and the custom input back', async ({ page, request }) => {
  const text = Array.from({ length: 30 }, (_, i) => `Sentence number ${i} is here.`).join(' ');
  const id = (await (await request.post('/api/jobs', { data: { text, voice: 'M1', lang: 'en', steps: 2, throttle_ms: 1500 } })).json()).id;
  await request.post(`/api/jobs/${id}/pause`);
  await page.goto('/');
  const sel = page.locator(`#thr-${id}`), custom = page.locator(`#job-${id} [data-action="throttle-custom"]`);
  await expect(page.locator(`#job-${id}`)).toHaveClass(/paused/, T);
  await reject(page, id, 'rejected by test');
  await sel.selectOption('4000');
  await expect(page.locator(`#job-${id} .act-error`)).toContainText('rejected by test', T);
  await expect(sel).toHaveValue('1500');
  await sel.selectOption('custom');
  await custom.fill('2222');
  await custom.press('Enter');
  await expect(sel).toHaveValue('1500', T);
  await expect(custom).toBeHidden();
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await request.delete(`/api/jobs/${id}`);
});

// u2: an open Activity row stays open when the list keeps its size but the rows shift (capacity reached)
test('Activity keeps the same row open when a new call pushes the oldest out', async ({ page }) => {
  const e = (id) => ({ id, ts_ms: Date.now() - (10 - id) * 1000, method: 'POST', path: '/v1/tts', status: 200, duration_ms: 100 + id, client: 'HomeAssistant/1', error: null, audio_ms: null });
  let entries = [3, 2, 1].map(e);
  await page.route('**/api/logs', (r) => r.fulfill({ contentType: 'application/json', body: JSON.stringify({ entries, capacity: 3 }) }));
  await page.goto('/#activity');
  await expect(page.locator('#activity-list details.act')).toHaveCount(3, T);
  await page.locator('#activity-list details.act[data-id="2"] > summary').click();
  entries = [4, 3, 2].map(e);
  await page.locator('#activity-live').click(); await page.locator('#activity-live').click();
  await expect(page.locator('#activity-list details.act[data-id="4"]')).toHaveCount(1, T);
  const open = () => page.evaluate(() => [...document.querySelectorAll('#activity-list details.act')].filter((d) => d.open).map((d) => d.dataset.id));
  expect(await open()).toEqual(['2']);
  await page.unrouteAll({ behavior: 'ignoreErrors' });
});

// u3a: Enter in a Settings engine field saves and keeps the focus in that field
test('Settings keeps the focus in the idle-minutes field after Enter saves', async ({ page, request }) => {
  const before = await (await request.get('/api/models')).json();
  await page.goto('/#settings');
  await page.locator('#set-mode-mock').selectOption('idle');
  const idle = page.locator('#set-idle-mock');
  await idle.fill('7');
  await idle.press('Enter');
  await expect(page.locator('#set-status')).toContainText('Saved', T);
  await expect(idle).toBeFocused();
  for (const m of before) await request.patch(`/api/models/${m.engine}`, { data: { mode: m.mode, idle_minutes: m.idle_minutes } });
});

// u3b: Ctrl+S while typing in a rule keeps the focus in that rule's cell
test('Text rules keep the focus in the typed cell after Ctrl+S', async ({ page, request }) => {
  await page.goto('/#normalizers');
  await page.locator('#norm-lists [data-add]').first().click();
  await page.keyboard.type('probefrom');
  await page.keyboard.press('Control+s');
  await expect(page.locator('#norm-status')).toContainText('Saved', T);
  await expect(page.locator('#norm-lists input[data-f="0"]:focus')).toHaveValue('probefrom');
  await request.delete('/api/normalizers');
});

// u3c: the text view keeps a focused part when the chunk count changes
test('textview keeps the focused part across a rebuild', async ({ page }) => {
  await page.goto('/');
  const kept = await page.evaluate(async () => {
    const { chunkData, textOpen } = await import('/jobs.js');
    const { renderText } = await import('/textview.js');
    const { jobs } = await import('/jobs.js');
    const card = document.createElement('article'); card.id = 'job-tv'; card.innerHTML = '<div class="text-view"></div>'; document.body.append(card);
    jobs.set('tv', { id: 'tv', chapters: [] }); textOpen.add('tv');
    const c = (i) => ({ chunk_idx: i, chapter_idx: 0, text: `t${i}`, status: 'done' });
    chunkData.set('tv', [c(0), c(1)]); renderText('tv');
    card.querySelector('.chunk[data-idx="1"]').focus();
    chunkData.set('tv', [c(0), c(1), c(2)]); renderText('tv');
    const idx = document.activeElement.dataset.idx;
    card.remove(); jobs.delete('tv'); textOpen.delete('tv'); chunkData.delete('tv');
    return idx;
  });
  expect(kept).toBe('1');
});

// u4: setOptions leaves unchanged options alone and re-applies the markup's `selected`
test('setOptions does not rewrite unchanged options and re-applies selected', async ({ page }) => {
  await page.goto('/');
  const r = await page.evaluate(async () => {
    const { setOptions } = await import('/core.js');
    const sel = document.createElement('select'); document.body.append(sel);
    const html = (s) => `<option value="a"${s === 'a' ? ' selected' : ''}>A</option><option value="b"${s === 'b' ? ' selected' : ''}>B</option>`;
    setOptions(sel, html('a'));
    const first = sel.options[0];
    sel.value = 'b';
    setOptions(sel, html('a'));
    const same = sel.options[0] === first, reapplied = sel.value;
    setOptions(sel, html('b'));
    const changed = sel.options[0] !== first, now = sel.value;
    sel.remove();
    return { same, reapplied, changed, now };
  });
  expect(r).toEqual({ same: true, reapplied: 'a', changed: true, now: 'b' });
});

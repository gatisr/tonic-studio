const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice, settle } = require('./helpers');
settle(test);
test.describe.configure({ mode: 'serial' });
const ENGINES = ['mock', 'mock-cloned', 'mock-fixed'];
const T = { timeout: 15_000 };
const allOn = async ({ request }) => { for (const e of ENGINES) await request.patch(`/api/models/${e}`, { data: { enabled: true } }); };
let made = null; // the shared server keeps its state for the next spec files: leave it as found
test.beforeEach(allOn);
test.afterAll(async ({ request }) => { await allOn({ request }); if (made) await deleteVoice(request, made); });
const focusId = (page) => page.evaluate(() => { const a = document.activeElement; return a === document.body ? 'BODY' : a.id || a.dataset.cv || a.dataset.voice || a.tagName; });

// u1: /api/engines fails at boot and succeeds on the retry: the page must end exactly as after a normal boot (form values AND what is stored).
const snap = (page) => page.evaluate(() => ({
  voice: document.querySelector('#voice').value, lang: document.querySelector('#lang').value, steps: document.querySelector('#steps').value,
  stepsOff: document.querySelector('#steps').disabled, speed: document.querySelector('#speed').value, speedOff: document.querySelector('#speed').disabled,
  hint: document.querySelector('#voice-hint')?.textContent,
  store: Object.fromEntries(Object.keys(localStorage).filter((k) => k.startsWith('form:')).map((k) => [k, localStorage.getItem(k)])),
}));
async function boot(page, stored, fail) {
  await page.goto('/#about');
  await page.evaluate((s) => { localStorage.clear(); for (const [k, v] of Object.entries(s)) localStorage.setItem(k, v); }, stored);
  if (fail) { let n = 1; await page.route('**/api/engines', (r) => (n-- > 0 ? r.fulfill({ status: 500, json: { error: { message: 'blip' } } }) : r.continue())); }
  await page.goto('/#home'); await page.reload();
  if (fail) await expect(page.locator('#load-banner')).toBeVisible();
  await expect(page.locator('#load-banner')).toBeHidden({ timeout: 15_000 });
  await expect(page.locator('#voice-hint')).not.toBeEmpty();
  await page.waitForTimeout(800);
  const s = await snap(page); await page.unrouteAll({ behavior: 'ignoreErrors' }); return s;
}
const CASES = {
  'default, nothing stored': {},
  'a style with its own speed and steps': { 'form:voice': 'F1', 'form:speed': '1.5', 'form:steps': '5', 'form:lang': 'en' },
  'a deleted voice remembered': { 'form:voice': 'gone-123456', 'form:steps': '5' },
  'a built-in voice': { 'form:voice': 'xx-female', 'form:lang': 'en' },
};
for (const [name, stored] of Object.entries(CASES)) {
  test(`u1 boot retry equals a normal boot: ${name}`, async ({ page }) => {
    const normal = await boot(page, stored, false), retried = await boot(page, stored, true);
    expect(retried).toEqual(normal);
  });
}

// u2: an engine switched elsewhere must not redraw lists that did not change.
test('u2 typing in a clone Edit form survives an engine change elsewhere', async ({ page, request }) => {
  if (!(await (await request.get('/v1/styles')).json()).styles.some((s) => s.engine === 'mock-cloned')) made = await createVoice(request, 'Anna', 'lv', 'mock-cloned');
  await page.goto('/#voices');
  await page.locator('#vsec-mock-cloned [data-cv="edit"]').first().click();
  await page.locator('#ce-name').fill('Anna2');
  await request.patch('/api/models/mock-fixed', { data: { enabled: false } });
  await expect(page.locator('.vsec-off[data-engine="mock-fixed"]')).toBeVisible(T);
  await page.waitForTimeout(500);
  expect(await focusId(page)).toBe('ce-name');
  await page.keyboard.type('X');
  await expect(page.locator('#ce-name')).toHaveValue('Anna2X');
});
test('u2 the Try button keeps its focus while an engine changes elsewhere', async ({ page, request }) => {
  await page.goto('/#voices');
  await page.locator('#voice-list [data-voice="try"]').first().focus();
  await request.patch('/api/models/mock-cloned', { data: { enabled: false } });
  await expect(page.locator('.vsec-off[data-engine="mock-cloned"]')).toBeVisible(T);
  await page.waitForTimeout(500);
  expect(await focusId(page)).toBe('try');
});
test('u2 patch(): identical markup is not written; changed markup keeps focus, typing, a chosen file and open details', async ({ page }) => {
  await page.goto('/#about');
  const r = await page.evaluate(async () => {
    const { patch } = await import('./core.js');
    const box = document.body.appendChild(document.createElement('div'));
    const html = (extra) => `<ul><li data-id="a"><input id="n" value="x"><input type="file" id="f"><button data-cv="go">Go</button></li></ul><details id="d"><summary>s</summary></details>${extra}`;
    patch(box, html(''));
    box.querySelector('details').open = true;
    box.querySelector('#n').value = 'typed';
    box.querySelector('[data-cv="go"]').focus();
    const first = box.firstElementChild, skipped = patch(box, html('')) === false && box.firstElementChild === first;
    patch(box, html('<p>new</p>'));
    const out = { skipped, focus: document.activeElement.dataset.cv, typed: box.querySelector('#n').value, open: box.querySelector('details').open, rebuilt: box.firstElementChild !== first };
    box.remove(); return out;
  });
  expect(r).toEqual({ skipped: true, focus: 'go', typed: 'typed', open: true, rebuilt: true });
});

// u3: an engine turned on elsewhere that downloads while Settings is open: its block follows to the end.
test('u3 Settings follows a download started elsewhere', async ({ page, request }) => {
  await request.delete('/api/models/mock-fixed/files');
  await page.goto('/#settings');
  await expect(page.locator('#set-on-mock-fixed')).not.toBeChecked();
  await page.waitForTimeout(1500);
  await request.patch('/api/models/mock-fixed', { data: { enabled: true } });
  await expect(page.locator('#set-on-mock-fixed')).toBeChecked(T);
  await expect(page.locator('.set-engine[data-engine="mock-fixed"] .set-state')).not.toHaveText(/downloading|loading/, { timeout: 20_000 });
});

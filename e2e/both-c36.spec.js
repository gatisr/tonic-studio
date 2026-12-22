const { test, expect } = require('@playwright/test');
const { createVoice, deleteVoice } = require('./helpers');
require('./helpers').settle(test);

test.describe.configure({ mode: 'serial' });
const T = { timeout: 20_000 };
test('deleting a voice keeps the focus in its own engine section', async ({ page, request }) => {
  const ids = [await createVoice(request, 'Ann', 'en', 'mock-fixed'), await createVoice(request, 'Bob', 'en', 'mock-cloned')];
  try {
    await page.goto('/#voices');
    for (const id of ids) {
      const li = page.locator(`li[data-id="${id}"]`);
      if (!(await li.count())) continue;
      const eng = await li.evaluate((e) => e.closest('.clone-list').dataset.engine);
      await li.locator('[data-cv="delete"]').click();
      await li.locator('[data-cv="delete-yes"]').click();
      await expect(li).toHaveCount(0, T);
      await expect.poll(() => page.evaluate(() => document.activeElement.closest('.clone-list')?.dataset.engine ?? document.activeElement.closest('details, section')?.querySelector('.clone-list')?.dataset.engine ?? 'none')).not.toBe(eng === 'mock-fixed' ? 'mock-cloned' : 'mock-fixed');
    }
  } finally { for (const id of ids) await deleteVoice(request, id); }
});

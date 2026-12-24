import { expect, test } from '@periscope/test';

// Each test leaves state behind and fails if it sees the other's.
for (const name of ['first', 'second']) {
  test(`${name} test starts clean`, async ({ page }) => {
    await page.goto('/');
    const seen = await page.evaluate(() => ({ cookie: document.cookie, stored: localStorage.getItem('left') }));
    expect(seen).toEqual({ cookie: '', stored: null });
    await page.evaluate((value: string) => {
      document.cookie = `left=${value}`;
      localStorage.setItem('left', value);
    }, name);
  });
}

test('the project sets the viewport', async ({ page }) => {
  await page.goto('/');
  const width = await page.evaluate(() => innerWidth);
  expect([1200, 400]).toContain(width);
  console.error(`viewport ${width}`);
});

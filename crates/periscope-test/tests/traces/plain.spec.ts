import { expect, test } from '@playwright/test';

test('passes', async ({ page }) => {
  await page.goto('data:text/html,<p>hello</p>');
  await expect(page.locator('p')).toHaveText('hello');
});

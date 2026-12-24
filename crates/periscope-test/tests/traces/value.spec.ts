import { expect, test } from '@playwright/test';

test('fails on a value', async ({ page }) => {
  await page.goto('data:text/html,<p>hello</p>');
  expect(1).toBe(2);
});

test('runs out of time in an action', async ({ page }, info) => {
  info.setTimeout(8000);
  await page.goto('data:text/html,<p>hello</p>');
  await page.locator('#nowhere').click({ timeout: 60000 });
});

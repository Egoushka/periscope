import { test } from '@periscope/test';

test('never ends', async ({ page }) => {
  await page.goto('data:text/html,<p>open</p>');
  await new Promise(() => {});
});

test('the next test still runs', async ({ page }) => {
  await page.goto('data:text/html,<p>open</p>');
});

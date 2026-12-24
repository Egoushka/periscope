import { test } from '@playwright/test';

test('loses its worker', async ({ page }) => {
  await page.goto('data:text/html,<p>hello</p>');
  await page.locator('p').click();
  process.kill(process.pid, 'SIGKILL');
});

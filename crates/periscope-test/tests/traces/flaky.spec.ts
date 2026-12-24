import { expect, test } from '@playwright/test';
import { existsSync, writeFileSync } from 'node:fs';

test('passes the second time', async ({ page }) => {
  await page.goto('data:text/html,<p>hello</p>');
  const again = existsSync('seen');
  writeFileSync('seen', '');
  expect(again).toBe(true);
});

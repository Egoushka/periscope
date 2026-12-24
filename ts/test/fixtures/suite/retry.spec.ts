import { appendFileSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';

test('passes on the second attempt', async ({ page }) => {
  await page.goto('/');
  const log = join(process.env.FIXTURE_STATE!, `attempts-${await page.evaluate(() => innerWidth)}`);
  appendFileSync(log, 'x');
  await page.getByRole('button', { name: 'Save' }).click();
  await expect(page.getByRole('button')).toHaveText('Saved');
  expect(readFileSync(log, 'utf8')).toBe('xx');
});

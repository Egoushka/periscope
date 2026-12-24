import { test } from '@playwright/test';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';

test('loses its worker', async ({ page }) => {
  await page.goto('data:text/html,<p onclick="console.log(`it is PlantedLate9`)">hello</p><input type=password>');
  await page.locator('p').click();
  // Known to be a secret only now.
  await page.evaluate(() => { document.querySelector('input')!.value = 'PlantedLate9'; });
  const left = !existsSync('test-results') ? [] : readdirSync('test-results', { recursive: true, withFileTypes: true }).filter((f) => f.isFile());
  writeFileSync('on-disk.txt', left.map((f) => `${f.name}: ${readFileSync(`${f.parentPath}/${f.name}`)}`).join('\n'));
  process.kill(process.pid, 'SIGKILL');
});

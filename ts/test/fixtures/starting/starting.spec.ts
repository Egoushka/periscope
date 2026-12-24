import { appendFileSync, readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';

const log = process.env.FIXTURE_LOG!;
const me = process.env.PERISCOPE_WORKER_ID!;
const note = (line: string) => appendFileSync(log, `${line}\n`);
note(`loaded ${me}`);

// Workers 2 and 3 become ready only once both have started and a test already runs.
if (process.env.FIXTURE_PARALLEL === '1' && me !== '1') {
  const until = Date.now() + 20_000;
  const met = () => ['loaded 2', 'loaded 3', 'running'].every((line) => readFileSync(log, 'utf8').split('\n').includes(line));
  while (!met() && Date.now() < until) await new Promise((r) => setTimeout(r, 20));
  note(met() ? `met ${me}` : `alone ${me}`);
}

for (let n = 1; n <= 3; n++) {
  test(`test ${n}`, async ({ page }) => {
    note('running');
    await page.setContent('<button onclick="this.textContent = 1">Go</button><input aria-label="Name">');
    await page.getByRole('button').click();
    await page.getByLabel('Name').fill('x');
    await expect(page.getByRole('button')).toHaveText('1');
  });
}

import { test, expect } from '@periscope/test';
import { serve, type Site } from './site.ts';

let site: Site;
test.beforeAll(async () => {
  site = await serve({
    '/': '<h1>Top</h1><div id=box><iframe title=Preview src=/child></iframe></div>',
    '/child': `<h2>Child</h2><label>Name <input></label><button onclick="this.textContent='Saved'">Save</button>
      <ul><li>one</li><li>two</li></ul><iframe id=deep srcdoc="<p data-testid=deep>deep</p>"></iframe>`,
  });
});
test.afterAll(() => site.close());

test('a frame locator acts, reads and asserts inside the iframe', async ({ page }) => {
  await page.goto(site.url);
  const frame = page.frameLocator('iframe');
  await expect(frame.getByRole('heading', { name: 'Child' })).toBeVisible();
  await frame.getByLabel('Name').fill('Ada');
  await expect(frame.getByLabel('Name')).toHaveValue('Ada');
  await frame.getByRole('button', { name: 'Save' }).click();
  await expect(frame.getByRole('button')).toHaveText('Saved');
  await expect(frame.locator('li')).toHaveCount(2);
  expect(await frame.locator('li').allTextContents()).toEqual(['one', 'two']);
  await expect(frame.locator('li', { hasText: 'two' })).toBeVisible();
  await expect(frame.locator('li').filter({ hasText: 'one' }).or(frame.locator('h2'))).toHaveCount(2);
  await expect(frame.getByRole('heading', { name: 'Top' })).toHaveCount(0);
  await expect(frame.getByText('missing')).toBeHidden();
});

test('frames are found from a locator, by position and inside each other', async ({ page }) => {
  await page.goto(site.url);
  await expect(page.locator('#box').frameLocator('[title=Preview]').getByText('Child')).toBeVisible();
  await expect(page.getByTitle('Preview').contentFrame().getByText('Child')).toBeVisible();
  await expect(page.frameLocator('iframe').first().frameLocator('#deep').getByTestId('deep')).toHaveText('deep');
  await expect(page.frameLocator('iframe').owner()).toHaveAttribute('title', 'Preview');
});

test('a cross-origin iframe works the same way', async ({ page }) => {
  await page.goto(site.url);
  await page.evaluate((src: string) => { document.querySelector('iframe')!.src = src; }, `${site.other}/child`);
  const frame = page.frameLocator('iframe');
  await expect.poll(() => page.evaluate(() => document.querySelector('iframe')!.contentDocument === null)).toBe(true);
  await frame.getByRole('button', { name: 'Save' }).click();
  await expect(frame.getByRole('button')).toHaveText('Saved');
});

test('a frame that is not there fails with its name', async ({ page }) => {
  await page.goto(site.url);
  let message = '';
  try { await page.frameLocator('#nope').getByText('x').click({ timeout: 300 }); } catch (e: any) { message = e.message; }
  expect(message).toContain('waiting for the frame locator("#nope")');
});

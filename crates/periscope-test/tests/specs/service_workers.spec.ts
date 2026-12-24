import { expect, test } from '@playwright/test';
import { failure, serve, type Site } from './site.ts';

let site: Site;
test.beforeAll(async () => {
  site = await serve((req, res) => {
    const script = req.url === '/sw.js';
    res.writeHead(200, { 'content-type': script ? 'text/javascript' : 'text/html' });
    res.end(script ? '' : '<p>site</p>');
  });
});
test.afterAll(() => site.close());

const registered = async (page: any) => {
  await page.goto(site.url);
  return page.evaluate(async () => {
    await navigator.serviceWorker.register('/sw.js');
    return (await navigator.serviceWorker.getRegistrations()).length;
  });
};

test('a service worker registers by default', async ({ page }) => {
  expect(await registered(page)).toBe(1);
});

test.describe('blocked by test.use', () => {
  test.use({ serviceWorkers: 'block' });
  test('nothing registers', async ({ page }) => {
    expect(await registered(page)).toBe(0);
  });
});

test('newContext blocks them, and refuses a value nobody knows', async ({ browser }) => {
  const context = await browser.newContext({ serviceWorkers: 'block' });
  expect(await registered(await context.newPage())).toBe(0);
  await context.close();
  expect(await failure(browser.newContext({ serviceWorkers: 'off' }))).toContain('expected one of (allow|block)');
});

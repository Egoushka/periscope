import { expect, test } from '@playwright/test';
import { failure, serve } from './site.ts';

const shop = `<p id="out">waiting</p><script>
  const show = (path) => fetch(path).then((r) => r.text()).then((t) => { out.textContent = t; }, (e) => { out.textContent = 'failed: ' + e.name; });
</script>`;

test('a fulfilled response is what the page shows', async ({ page }) => {
  let asked = 0;
  const site = await serve((req, res) => {
    if (req.url === '/price') asked++;
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(req.url === '/' ? shop : 'from the server');
  });
  try {
    await page.route('**/price', (route: any) => route.fulfill({ status: 200, contentType: 'text/plain', body: 'from the test' }));
    await page.goto(site.url);
    await page.evaluate(`show('/price')`);
    await expect(page.locator('#out')).toHaveText('from the test');
    expect(asked).toBe(0);
    await page.unroute('**/price');
    await page.evaluate(`show('/price')`);
    await expect(page.locator('#out')).toHaveText('from the server');
  } finally {
    site.close();
  }
});

test('an aborted request fails in the page', async ({ page }) => {
  const site = await serve({ '/': shop, '/price': 'from the server' });
  try {
    await page.route('**/price', (route: any) => route.abort());
    await page.goto(site.url);
    const lost = page.waitForEvent('requestfailed');
    await page.evaluate(`show('/price')`);
    await expect(page.locator('#out')).toHaveText('failed: TypeError');
    expect((await lost).url()).toBe(`${site.url}/price`);
  } finally {
    site.close();
  }
});

test('waitForResponse returns the real body, also one that arrives in parts', async ({ page }) => {
  const site = await serve((req, res) => {
    if (req.url === '/') return void res.writeHead(200, { 'content-type': 'text/html' }).end(shop);
    res.writeHead(201, { 'content-type': 'application/json' });
    res.write('{"price":');
    setTimeout(() => res.end('"12 €"}'), 300);
  });
  try {
    await page.goto(site.url);
    const waiting = page.waitForResponse((r: any) => r.url().endsWith('/price'));
    await page.evaluate(`void show('/price')`);
    const response = await waiting;
    expect(response.status()).toBe(201);
    expect(await response.json()).toEqual({ price: '12 €' });
    expect(await failure(page.waitForResponse('http://nowhere.test/', { timeout: 100 }))).toContain('waitForResponse');
  } finally {
    site.close();
  }
});

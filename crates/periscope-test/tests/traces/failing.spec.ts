import { expect, test } from '@playwright/test';
import { serve } from './site.ts';

const page1 = `<title>Shop</title>
<label>Name <input id="name"></label>
<label>Password <input id="pw" type="password"></label>
<input id="pin" type="password">
<button id="late" disabled>Buy</button><button id="ok">Fine</button>
<script>
  pw.oninput = () => { console.log('typed so far: ' + pw.value); fetch('/log?q=' + encodeURIComponent(pw.value)); };
  pin.oninput = () => console.log('pin so far: ' + pin.value);
  ok.onclick = async () => {
    console.log('seen ' + location.origin + '/reset?token=PlantedQueryToken9');
    console.log('cookies ' + document.cookie);
    await fetch('/routed'); await fetch('/plain'); await fetch('/blocked').catch(() => {});
    setTimeout(() => { throw new Error('the page broke'); });
  };
</script>`;

test('fails on a click', async ({ page, context, request }, info) => {
  const site = await serve((req, res) => {
    res.writeHead(200, { 'content-type': 'text/html', 'set-cookie': 'sid=PlantedSetCookie9; Path=/' });
    res.end(req.url!.split('?')[0] === '/' ? page1 : 'plain');
  });
  try {
    await context.setExtraHTTPHeaders({ authorization: 'Bearer PlantedPageBearer9' });
    await page.route('**/routed', (route: any) => route.fulfill({ body: 'made up', headers: { 'set-cookie': 'r=PlantedRouteCookie9' } }));
    await page.route('**/blocked', (route: any) => route.abort());
    await page.goto(`${site.url}/?access_token=PlantedUrlToken9`);
    await page.locator('#name').fill('an ordinary name');
    await page.locator('#pw').fill('PlantedPassword9');
    await page.locator('#pin').focus();
    await page.keyboard.type('PlantedKeyboard9');
    await page.evaluate((s: string) => s.length, 'PlantedArgument9');
    await request.get(`${site.url}/api?api_key=PlantedApiKey9`);
    await info.attach('notes', { body: 'typed PlantedPassword9 with PlantedPageBearer9 here', contentType: 'text/plain' });
    await info.attach('raw', { body: Buffer.from([0xff, 0x00, 0x01]), contentType: 'application/octet-stream' });
    const plain = page.waitForResponse(/plain$/);
    const broke = page.waitForEvent('pageerror');
    await page.locator('#ok').click();
    await plain;
    await broke;
    await page.locator('#late').click({ timeout: 700 });
  } finally {
    site.close();
  }
});

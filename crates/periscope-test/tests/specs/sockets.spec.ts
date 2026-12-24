import { expect, test } from '@playwright/test';
import { echo } from './echo.ts';
import { serve, type Site } from './site.ts';

let site: Site;
let served: string[];
const main = `<script>
  window.log = [];
  window.open_ = (path, protocols) => {
    const ws = window.ws = new WebSocket(path, protocols);
    ws.binaryType = 'arraybuffer';
    ws.onopen = () => log.push('open ' + ws.protocol);
    ws.addEventListener('message', (e) => log.push(typeof e.data === 'string' ? e.data : [...new Uint8Array(e.data)]));
    ws.onclose = (e) => log.push(['close', e.code, e.reason]);
  };
</script>`;

test.beforeAll(async () => {
  site = await serve({ '/': main, '/framed': '<iframe src="/"></iframe>' });
  served = echo(site.server);
});
test.beforeEach(() => { served.length = 0; });
test.afterAll(() => site.close());

const log = (page: any) => expect.poll(() => page.evaluate(() => (window as any).log));

test('a mocked socket never reaches a server', async ({ page }) => {
  const got: any[] = [];
  await page.routeWebSocket('**/feed', (ws) => {
    got.push(ws.url(), ws.protocols());
    ws.onMessage((m) => {
      got.push(m);
      ws.send(typeof m === 'string' ? `re: ${m}` : Buffer.from([...m].reverse()));
    });
    ws.onClose((code, reason) => got.push([code, reason]));
  });
  await page.goto(site.url);
  await page.evaluate(() => (window as any).open_('/feed', ['v2', 'v1']));
  await log(page).toEqual(['open v2']);
  await page.evaluate(() => {
    const { ws } = window as any;
    ws.send('one');
    ws.send(new Blob([new Uint8Array([1, 2, 255])]));
    ws.send('two');
    ws.send(new Uint8Array([9, 7, 8]).subarray(1));
  });
  await log(page).toEqual(['open v2', 're: one', [255, 2, 1], 're: two', [8, 7]]);
  await page.evaluate(() => (window as any).ws.close(3001, 'bye'));
  const url = `${site.url.replace('http', 'ws')}/feed`;
  await expect.poll(() => got).toEqual([url, ['v2', 'v1'], 'one', Buffer.from([1, 2, 255]), 'two', Buffer.from([7, 8]), [3001, 'bye']]);
  expect(served).toEqual([]);
});

test('messages can be changed on their way to and from the server', async ({ page }) => {
  await page.routeWebSocket((url) => url.pathname === '/ws', (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((m) => server.send(typeof m === 'string' ? m.toUpperCase() : m));
    server.onMessage((m) => ws.send(typeof m === 'string' ? `${m}!` : m));
  });
  const frames: any[] = [];
  page.on('websocket', (ws: any) => {
    ws.on('framesent', (f: any) => frames.push(['sent', f.payload]));
    ws.on('framereceived', (f: any) => frames.push(['received', f.payload]));
  });
  await page.goto(site.url);
  await page.evaluate(() => (window as any).open_('/ws', 'chat'));
  await log(page).toEqual(['open chat']);
  await page.evaluate(() => { const { ws } = window as any; ws.send('hi'); ws.send(new Uint8Array([0, 200])); });
  await log(page).toEqual(['open chat', 'HI!', [0, 200]]);
  const bytes = Buffer.from([0, 200]);
  await expect.poll(() => ['sent', 'received'].map((way) => frames.filter((f) => f[0] === way).map((f) => f[1]))).toEqual([['HI', bytes], ['HI', bytes]]);
});

test('what has no handler is passed on, a close too', async ({ page }) => {
  await page.routeWebSocket(/\/ws$/, (ws) => { ws.connectToServer(); });
  await page.goto(site.url);
  await page.evaluate(() => (window as any).open_('/ws'));
  await log(page).toEqual(['open ']);
  await page.evaluate(() => { const { ws } = window as any; ws.send('hi'); ws.send('close me'); });
  await log(page).toEqual(['open ', 'hi', ['close', 4001, 'asked']]);
});

test('a socket no route is for works as before, and the handler can close one', async ({ page, context }) => {
  await context.routeWebSocket('/never', () => { throw new Error('not for this one'); });
  await context.routeWebSocket('**/shut', async (ws) => { await ws.close({ code: 4000, reason: 'no' }); });
  await page.goto(site.url);
  await page.evaluate(() => (window as any).open_('/plain'));
  await log(page).toEqual(['open ']);
  await page.evaluate(() => (window as any).ws.send('through'));
  await log(page).toEqual(['open ', 'through']);
  expect(served).toEqual(['/plain']);
  await page.evaluate(() => { (window as any).log = []; });
  await page.evaluate(() => (window as any).open_('/shut'));
  await expect.poll(() => page.evaluate(() => (window as any).log.at(-1))).toEqual(['close', 4000, 'no']);
  expect(await page.evaluate(() => [WebSocket.OPEN, (window as any).ws.readyState, (window as any).ws instanceof WebSocket])).toEqual([1, 3, true]);
});

test('sockets in a frame are routed, and end with their document', async ({ page }) => {
  let closed = 0;
  let route: any;
  await page.routeWebSocket('**/feed', (ws) => { route = ws; ws.onClose(() => { closed++; }); });
  await page.goto(`${site.url}/framed`);
  const inner = page.frameLocator('iframe').locator('html');
  await inner.evaluate((el: any) => el.ownerDocument.defaultView.open_('/feed'));
  await expect.poll(() => !!route).toBe(true);
  for (let i = 0; i < 20; i++) route.send(String(i));
  await expect.poll(() => inner.evaluate((el: any) => el.ownerDocument.defaultView.log.join())).toBe(`open ,${[...Array(20).keys()].join()}`);
  await page.goto(site.url);
  await expect.poll(() => closed).toBe(1);
  route.send('to nobody');
});

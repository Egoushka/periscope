import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';
import { failure, serve, type Site } from './site.ts';

let site: Site;
const show = "Promise.all([...this.files].map(async f => f.name + ':' + f.type + ':' + await f.text())).then(t => out.textContent = t.join('|'))";
const main = `<title>main</title>
  <label>One <input id="one" type="file" onchange="${show}"></label>
  <input id="many" type="file" multiple hidden onchange="${show}">
  <button onclick="many.click()">Attach</button>
  <button onclick="one.click()">Attach one</button>
  <a href="/file" download>Save</a>
  <button onclick="window.open('/popup')">Open</button>
  <a href="/popup" target="_blank" rel="noopener">Tab</a>
  <button onclick="setTimeout(() => window.open('/popup').close(), 0)">Blink</button>
  <iframe srcdoc="<input type=file onchange='out.textContent = this.files[0].name'><p id=out></p>"></iframe>
  <p id="out"></p>`;

test.beforeAll(async () => {
  site = await serve((req, res) => {
    if (req.url === '/file') {
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="report.bin"' });
      return res.end(Buffer.from([0, 1, 2, 255]));
    }
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(req.url === '/popup' ? '<title>popup</title><p id="p">real</p><script>document.title += window.seeded ?? ""; fetch("/data")</script>' : main);
  });
});
test.afterAll(() => site.close());

test('puts files on an input', async ({ page }) => {
  await page.goto(site.url);
  const dir = mkdtempSync(join(tmpdir(), 'periscope-files-'));
  writeFileSync(join(dir, 'a.txt'), 'from disk');
  await page.getByLabel('One').setInputFiles(join(dir, 'a.txt'));
  await expect(page.locator('#out')).toHaveText('a.txt:text/plain:from disk');
  await page.setInputFiles('#many', [
    { name: 'b.csv', mimeType: 'text/csv', buffer: Buffer.from('b') },
    { name: 'c.txt', mimeType: 'text/plain', buffer: Buffer.from('c') },
  ]);
  await expect(page.locator('#out')).toHaveText('b.csv:text/csv:b|c.txt:text/plain:c');
  await page.locator('#many').setInputFiles([]);
  await expect(page.locator('#out')).toHaveText('');
  await page.frameLocator('iframe').locator('input').setInputFiles({ name: 'in.txt', mimeType: 'text/plain', buffer: Buffer.from('x') });
  await expect(page.frameLocator('iframe').locator('#out')).toHaveText('in.txt');
  expect(await failure(page.locator('#one').setInputFiles([join(dir, 'a.txt'), join(dir, 'a.txt')]))).toMatch(/multiple/);
  expect(await failure(page.locator('#one').setInputFiles({ name: 'x' } as any))).toMatch(/mimeType/);
});

test('answers a file chooser', async ({ page }) => {
  await page.goto(site.url);
  const waiting = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: 'Attach', exact: true }).click();
  const chooser = await waiting;
  expect(chooser.isMultiple()).toBe(true);
  expect(chooser.page() === page).toBe(true);
  await chooser.setFiles({ name: 'd.txt', mimeType: 'text/plain', buffer: Buffer.from('chosen') });
  await expect(page.locator('#out')).toHaveText('d.txt:text/plain:chosen');

  const [single] = await Promise.all([page.waitForEvent('filechooser', (c: any) => !c.isMultiple()), page.getByRole('button', { name: 'Attach one' }).click()]);
  expect(await failure(single.setFiles(['a', 'b']))).toMatch(/one file/);
  expect(await failure((async () => single.element())())).toContain('not supported');
});

test('saves a download', async ({ page }) => {
  await page.goto(site.url);
  const waiting = page.waitForEvent('download');
  await page.getByRole('link', { name: 'Save' }).click();
  const download = await waiting;
  expect(download.suggestedFilename()).toBe('report.bin');
  expect(download.url()).toBe(`${site.url}/file`);
  expect(await download.failure()).toBe(null);
  const to = join(mkdtempSync(join(tmpdir(), 'periscope-saved-')), 'new/dir/copy.bin');
  await download.saveAs(to);
  expect([...readFileSync(to)]).toEqual([0, 1, 2, 255]);
  expect([...readFileSync(await download.path())]).toEqual([0, 1, 2, 255]);
});

test('a popup has the routes and scripts of its context before its first request', async ({ page, context }) => {
  await context.addInitScript(() => { (window as any).seeded = ' seeded'; });
  await context.route('**/data', (route: any) => route.fulfill({ body: 'routed' }));
  await page.goto(site.url);
  const waiting = page.waitForEvent('popup');
  await page.getByRole('button', { name: 'Open' }).click();
  const popup = await waiting;
  await expect(popup).toHaveTitle('popup seeded');
  expect(popup.url()).toBe(`${site.url}/popup`);
  expect(popup.context() === context).toBe(true);
  expect(context.pages().length).toBe(2);
  expect(await popup.evaluate(() => fetch('/data').then((r) => r.text()))).toBe('routed');
  await expect(popup.locator('#p')).toHaveText('real');
  await popup.close();
  expect(popup.isClosed()).toBe(true);
  expect(context.pages().length).toBe(1);
});

test('a noopener tab reaches the context, and a page that closes itself says so', async ({ page, context }) => {
  await page.goto(site.url);
  const [tab] = await Promise.all([context.waitForEvent('page'), page.getByRole('link', { name: 'Tab' }).click()]);
  await expect(tab).toHaveURL(`${site.url}/popup`);
  const closed = tab.waitForEvent('close');
  const lost = failure(tab.waitForEvent('download'));
  await tab.evaluate(() => { setTimeout(() => window.close(), 0); });
  await closed;
  expect(await lost).toContain('was closed');
  await page.getByRole('button', { name: 'Blink' }).click();
  await expect(page).toHaveTitle('main');
});

test('waiting reports a timeout and an unknown event', async ({ page }) => {
  await page.goto(site.url);
  expect(await failure(page.waitForEvent('popup', { timeout: 50 }))).toContain('Timeout 50ms exceeded while waiting for event "popup"');
  expect(await failure(page.waitForEvent('dialog'))).toContain('event "dialog" is not supported');
  const loaded = page.waitForEvent('load');
  await page.reload();
  await loaded;
});

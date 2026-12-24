// Every test does the same: find nothing left by another test, leave its own mark in each kind of storage, wait
// until every other worker has done so too, then find its own marks and no others.
import { createServer } from 'node:http';
import { expect, test, type Page } from '@playwright/test';

const origin = `http://127.0.0.1:${process.env.FIXTURE_PORT}`;
const workers = Number(process.env.FIXTURE_WORKERS);
/** The mistake to make on purpose: `context` shares one context between tests, `port` ignores the worker's index. */
const mistake = process.env.FIXTURE_MISTAKE;

let shared: ReturnType<Page['context']> | undefined;
test.beforeAll(async ({ browser }) => {
  if (mistake === 'context') shared = await browser.newContext({ baseURL: `${origin}/` });
});
test.afterAll(async () => {
  await shared?.close();
});

/** What this page can see, by kind of storage. */
const look = (page: Page) =>
  page.evaluate(async () => ({
    cookie: document.cookie,
    sentCookie: await (await fetch('/cookie')).text(),
    local: Object.values(localStorage).join(),
    session: Object.values(sessionStorage).join(),
    databases: (await indexedDB.databases()).map((d) => d.name).join(),
    caches: (await caches.keys()).join(),
    serviceWorkers: (await navigator.serviceWorker.getRegistrations())
      .map((r) => new URL(r.active?.scriptURL ?? 'none:').searchParams.get('own'))
      .join(),
    answeredBy: await (await fetch('/who')).text(),
  }));

const mark = (page: Page, own: string) =>
  page.evaluate(async (own: string) => {
    document.cookie = `own=${own}`;
    localStorage.setItem(own, own);
    sessionStorage.setItem(own, own);
    await new Promise((done, fail) => {
      const open = indexedDB.open(own);
      open.onsuccess = () => (open.result.close(), done(null));
      open.onerror = () => fail(open.error);
    });
    await caches.open(own);
    const controlled = new Promise((done) => navigator.serviceWorker.addEventListener('controllerchange', done, { once: true }));
    await navigator.serviceWorker.register(`/sw.js?own=${own}`);
    await controlled;
  }, own);

// Twice as many tests as workers: each browser is used again after its first test.
for (let n = 1; n <= workers * 2; n++) {
  test(`test ${n} sees only its own marks`, async ({ page: ownPage }, testInfo) => {
    const page = shared ? await shared.newPage() : ownPage;
    const own = `t${n}`;

    // The port a suite gives its own server: one per worker.
    const port = Number(process.env.FIXTURE_BASE_PORT) + (mistake === 'port' ? 0 : testInfo.parallelIndex);
    const server = createServer((_req, res) => res.writeHead(200, { 'access-control-allow-origin': '*' }).end(own));
    try {
      await new Promise<void>((done, fail) => server.once('error', fail).listen(port, '127.0.0.1', done));
      await page.goto(`/?own=${own}`);
      expect(await look(page)).toEqual({
        cookie: '',
        sentCookie: '',
        local: '',
        session: '',
        databases: '',
        caches: '',
        serviceWorkers: '',
        answeredBy: 'server',
      });

      await mark(page, own);
      const met = await fetch(`${origin}/meet?index=${testInfo.parallelIndex}`);
      const text = await met.text();
      expect(met.status, text).toBe(200);
      expect(JSON.parse(text)).toEqual(Array.from({ length: workers }, (_, i) => i));

      expect(await look(page)).toEqual({
        cookie: `own=${own}`,
        sentCookie: `own=${own}`,
        local: own,
        session: own,
        databases: own,
        caches: own,
        serviceWorkers: own,
        answeredBy: own,
      });
      expect(await page.evaluate(async (url: string) => (await fetch(url)).text(), `http://127.0.0.1:${port}/`)).toBe(own);
    } catch (e) {
      await fetch(`${origin}/absent`);
      throw e;
    } finally {
      server.closeAllConnections();
      await new Promise((done) => server.close(done));
    }
  });
}

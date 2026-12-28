import { expect, test } from '@playwright/test';
import { failure, serve } from './site.ts';

test('setContent replaces the document and runs its scripts', async ({ page }) => {
  await page.setContent('<!doctype html><title>one</title><p>old</p>');
  await page.setContent('<!doctype html><title>two</title><p id="p"></p><script>p.textContent = document.compatMode</script>');
  await expect(page.locator('p')).toHaveText('CSS1Compat');
  await expect(page).toHaveTitle('two');
  await page.locator('p').click();
});

test('setContent waits for what the page loads, or not when told so', async ({ page }) => {
  let release = () => {};
  const site = await serve((req, res) => {
    if (req.url !== '/slow.js') return res.end('<p>site</p>');
    release = () => res.end('window.loaded = true');
  });
  try {
    await page.goto(site.url);
    const html = '<p>new</p><img src="/slow.js">';
    expect(await failure(page.setContent(html, { timeout: 700 }))).toContain('Timeout 700ms exceeded');
    // The first one's image is still on its way, which must not count for the second.
    expect(await failure(page.setContent(html, { timeout: 700 }))).toContain('Timeout 700ms exceeded');
    await page.setContent(html, { waitUntil: 'domcontentloaded' });
    await expect(page.locator('p')).toHaveText('new');
    expect(page.url()).toBe(`${site.url}/`);
    release();
  } finally {
    site.close();
  }
});

test('rejects and resolves take every matcher', async () => {
  const no = () => Promise.reject(new TypeError('no such file'));
  await expect(no()).rejects.toThrow();
  await expect(no()).rejects.toThrow('such');
  await expect(no()).rejects.toThrow(/file$/);
  await expect(no()).rejects.toThrow(TypeError);
  await expect(no()).rejects.not.toThrow('other');
  await expect(no).rejects.toThrow('such');
  await expect(Promise.reject('plain')).rejects.toBe('plain');
  await expect(Promise.reject(undefined)).rejects.toBeUndefined();
  await expect(Promise.resolve({ a: 1 })).resolves.toEqual({ a: 1 });
  await expect(Promise.resolve(3)).resolves.not.toBe(4);
  expect(await failure(expect(Promise.resolve(5)).rejects.toThrow())).toContain('resolved instead of rejected');
  expect(await failure(expect(no()).resolves.toBe(1))).toContain('rejected instead of resolved');
  expect(await failure(expect(no()).rejects.toThrow('other'))).toContain('no such file');
  expect(() => { throw new Error('sync'); }).toThrow('sync');
});

test('mouse.click and dblclick act at a point, with the button asked for', async ({ page }) => {
  const html = `<div id=box style="position:fixed;left:0;top:0;width:200px;height:100px"></div><ul></ul>
    <script>for (const type of ['click', 'dblclick', 'contextmenu']) box.addEventListener(type, (e) => {
      e.preventDefault();
      document.querySelector('ul').append(Object.assign(document.createElement('li'), { textContent: type + '@' + e.clientX + ',' + e.clientY }));
    })</script>`;
  await page.goto(`data:text/html,${encodeURIComponent(html)}`);
  await page.mouse.click(20, 30);
  await page.mouse.dblclick(40, 50);
  await page.mouse.click(60, 70, { button: 'right' });
  await expect(page.locator('li')).toHaveText(['click@20,30', 'click@40,50', 'click@40,50', 'dblclick@40,50', 'contextmenu@60,70']);
});

test('a locator names the page it is on', async ({ page }) => {
  await page.setContent('<button>Go</button>');
  expect(page.getByRole('button').page()).toBe(page);
  expect(page.locator('body').getByRole('button').first().page()).toBe(page);
  expect(page.frameLocator('iframe').locator('p').page()).toBe(page);
});

test('locator.evaluateHandle waits for the element as locator.evaluate does', async ({ page }) => {
  await page.setContent('<ul></ul><script>setTimeout(() => document.querySelector("ul").innerHTML = "<li id=a>first</li>", 300)</script>');
  const handle = await page.locator('li').evaluateHandle((el: any, suffix: string) => el.id + suffix, '!');
  expect(await handle.jsonValue()).toBe('a!');
  expect(handle.asElement()).toBeNull();
  await handle.dispose();

  const missing = page.locator('#missing');
  const id = (el: any) => el.id;
  // Both failures are caught as the calls are made: either one may reject first.
  for (const message of await Promise.all([failure(missing.evaluate(id, undefined, { timeout: 500 })), failure(missing.evaluateHandle(id, undefined, { timeout: 500 }))])) {
    expect(message).toContain('Timeout 500ms exceeded');
  }
  await page.setContent('<p>a</p><p>b</p>');
  expect(await failure(page.locator('p').evaluateHandle(id))).toContain('strict mode violation');
});

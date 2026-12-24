import { expect, test } from '@playwright/test';
import { failure, serve, type Site } from './site.ts';

let site: Site;
const main = `<button onclick="out.textContent = String(confirm('Sure?'))">Confirm</button>
  <button onclick="out.textContent = String(prompt('Name?', 'nobody'))">Prompt</button>
  <button onclick="alert('Hi'); out.textContent = 'after'">Alert</button>
  <button onclick="window.open('/popup')">Open</button>
  <iframe srcdoc="<button onclick='parent.out.textContent = String(confirm(1))'>Inside</button>"></iframe>
  <p id="out"></p>`;

test.beforeAll(async () => {
  site = await serve({
    '/': main,
    '/popup': `<p id="p"></p><script>p.textContent = String(confirm('early'))</script>`,
    '/leave': `<input id="i"><script>onbeforeunload = (e) => { e.preventDefault(); return 'x'; }</script>`,
  });
});
test.afterAll(() => site.close());
test.beforeEach(({ page }) => page.goto(site.url));

test('a dialog nobody listens for is dismissed', async ({ page }) => {
  for (const [name, left] of [['Confirm', 'false'], ['Prompt', 'null'], ['Alert', 'after']]) {
    await page.getByRole('button', { name }).click();
    await expect(page.locator('#out')).toHaveText(left);
  }
  await page.frameLocator('iframe').getByRole('button').click();
  await expect(page.locator('#out')).toHaveText('false');
});

test('a listener reads the dialog and answers it', async ({ page }) => {
  const seen: string[] = [];
  page.on('dialog', async (d) => {
    seen.push(`${d.type()}|${d.message()}|${d.defaultValue()}|${d.page() === page}`);
    await d.accept(d.type() === 'prompt' ? 'Ann' : undefined);
  });
  for (const [name, left] of [['Confirm', 'true'], ['Prompt', 'Ann'], ['Alert', 'after']]) {
    await page.getByRole('button', { name }).click();
    await expect(page.locator('#out')).toHaveText(left);
  }
  expect(seen).toEqual(['confirm|Sure?||true', 'prompt|Name?|nobody|true', 'alert|Hi||true']);
});

test('once answers one dialog and the next is dismissed again', async ({ page }) => {
  page.once('dialog', (d) => d.accept());
  await page.getByRole('button', { name: 'Confirm' }).click();
  await expect(page.locator('#out')).toHaveText('true');
  await page.getByRole('button', { name: 'Confirm' }).click();
  await expect(page.locator('#out')).toHaveText('false');
});

test('waitForEvent hands over the dialog, which is answered only once', async ({ page }) => {
  const [dialog] = await Promise.all([
    page.waitForEvent('dialog'),
    page.evaluate(() => { setTimeout(() => (document.querySelector('button') as any).click(), 0); }),
  ]);
  expect(dialog.message()).toBe('Sure?');
  await dialog.dismiss();
  await expect(page.locator('#out')).toHaveText('false');
  expect(await failure(dialog.accept())).toContain('already handled');
});

test('a context hears the dialogs of every page, a popup included', async ({ page, context }) => {
  const seen: string[] = [];
  context.on('dialog', (d) => { seen.push(d.message()); return d.accept(); });
  await page.getByRole('button', { name: 'Confirm' }).click();
  await expect(page.locator('#out')).toHaveText('true');
  const [popup] = await Promise.all([page.waitForEvent('popup'), page.getByRole('button', { name: 'Open' }).click()]);
  await expect(popup.locator('#p')).toHaveText('true');
  expect(seen).toEqual(['Sure?', 'early']);
});

test('leaving a page that asks to stay goes on', async ({ page }) => {
  await page.goto(`${site.url}/leave`);
  await page.locator('#i').fill('typed');
  await page.goto(site.url);
  await expect(page.locator('#out')).toBeAttached();
});

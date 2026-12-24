import { expect, test } from '@playwright/test';
import { serve } from './site.ts';

// Each value begins in its own way: a typed one is hidden from its fourth letter on, and would hide its neighbours.
const html = { 'content-type': 'text/html' };

test('logs in over the API', async ({ page, context }) => {
  const site = await serve((req, res) => {
    res.writeHead(200, req.url === '/login' ? { 'set-cookie': 'sid=LoginPlanted9; Path=/' } : html);
    res.end(req.url === '/login' ? '{"access_token":"BodyPlanted9"}' : `<script>document.cookie = 'own=OwnPlanted9; path=/never'; console.log('own OwnPlanted9')</script>`);
  });
  try {
    const answer = await context.request.post(`${site.url}/login`);
    await page.goto(site.url);
    const cookies = (await context.cookies()).map((c: any) => c.value);
    throw new Error(`got ${cookies.join(' and ')} with ${await answer.text()} and OwnPlanted9`);
  } finally {
    site.close();
  }
});

test('logs in without a page', async ({ request }) => {
  const site = await serve((_, res) => {
    res.writeHead(200, { 'set-cookie': 'sid=AlonePlanted9; Path=/' });
    res.end('welcome');
  });
  try {
    await request.post(`${site.url}/login`);
    throw new Error('the cookie is AlonePlanted9');
  } finally {
    site.close();
  }
});

test('reads password fields', async ({ page }) => {
  const field = (value: string) => `<input type="password" value="${value}"><script>console.log('has ${value}')</script>`;
  const site = await serve((req, res) => {
    res.writeHead(200, html);
    if (req.url === '/frame') return void res.end(`${field('FramePlanted9')}<form name="querySelectorAll"></form>`);
    res.end(`${field('PrefilledPlanted9')}<input id="set" type="password">
      <iframe src="${site.other}/frame"></iframe><iframe srcdoc='${field('InnerPlanted9')}'></iframe>
      <script>
        document.querySelector('#set').value = 'ScriptSetPlanted9'; console.log('set ScriptSetPlanted9');
        document.body.appendChild(document.createElement('div')).attachShadow({ mode: 'open' }).innerHTML = '<input type="password" value="ShadowPlanted9">';
        console.log('shadow ShadowPlanted9');
        localStorage.setItem('auth_token', 'StoredPlanted9'); console.log('stored StoredPlanted9');
      </script>`.replace("document.querySelector('#set')", "document.getElementById('set')"));
  });
  try {
    await page.goto(site.url);
    await expect(page.locator('#set')).toHaveAttribute('value', 'AttributePlanted9', { timeout: 200 }).catch(() => {});
    await expect(page.locator('input').first()).toHaveValue('ExpectedPlanted9', { timeout: 200 });
  } finally {
    site.close();
  }
});

test('answers dialogs on a page it wrote', async ({ page }) => {
  const html = `<input type="password" value="ContentPlanted9">
    <button onclick="console.log('answered ' + prompt('is it ContentPlanted9?', 'ContentPlanted9'))">Ask</button>`;
  let asked = '';
  page.on('dialog', async (d: any) => {
    asked = `${d.message()} ${d.defaultValue()}`;
    await d.accept('AnswerPlanted9');
  });
  await page.setContent('<input type="password" value="ReplacedPlanted9">');
  await page.setContent(html);
  await page.locator('button').click();
  throw new Error(`asked ${asked} on ${html} after ReplacedPlanted9, answered AnswerPlanted9`);
});

// What a page does after the test's last action is seen only by the look the trace takes before the page is gone.
const later = (name: string) => `<input type="password"><script>setTimeout(() => {
  document.querySelector('input').value = '${name}Planted9'; console.log('later ${name}Planted9');
}, 300)</script>`;
const wait = () => new Promise((done) => setTimeout(done, 900));

test('ends after its page changed', async ({ page }) => {
  await page.setContent(later('Ending'));
  await wait();
  throw new Error('the field has EndingPlanted9');
});

test('closes a page that changed', async ({ page: other, context }) => {
  const page = await context.newPage();
  await page.setContent(later('Closing'));
  await wait();
  await page.close();
  await other.setContent('still here');
  throw new Error('the field had ClosingPlanted9');
});

test('closes a context that changed', async ({ page: other, browser }) => {
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.setContent(later('Leaving'));
  await wait();
  await context.close();
  await other.setContent('still here');
  throw new Error('the field had LeavingPlanted9');
});

test('has a cookie for a moment', async ({ page }) => {
  const site = await serve((_, res) => {
    res.writeHead(200, html);
    res.end(`<script>
      setTimeout(() => {
        document.cookie = 'brief=BriefPlanted9'; console.log('brief BriefPlanted9');
        document.cookie = 'brief=; max-age=0';
      }, 300);
    </script>`);
  });
  try {
    await page.goto(site.url);
    await wait();
    throw new Error('the cookie was BriefPlanted9');
  } finally {
    site.close();
  }
});

test('says too much at once', async ({ page }) => {
  await page.setContent('<p>burst</p>');
  await page.evaluate(() => { for (let n = 0; n < 40000; n++) console.log('line ' + n); });
  throw new Error('the page was loud');
});

test('has a loud page', async ({ page }, info) => {
  info.setTimeout(30000);
  const site = await serve((_, res) => {
    res.writeHead(200, html);
    res.end(`<script>
      const v = (n) => n + 'Planted' + 'c'.repeat(200);
      for (let n = 0; n < 150; n++) document.cookie = 'c' + n + '=' + v(n) + '; path=/never';
      for (let n = 0; n < 2000; n++) console.log((v(n % 150) + ' ').repeat(25));
      fetch('/' + 'u'.repeat(600000)).catch(() => {});
    </script>`);
  });
  try {
    await page.goto(site.url);
    await page.locator('#nowhere').click({ timeout: 500 });
  } finally {
    site.close();
  }
});

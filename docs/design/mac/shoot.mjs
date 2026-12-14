// Renders every mockup to shots/<screen>-dark.png and -light.png at 1440x900, device scale 2.
// node docs/design/mac/shoot.mjs [screen ...]   (PLAYWRIGHT=path/to/playwright/index.mjs to pick another copy)
import { readdirSync, mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const pw = process.env.PLAYWRIGHT || '/home/node/work/personal/wheelhouse/node_modules/playwright/index.mjs';
const { chromium } = await import(pw);
const dir = fileURLToPath(new URL('.', import.meta.url));
mkdirSync(`${dir}shots`, { recursive: true });
const want = process.argv.slice(2);
const screens = readdirSync(dir).filter((f) => f.endsWith('.html')).map((f) => f.slice(0, -5)).filter((s) => !want.length || want.includes(s));

const browser = await chromium.launch();
try {
  for (const theme of ['dark', 'light']) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: theme });
    const page = await ctx.newPage();
    for (const s of screens) {
      await page.goto(`file://${dir}${s}.html#${theme}`);
      await page.evaluate(() => document.fonts.ready);
      await page.screenshot({ path: `${dir}shots/${s}-${theme}.png`, fullPage: s === 'states', animations: 'disabled' });
    }
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(`${screens.length} screens x 2 themes`);

import { expect, test } from '@playwright/test';

test.use({ viewport: { width: 400, height: 600 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true });

// Nothing above 1000 px, so a picture of the top of the document is nearly empty.
const PAGE = `<meta name="viewport" content="width=device-width, initial-scale=1"><body style="margin:0">
<div style="height:1000px"></div><button id="go">go</button>
<div style="font:12px monospace;word-break:break-all">${Array.from({ length: 6000 }, (_, i) => (i * 7919).toString(36)).join('#')}</div>`;

test('fails after scrolling', async ({ page }) => {
  await page.setContent(PAGE);
  await page.evaluate(() => scrollTo(0, 1100));
  await expect(page.locator('#go')).toHaveText('never', { timeout: 500 });
});

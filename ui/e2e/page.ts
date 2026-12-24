// Steps several specs share.
import { expect, type Page } from '@periscope/test';

export async function signIn(page: Page) {
  await page.goto('/');
  await page.getByLabel('Owner token').fill(process.env['E2E_OWNER_TOKEN']!);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('heading', { name: 'Sessions', exact: true })).toBeVisible();
}

/** The colour in the middle of the live view, as `r,g,b`, or '' while nothing is drawn. */
export const liveColour = (page: Page): Promise<string> =>
  page.evaluate(() => {
    const cv = document.querySelector('canvas');
    if (!cv?.width || !cv.height) return '';
    const [r, g, b, a] = cv.getContext('2d')!.getImageData(cv.width / 4, cv.height / 4, 1, 1).data;
    return a ? [r, g, b].join() : '';
  });

/** The site's green, with room for what JPEG does to it. */
export async function expectSiteDrawn(page: Page) {
  await expect
    .poll(
      async () => {
        const [r, g, b] = (await liveColour(page)).split(',').map(Number);
        return Math.abs(r) < 20 && Math.abs(g - 128) < 20 && Math.abs(b - 64) < 20;
      },
      { timeout: 30_000, message: 'the live view shows the page the agent opened' },
    )
    .toBe(true);
}

/** Closes from the session's own page, so with its live view open: that once hung the whole control plane. */
export async function closeSession(page: Page) {
  await page.getByRole('button', { name: 'Close session' }).click();
  await page.getByRole('group', { name: 'Confirm closing' }).getByRole('button', { name: 'Close session' }).click();
  await expect(page.getByText('No sessions yet.')).toBeVisible();
}

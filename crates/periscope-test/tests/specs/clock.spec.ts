import { expect, test } from '@playwright/test';
import { failure, serve, type Site } from './site.ts';

let site: Site;
const NOON = new Date('2026-03-04T12:00:00Z');
const main = `<p></p><a href="/" target="_blank">open</a><script>
  window.log = [];
  window.atLoad = Date.now();
  const show = () => { document.querySelector('p').textContent = new Date().toISOString().slice(11, 19); };
  show();
  setInterval(show, 1000);
</script>`;

test.beforeAll(async () => { site = await serve({ '/': main, '/framed': '<iframe src="/"></iframe>' }); });
test.afterAll(() => site.close());

const ev = (page: any, f: string) => page.evaluate(`(${f})()`);

test('runFor fires every timer that is due, fastForward each once', async ({ page }) => {
  await page.clock.install({ time: NOON });
  await page.goto(site.url);
  await page.clock.pauseAt('2026-03-04T13:00:00Z');
  await expect(page.locator('p')).toHaveText('13:00:00');
  await ev(page, `() => { setInterval(() => log.push(performance.now()), 10000); }`);
  await page.clock.runFor(30_000);
  await expect(page.locator('p')).toHaveText('13:00:30');
  expect((await ev(page, '() => log')).length).toBe(3);
  await page.clock.fastForward('01:00');
  await expect(page.locator('p')).toHaveText('13:01:30');
  expect((await ev(page, '() => log')).length).toBe(4);
  await page.clock.setSystemTime(NOON);
  expect(await ev(page, '() => Date.now()')).toBe(NOON.getTime());
  await page.clock.resume();
  await expect.poll(() => ev(page, '() => Date.now()')).toBeGreaterThan(NOON.getTime() + 200);
});

test('frames, idle callbacks, dates and aborts follow the clock', async ({ page }) => {
  await page.goto(site.url);
  await page.clock.install({ time: NOON });
  await page.clock.pauseAt(NOON.getTime() + 60_000);
  await ev(page, `() => {
    const frame = () => { log.push('frame'); if (log.length < 3) requestAnimationFrame(frame); };
    requestAnimationFrame(frame);
    cancelAnimationFrame(requestAnimationFrame(() => log.push('cancelled')));
    requestIdleCallback((d) => log.push('idle ' + d.didTimeout));
    window.signal = AbortSignal.timeout(100);
    window.day = new Intl.DateTimeFormat('en', { timeZone: 'UTC', hour: '2-digit', minute: '2-digit', hour12: false });
  }`);
  expect(await ev(page, `() => [log, day.format(), signal.aborted, class extends Date {}.name, String(new (class extends Date {})().getTime())]`)).toEqual([[], '12:01', false, '', String(NOON.getTime() + 60_000)]);
  await page.clock.runFor(100);
  expect(await ev(page, '() => [log, signal.aborted, signal.reason.name]')).toEqual([['frame', 'frame', 'frame', 'idle false'], true, 'TimeoutError']);
});

test('a fixed time holds in frames, new pages and popups', async ({ page, context }) => {
  await page.clock.setFixedTime(NOON);
  await page.goto(`${site.url}/framed`);
  await expect(page.frameLocator('iframe').locator('p')).toHaveText('12:00:00');
  const other = await context.newPage();
  await other.goto(site.url);
  expect(await ev(other, '() => atLoad')).toBe(NOON.getTime());
  const opened = other.waitForEvent('popup');
  await other.locator('a').click();
  const popup: any = await opened;
  await popup.waitForLoadState();
  expect(await ev(popup, '() => atLoad')).toBe(NOON.getTime());
  await context.clock.setFixedTime(NOON.getTime() + 5000);
  for (const p of [other, popup]) expect(await ev(p, '() => Date.now()')).toBe(NOON.getTime() + 5000);
  await expect(page.frameLocator('iframe').locator('p')).toHaveText('12:00:05');
});

test('a move counts once in a page opened later', async ({ page, context }) => {
  await page.goto(site.url);
  await page.clock.install({ time: NOON });
  await page.clock.pauseAt(NOON.getTime() + 60_000);
  await page.clock.runFor('01:00');
  const opened = page.waitForEvent('popup');
  await ev(page, `() => { window.open('/'); }`);
  const popup: any = await opened;
  await popup.waitForLoadState();
  expect(await ev(popup, '() => Date.now()')).toBe(NOON.getTime() + 120_000);
  await context.clock.runFor(1000);
  await expect(popup.locator('p')).toHaveText('12:02:01');
});

test('wrong times and ticks are refused', async ({ page }) => {
  await page.goto(site.url);
  expect(await failure(page.clock.runFor('1:2:3:4'))).toContain(`'mm:ss' and 'hh:mm:ss'`);
  expect(await failure(page.clock.fastForward('00:75'))).toContain('Invalid time');
  expect(await failure(page.clock.runFor(-1))).toContain('Negative ticks');
  expect(await failure(page.clock.setFixedTime('not a date'))).toContain('Invalid date');
  await page.clock.install();
  expect(await failure(page.clock.pauseAt(1))).toContain('Cannot fast-forward to the past');
});

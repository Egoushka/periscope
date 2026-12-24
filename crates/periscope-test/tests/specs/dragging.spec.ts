import { expect, test } from '@playwright/test';
import { failure } from './site.ts';

const html = `<ul><li draggable="true" ondragstart="event.dataTransfer.setData('text/plain', this.textContent)">one</li></ul>
  <section ondragover="event.preventDefault()" ondrop="event.preventDefault(); this.append(event.dataTransfer.getData('text/plain') + '@' + event.offsetX)" style="width:200px;height:60px;background:#eee"><h2>Done: </h2></section>
  <input type="range" min="0" max="100" value="0" style="width:200px;margin:0">`;

test.beforeEach(async ({ page }) => { await page.goto(`data:text/html,${encodeURIComponent(html)}`); });

test('dragTo drops on the target', async ({ page }) => {
  await page.getByRole('listitem').dragTo(page.locator('section'), { targetPosition: { x: 7, y: 50 }, steps: 3 });
  await expect(page.locator('section')).toHaveText('Done: one@7');
  await page.dragAndDrop('li', 'h2');
  await expect(page.locator('section')).toContainText('one@7one@');
});

test('dragTo moves what follows the pointer', async ({ page }) => {
  const range = page.locator('input');
  await range.dragTo(range, { sourcePosition: { x: 8, y: 8 }, targetPosition: { x: 192, y: 8 } });
  expect(await range.inputValue()).toBe('100');
});

test('mouse calls drag, and a missing target is named', async ({ page }) => {
  const from = (await page.locator('li').boundingBox())!;
  const to = (await page.locator('section').boundingBox())!;
  await page.mouse.move(from.x + 5, from.y + 5);
  await page.mouse.down();
  await page.mouse.move(to.x + 9, to.y + 50, { steps: 4 });
  await page.mouse.up();
  await expect(page.locator('section')).toHaveText('Done: one@9');
  expect(await failure(page.locator('li').dragTo(page.locator('#none'), { timeout: 300 }))).toContain('#none');
});

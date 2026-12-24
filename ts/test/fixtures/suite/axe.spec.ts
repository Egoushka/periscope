import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { AxeBuilder } from '@axe-core/playwright';
import { expect, test } from '@playwright/test';

test('axe reports the same with and without the fast path', async ({ page, context }) => {
  // A caller's own source is run as given, so this is stock axe.run().
  const stock = readFileSync(createRequire(import.meta.url).resolve('axe-core/axe.min.js'), 'utf8');
  const report = async (axeSource?: string) => {
    const tab = await context.newPage();
    await tab.goto('/');
    const { violations, incomplete } = await new AxeBuilder({ page: tab, axeSource })
      .options({ resultTypes: ['violations', 'incomplete'] })
      .analyze();
    const fast = await tab.evaluate(() => /__periscopeFlattenColors/.test(String((window as any).axe.commons.color.flattenColors)));
    return { fast, found: { violations, incomplete } };
  };
  const quick = await report();
  const plain = await report(stock);
  expect([quick.fast, plain.fast]).toEqual([true, false]);
  expect(quick.found).toEqual(plain.found);
  expect(quick.found.violations.map((v: any) => v.id)).toEqual(expect.arrayContaining(['color-contrast', 'image-alt']));
});

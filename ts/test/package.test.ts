// The tarball npm would publish, installed in a new project: a spec runs, and its types hold for a strict consumer.

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { packageDir, run } from './run.ts';

const spec = `
import { expect, test } from '@playwright/test';
import { chromium, expect as sameExpect } from '@periscope/test';

test('the installed package runs a spec', async ({ page }) => {
  expect(sameExpect).toBe(expect);
  expect(typeof chromium.launch).toBe('function');
  await page.goto('data:text/html,<button onclick="this.textContent = 1">Go</button>');
  await page.getByRole('button').click();
  await expect(page.getByRole('button')).toHaveText('1');
  console.error('entry ' + process.argv[1]);
});
`;

const consumer = `
import { chromium, defineConfig, expect, test, type BrowserContext, type Locator, type Page } from '@periscope/test';
import AxeBuilder from '@periscope/test/axe';

export default defineConfig({ timeout: 1000 });
export async function use(page: Page): Promise<string | null> {
  const button: Locator = page.getByRole('button', { name: 'Go' });
  const context: BrowserContext = await (await chromium.launch()).newContext();
  await context.close();
  await button.page().mouse.click(1, 1);
  await button.click();
  await expect(button).toBeVisible();
  await new AxeBuilder({ page }).analyze();
  await (await chromium.launch()).close();
  // @ts-expect-error a page has no such call
  page.noSuchCall();
  return button.textContent();
}
test('typed', async ({ page }: { page: Page }) => { await use(page); });
`;

test('the notices in the package are those of the repository', () => {
  const read = (...path: string[]) => readFileSync(join(packageDir, ...path), 'utf8');
  for (const file of ['LICENSE', 'THIRD-PARTY-NOTICES']) assert.equal(read(file), read('..', file), file);
});

test('npm pack, install, run', async () => {
  const root = mkdtempSync(join(tmpdir(), 'periscope-pack-'));
  try {
    const npm = (cwd: string, ...args: string[]) => execFileSync('npm', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
    const [{ filename, files }] = JSON.parse(npm(packageDir, 'pack', '--json', '--silent', '--pack-destination', root));
    const shipped = files.map((f: { path: string }) => f.path);
    for (const file of ['LICENSE', 'THIRD-PARTY-NOTICES', 'README.md', 'package.json', 'dist/index.js', 'dist/index.d.ts', 'dist/worker.js']) assert.ok(shipped.includes(file), file);
    assert.deepEqual(shipped.filter((f: string) => /^(src|test|node_modules)\//.test(f)), []);

    const project = join(root, 'project');
    mkdirSync(project);
    writeFileSync(join(project, 'package.json'), '{"name":"consumer","private":true,"type":"module"}');
    npm(project, 'install', '--no-audit', '--no-fund', '--silent', join(root, filename));
    const installed = join(project, 'node_modules/@periscope/test');
    assert.ok(existsSync(join(installed, 'dist/worker.js')));

    writeFileSync(join(project, 'playwright.config.ts'), "export default { testDir: '.', timeout: 60000, workers: 1 };\n");
    writeFileSync(join(project, 'one.spec.ts'), spec);
    const r = await run(project, ['--reporter', 'json'], { PERISCOPE_TEST_PACKAGE: undefined });
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.equal(JSON.parse(r.stdout).passed, 1);
    assert.ok(r.stderr.includes(`entry ${join(installed, 'dist/worker.js')}`), r.stderr);
    assert.deepEqual(r.left, []);

    writeFileSync(join(project, 'typed.ts'), consumer);
    const tsc = join(packageDir, 'node_modules/typescript/bin/tsc');
    const flags = '--noEmit --strict --module nodenext --target es2023 --lib es2024,dom,dom.iterable --types node --typeRoots'.split(' ');
    execFileSync(process.execPath, [tsc, ...flags, join(packageDir, 'node_modules/@types'), 'typed.ts'], { cwd: project, stdio: 'inherit' });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

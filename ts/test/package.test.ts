// The tarball npm would publish, installed in a new project: a spec runs, and its types hold for a strict consumer.

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { packageDir, run, runner } from './run.ts';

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

// Plain Node, outside the runner: the library has to find the runner by itself.
const script = `
import { chromium } from '@periscope/test';

const browser = await chromium.launch();
const page = await browser.newPage();
await page.goto('data:text/html,<title>outside</title>');
console.log(await page.title());
await browser.close();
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
    const pack = (dir: string) => JSON.parse(npm(dir, 'pack', '--json', '--silent', '--pack-destination', root))[0] as { filename: string; files: { path: string }[] };
    const main = pack(packageDir);
    const shipped = main.files.map((f) => f.path);
    for (const file of ['LICENSE', 'THIRD-PARTY-NOTICES', 'README.md', 'package.json', 'bin/periscope-test.js', 'dist/index.js', 'dist/index.d.ts', 'dist/worker.js']) assert.ok(shipped.includes(file), file);
    assert.deepEqual(shipped.filter((f) => /^(src|test|scripts|node_modules)\//.test(f)), []);

    // The runner travels in one package per platform, made from the binary of that platform.
    const platformDir = join(root, 'platform');
    execFileSync(process.execPath, [join(packageDir, 'scripts/platform-package.mjs'), runner, platformDir]);
    const platform = pack(platformDir);
    assert.deepEqual(platform.files.map((f) => f.path).sort(), ['LICENSE', 'THIRD-PARTY-NOTICES', 'package.json', 'periscope-test']);
    // The binary holds other people's code, so its package names each crate and carries their licence texts.
    const notices = readFileSync(join(platformDir, 'THIRD-PARTY-NOTICES'), 'utf8');
    for (const crate of ['psl', 'tokio', 'serde_json']) assert.match(notices, new RegExp(`^${crate} \\d+\\.\\d+`, 'm'), crate);
    assert.match(notices, /Permission is hereby granted/);
    assert.doesNotMatch(notices, /^periscope-(test|driver) /m);

    const project = join(root, 'project');
    mkdirSync(project);
    writeFileSync(join(project, 'package.json'), '{"name":"consumer","private":true,"type":"module"}');
    npm(project, 'install', '--no-audit', '--no-fund', '--silent', join(root, main.filename), join(root, platform.filename));
    const installed = join(project, 'node_modules/@periscope/test');
    assert.ok(existsSync(join(installed, 'dist/worker.js')));

    writeFileSync(join(project, 'playwright.config.ts'), "export default { testDir: '.', timeout: 60000, workers: 1 };\n");
    writeFileSync(join(project, 'one.spec.ts'), spec);
    // Nothing from this checkout: the command npm linked starts the runner the platform package brought.
    const alone = { PERISCOPE_TEST_PACKAGE: undefined, PERISCOPE_TEST_BIN: undefined };
    const r = await run(project, ['--reporter', 'json'], alone, join(project, 'node_modules/.bin/periscope-test'));
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.equal(JSON.parse(r.stdout).passed, 1);
    assert.ok(r.stderr.includes(`entry ${join(installed, 'dist/worker.js')}`), r.stderr);
    assert.ok(r.seen.has('periscope-test'), [...r.seen].join());
    assert.deepEqual(r.left, []);

    writeFileSync(join(project, 'script.mjs'), script);
    const env = { ...process.env, ...alone };
    assert.equal(execFileSync(process.execPath, ['script.mjs'], { cwd: project, env, encoding: 'utf8', timeout: 60_000 }), 'outside\n');

    writeFileSync(join(project, 'typed.ts'), consumer);
    const tsc = join(packageDir, 'node_modules/typescript/bin/tsc');
    const flags = '--noEmit --strict --module nodenext --target es2023 --lib es2024,dom,dom.iterable --types node --typeRoots'.split(' ');
    execFileSync(process.execPath, [tsc, ...flags, join(packageDir, 'node_modules/@types'), 'typed.ts'], { cwd: project, stdio: 'inherit' });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

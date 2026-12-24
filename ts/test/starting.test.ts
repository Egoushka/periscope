// What a run starts and how much it says to the browser process. These count processes and calls, not seconds, so a
// busy machine cannot fail them.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fixture, packageDir, run } from './run.ts';

async function starting(workers: number, env: Record<string, string> = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'periscope-starting-'));
  const log = join(dir, 'log');
  try {
    const r = await run(fixture('starting'), ['--workers', String(workers)], { PERISCOPE_TEST_PACKAGE: packageDir, FIXTURE_LOG: log, ...env });
    assert.equal(r.code, 0, `${r.stdout}\n${r.stderr}`);
    assert.match(r.stdout, /3 passed/);
    assert.deepEqual(r.left, []);
    return { ...r, lines: readFileSync(log, 'utf8').trim().split('\n') };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('workers start side by side while the first one already runs tests', async () => {
  const { lines } = await starting(3, { FIXTURE_PARALLEL: '1' });
  assert.deepEqual(lines.filter((l) => /^(met|alone)/.test(l)).sort(), ['met 2', 'met 3']);
});

test('no worker starts that has nothing to run, and no process for a globalSetup the config lacks', async () => {
  const { lines } = await starting(4);
  assert.deepEqual(lines.filter((l) => l.startsWith('loaded')), ['loaded 1']);
  assert.equal(lines.filter((l) => l === 'config').length, 1);
});

test('a globalSetup written as a function runs once', async () => {
  const { lines } = await starting(1, { FIXTURE_SETUP: '1' });
  assert.equal(lines.filter((l) => l === 'setup').length, 1);
});

test('a test makes no more calls to the browser process than it needs', async () => {
  const { stderr } = await starting(1, { PERISCOPE_TRACE: '1' });
  const calls = [...stderr.matchAll(/^\[rpc \d+\] -> (\S+)/gm)].map((m) => m[1]);
  const each = calls.filter((m) => !m.startsWith('browser.'));
  // 13 per test to set the page up and close it, and 4 in the test itself. Raise this only for a call every test needs.
  assert.ok(each.length > 0 && each.length <= 3 * 17, `${each.length} calls: ${each.join(' ')}`);
});

import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fixture, freePort, packageDir, run, type Run } from './run.ts';

const rows = (r: Run) => {
  assert.match(r.stdout, /^\{/, `no JSON report\n${r.stdout}\n${r.stderr}`);
  return JSON.parse(r.stdout) as {
    passed: number;
    failed: number;
    skipped: number;
    results: { title: string; project: string; status: string; error: string | null }[];
  };
};

test('the fixture suite passes in both projects, and every process it started ends', async () => {
  const state = mkdtempSync(join(tmpdir(), 'periscope-suite-'));
  try {
    const port = await freePort();
    const r = await run(fixture('suite'), ['--reporter', 'json'], {
      PERISCOPE_TEST_PACKAGE: packageDir,
      FIXTURE_PORT: String(port),
      FIXTURE_STATE: state,
    });
    const report = rows(r);
    const bad = report.results.filter((x) => x.status !== 'passed');
    assert.deepEqual(bad, [], r.stderr);
    assert.equal(r.code, 0, r.stderr);

    const titles = [
      'axe reports the same with and without the fast path',
      'first test starts clean',
      'passes on the second attempt',
      'second test starts clean',
      'the project sets the viewport',
    ];
    for (const project of ['wide', 'narrow']) {
      assert.deepEqual(report.results.filter((x) => x.project === project).map((x) => x.title).sort(), titles);
    }
    // The first attempt failed on purpose; two marks per project mean exactly one retry.
    for (const width of [1200, 400]) {
      assert.equal(readFileSync(join(state, `attempts-${width}`), 'utf8'), 'xx');
      assert.match(r.stderr, new RegExp(`viewport ${width}`));
    }

    assert.ok([...r.seen].some((c) => /chrom|headless/.test(c)), `expected to see a browser among ${[...r.seen]}`);
    assert.deepEqual(r.left, []);
    await assert.rejects(fetch(`http://127.0.0.1:${port}/`), 'the web server is still up');
  } finally {
    rmSync(state, { recursive: true, force: true });
  }
});

test('a test past its limit fails, the next one runs, and nothing is left behind', async () => {
  const r = await run(fixture('timeout'), ['--reporter', 'json'], { PERISCOPE_TEST_PACKAGE: packageDir });
  const report = rows(r);
  assert.equal(r.code, 1, r.stderr);
  const hang = report.results.find((x) => x.title === 'never ends');
  assert.equal(hang?.status, 'failed');
  assert.match(hang?.error ?? '', /Test timeout of 5000ms exceeded/);
  assert.equal(report.results.find((x) => x.title === 'the next test still runs')?.status, 'passed');
  assert.deepEqual(r.left, []);
});

// Two workers never share cookies, storage, service workers or ports, at any worker count.
import assert from 'node:assert/strict';
import { availableParallelism } from 'node:os';
import { test } from 'node:test';
import { fixture, freePort, freePorts, packageDir, run } from './run.ts';

// A browser per worker is heavy, so by default the counts stop at 4, which is every count on a CI machine.
// PERISCOPE_WORKER_COUNTS=24 (or 1,8,24) picks others.
const counts = process.env.PERISCOPE_WORKER_COUNTS?.split(',').map(Number) ??
  Array.from({ length: Math.min(4, availableParallelism()) }, (_, i) => i + 1);

async function workers(count: number, mistake?: 'context' | 'port') {
  const r = await run(fixture('workers'), ['--reporter', 'json'], {
    PERISCOPE_TEST_PACKAGE: packageDir,
    FIXTURE_WORKERS: String(count),
    FIXTURE_PORT: String(await freePort()),
    FIXTURE_BASE_PORT: String(await freePorts(count)),
    FIXTURE_MISTAKE: mistake,
  });
  assert.match(r.stdout, /^\{/, `no JSON report\n${r.stdout}\n${r.stderr}`);
  assert.deepEqual(r.left, []);
  const report = JSON.parse(r.stdout) as { results: { title: string; status: string; error: string | null }[] };
  return { ...r, results: report.results };
}

for (const count of counts) {
  test(`${count} worker(s) share nothing`, async () => {
    const r = await workers(count);
    assert.deepEqual(r.results.filter((x) => x.status !== 'passed'), [], r.stderr);
    assert.equal(r.results.length, count * 2);
    assert.equal(r.code, 0, r.stderr);
  });
}

// The checks above are worth something only if they fail when workers do share.
test('a shared context is caught', async () => {
  const r = await workers(1, 'context');
  assert.equal(r.code, 1, r.stderr);
  assert.deepEqual(r.results.map((x) => x.status).sort(), ['failed', 'passed'], r.results.map((x) => `${x.title}: ${x.error}`).join('\n'));
  assert.match(r.results.find((x) => x.status === 'failed')!.error ?? '', /own=t1/);
});

test('a shared port is caught', async () => {
  const r = await workers(2, 'port');
  assert.equal(r.code, 1, r.stderr);
  assert.match(r.results.map((x) => x.error).join('\n'), /EADDRINUSE/);
});

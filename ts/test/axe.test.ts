import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { AxeBuilder, optimizeAxeSource } from '../src/axe.ts';

const require = createRequire(import.meta.url);
const read = (file: string) => readFileSync(require.resolve(`axe-core/${file}`), 'utf8');

test('the pinned axe-core, in both builds, takes the fast path', () => {
  assert.equal(require('axe-core/package.json').version, '4.14.1');
  for (const file of ['axe.min.js', 'axe.js']) {
    const fast = optimizeAxeSource(read(file));
    assert.match(fast, /function __periscopeFlattenColors\(/, file);
    // It still parses.
    new Function(fast);
  }
});

test('a build of another shape is left alone', () => {
  const other = read('axe.min.js').replaceAll('"normal"', '"plain"');
  assert.equal(optimizeAxeSource(other), other);
  // Two candidates are as unknown as none.
  const source = read('axe.min.js');
  const twice = source + source;
  assert.equal(optimizeAxeSource(twice), twice);
});

// analyze() against a stand-in page: what is sent to the page, and what is said on stderr. The run in a real page is
// in fixtures/suite/axe.spec.ts.
test('an unknown build runs through axe.run() unmodified, and is reported once', async (t) => {
  const suite = mkdtempSync(join(tmpdir(), 'periscope-axe-'));
  const back = process.cwd();
  t.after(() => {
    process.chdir(back);
    rmSync(suite, { recursive: true, force: true });
  });
  const source = '/*! axe v9.9.9 */window.axe = {};';
  mkdirSync(join(suite, 'node_modules/axe-core'), { recursive: true });
  writeFileSync(join(suite, 'package.json'), '{}');
  writeFileSync(join(suite, 'node_modules/axe-core/package.json'), '{"name":"axe-core","version":"9.9.9"}');
  writeFileSync(join(suite, 'node_modules/axe-core/axe.min.js'), source);
  process.chdir(suite);

  const warn = t.mock.method(console, 'warn', () => {});
  const sent: string[] = [];
  let installed = false;
  const page = {
    async evaluate(what: unknown) {
      if (typeof what === 'string') {
        sent.push(what);
        installed = true;
        return undefined;
      }
      assert.match(String(what), /axe\.run\(/);
      return installed ? { error: null, missing: false, results: { violations: [] } } : { error: null, missing: true, results: null };
    },
  };
  assert.deepEqual(await new AxeBuilder({ page }).analyze(), { violations: [] });
  installed = false;
  await new AxeBuilder({ page }).analyze();

  assert.equal(sent.length, 2);
  assert.ok(sent[0].startsWith(source));
  assert.equal(warn.mock.callCount(), 1);
  assert.match(String(warn.mock.calls[0].arguments[0]), /axe-core 9\.9\.9 .*unmodified/);
});

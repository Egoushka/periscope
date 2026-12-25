// What stands between the machine that packs and the npm token: the two real tarballs pass, a changed one does not.

import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { after, test } from 'node:test';
import { gunzipSync, gzipSync } from 'node:zlib';
import { packageDir } from './run.ts';

const root = mkdtempSync(join(tmpdir(), 'periscope-tarballs-'));
after(() => rmSync(root, { recursive: true, force: true }));
const { version } = JSON.parse(readFileSync(join(packageDir, 'package.json'), 'utf8')) as { version: string };
const mainTarball = `periscope-test-${version}.tgz`;
const platformTarball = `periscope-test-linux-x64-${version}.tgz`;

// The same steps as the `npm` job, on a copy of the package because one of them edits package.json.
const good = join(root, 'good');
mkdirSync(good);
const copy = join(root, 'ts');
cpSync(packageDir, copy, { recursive: true, filter: (from) => !/^(node_modules|dist)(\/|$)/.test(relative(packageDir, from)) });
symlinkSync(join(packageDir, 'node_modules'), join(copy, 'node_modules'));
const npm = (...args: string[]) => execFileSync('npm', args, { cwd: copy, stdio: ['ignore', 'ignore', 'inherit'] });
writeFileSync(join(root, 'runner'), 'the runner');
execFileSync(process.execPath, [join(packageDir, 'scripts/platform-package.mjs'), join(root, 'runner'), join(root, 'linux-x64'), 'linux', 'x64']);
npm('pkg', 'set', `optionalDependencies.@periscope/test-linux-x64=${version}`);
npm('pack', '--silent', '--pack-destination', good, join(root, 'linux-x64'));
npm('pack', '--silent', '--pack-destination', good);

const check = (dir: string, asked = version, out = join(mkdtempSync(join(root, 'out-')), 'publish')) => ({
  out,
  ...spawnSync(process.execPath, [join(packageDir, 'scripts/check-tarballs.mjs'), dir, asked, out], { encoding: 'utf8' }),
});
const refused = (dir: string, why: RegExp, asked?: string) => {
  const r = check(dir, asked);
  assert.equal(r.status, 1, r.stdout + r.stderr);
  assert.match(r.stderr, why);
};
const copyOfGood = () => {
  const dir = mkdtempSync(join(root, 'changed-'));
  cpSync(good, dir, { recursive: true });
  return dir;
};

/** A copy of the good directory in which `change` had its way with one unpacked tarball. */
function changed(tarball: string, change: (files: string) => void): string {
  const dir = copyOfGood();
  const files = mkdtempSync(join(root, 'files-'));
  execFileSync('tar', ['-xzf', join(good, tarball), '-C', files]);
  change(join(files, 'package'));
  const names = execFileSync('find', ['package', '-not', '-type', 'd'], { cwd: files, encoding: 'utf8' }).trim().split('\n');
  execFileSync('tar', ['--format=ustar', '-czf', join(dir, tarball), '-C', files, ...names]);
  return dir;
}
const manifest = (edit: (m: Record<string, unknown>) => void) => (files: string) => {
  const m = JSON.parse(readFileSync(join(files, 'package.json'), 'utf8')) as Record<string, unknown>;
  edit(m);
  writeFileSync(join(files, 'package.json'), JSON.stringify(m));
};

test('the packed tarballs pass, and so does one packed by another tar', () => {
  for (const dir of [good, changed(mainTarball, () => {})]) {
    const r = check(dir);
    assert.equal(r.status, 0, r.stderr);
  }
});

test('npm packs the same files from the new directories, with the manifest this commit makes', () => {
  const r = check(good);
  assert.equal(r.status, 0, r.stderr);
  for (const [dir, tarball] of [['main', mainTarball], ['linux-x64', platformTarball]] as const) {
    const again = JSON.parse(execFileSync('npm', ['pack', join(r.out, dir), '--json', '--silent', '--ignore-scripts', '--pack-destination', r.out], { cwd: root, encoding: 'utf8' }))[0];
    const list = (file: string) => execFileSync('tar', ['-tvzf', file], { encoding: 'utf8' }).trim().split('\n').map((l) => l.split(/\s+/)).map((c) => `${c[0]} ${c[5]}`).sort();
    assert.deepEqual(list(join(r.out, again.filename)), list(join(good, tarball)));
  }
  assert.notEqual(check(good, version, r.out).status, 0, 'a directory that is already there is not reused');
});

/** The tarball with `edit` applied to one entry's header, and the header's checksum made right again. */
function header(tarball: string, name: string, edit: (header: Buffer) => void): string {
  const dir = copyOfGood();
  const tar = gunzipSync(readFileSync(join(good, tarball)));
  let at = 0;
  while (tar.toString('utf8', at, at + 100).replace(/\0.*$/s, '') !== name) at += 512 + Math.ceil(parseInt(tar.toString('utf8', at + 124, at + 136), 8) / 512) * 512;
  const block = tar.subarray(at, at + 512);
  edit(block);
  block.fill(' ', 148, 156);
  block.write(`${block.reduce((n, b) => n + b, 0).toString(8).padStart(6, '0')}\0 `, 148);
  writeFileSync(join(dir, tarball), gzipSync(tar));
  return dir;
}

test('a header npm would read another way is refused', () => {
  // npm refuses a plain file with a link name, then reads the file's own body as more entries.
  for (const [tarball, name] of [[mainTarball, 'package/dist/worker.d.ts'], [platformTarball, 'package/periscope-test']] as const) {
    refused(header(tarball, name, (h) => h.write('x', 157)), /names a link/);
    refused(header(tarball, name, (h) => h.write('x', 345)), /leaves empty/);
    refused(header(tarball, name, (h) => h.write('\0x', name.length)), /unreadable name/);
  }
});

test('a manifest with anything of its own is refused', () => {
  for (const tarball of [mainTarball, platformTarball]) {
    for (const edit of [
      { publishConfig: { 'https-proxy': 'http://127.0.0.1:1', 'strict-ssl': false } },
      { name: '@periscope/other' },
      { version: '99.0.0' },
      { scripts: { postinstall: 'true' } },
    ]) refused(changed(tarball, manifest((m) => Object.assign(m, edit))), /package\.json is not the one/);
  }
});

test('files that do not belong, are missing or differ are refused', () => {
  refused(changed(mainTarball, (f) => writeFileSync(join(f, '.npmrc'), 'registry=http://127.0.0.1:1')), /\.npmrc does not belong/);
  refused(changed(mainTarball, (f) => rmSync(join(f, 'dist/worker.js'))), /dist\/worker\.js is missing/);
  refused(changed(mainTarball, (f) => appendFileSync(join(f, 'bin/periscope-test.js'), '\n')), /bin\/periscope-test\.js differs/);
  refused(changed(mainTarball, (f) => {
    rmSync(join(f, 'dist/index.js'));
    symlinkSync('worker.js', join(f, 'dist/index.js'));
  }), /not a plain file/);
});

test('a second archive behind the first is refused', () => {
  const dir = copyOfGood();
  const tar = gunzipSync(readFileSync(join(good, mainTarball)));
  writeFileSync(join(dir, mainTarball), gzipSync(Buffer.concat([tar, tar])));
  refused(dir, /something follows the last file/);
});

test('an extra file beside the tarballs, a renamed one or another version is refused', () => {
  const dir = copyOfGood();
  writeFileSync(join(dir, '.npmrc'), '');
  refused(dir, /holds something else/);
  rmSync(join(dir, '.npmrc'));
  renameSync(join(dir, mainTarball), join(dir, 'periscope-test-9.9.9.tgz'));
  refused(dir, /holds something else/);
  refused(good, /package\.json says/, '9.9.9');
});

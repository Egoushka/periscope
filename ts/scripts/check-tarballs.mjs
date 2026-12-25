// Runs where the npm token is, before npm does: the two tarballs come from a machine that ran other people's install scripts.
// A manifest can carry npm settings (`publishConfig` can name a proxy), and npm can read a crafted tarball another way than this
// file does. So npm never gets the tarballs: the files read here go to fresh directories, each with the manifest this commit makes.
// `node scripts/check-tarballs.mjs <directory with the tarballs> <version> <new directory for the packages>`
import { chmodSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { gunzipSync } from 'node:zlib';
import { platformManifest } from './platform-manifest.mjs';

const [dir, version, out] = process.argv.slice(2);
const here = (file) => fileURLToPath(new URL(`../${file}`, import.meta.url));
const fail = (why) => {
  console.error(`check-tarballs: ${why}`);
  process.exit(1);
};
if (!dir || !version || !out) fail('usage: check-tarballs.mjs <directory> <version> <new directory>');

/** The regular files of a tarball. Links, long-name records and anything else npm might read another way are refused. */
function files(tarball) {
  const tar = gunzipSync(readFileSync(join(dir, tarball)), { maxOutputLength: 512 * 1024 * 1024 });
  const text = (from, length) => tar.toString('utf8', from, from + length).replace(/\0.*$/s, '');
  const found = new Map();
  let at = 0;
  while (at + 512 <= tar.length && tar[at] !== 0) {
    const sum = tar.subarray(at, at + 512).reduce((n, byte, i) => n + (i >= 148 && i < 156 ? 32 : byte), 0);
    if (parseInt(text(at + 148, 8), 8) !== sum) fail(`${tarball}: a damaged header`);
    const name = text(at, 100);
    if (tar.subarray(at + Buffer.byteLength(name), at + 100).some((byte) => byte !== 0)) fail(`${tarball}: ${name} has an unreadable name`);
    const size = text(at + 124, 12).trim();
    if (!['0', '\0'].includes(String.fromCharCode(tar[at + 156]))) fail(`${tarball}: ${name} is not a plain file`);
    if (tar.subarray(at + 157, at + 257).some((byte) => byte !== 0)) fail(`${tarball}: ${name} names a link`);
    if (tar.subarray(at + 345, at + 512).some((byte) => byte !== 0)) fail(`${tarball}: ${name} has a header field npm pack leaves empty`);
    if (!/^[0-7]+$/.test(size)) fail(`${tarball}: ${name} has no plain size`);
    if (found.has(name)) fail(`${tarball}: ${name} is there twice`);
    const start = at + 512;
    const end = start + parseInt(size, 8);
    if (end > tar.length) fail(`${tarball}: ${name} is cut short`);
    found.set(name, tar.subarray(start, end));
    at = start + Math.ceil((end - start) / 512) * 512;
  }
  if (tar.subarray(at).some((byte) => byte !== 0)) fail(`${tarball}: something follows the last file`);
  return found;
}

function check(tarball, manifest, copies, built, to, program) {
  const found = files(tarball);
  const want = ['package.json', ...copies, ...built].map((file) => `package/${file}`);
  for (const name of found.keys()) if (!want.includes(name)) fail(`${tarball}: ${name} does not belong in it`);
  for (const name of want) if (!found.has(name)) fail(`${tarball}: ${name} is missing`);
  if (!isDeepStrictEqual(JSON.parse(found.get('package/package.json').toString('utf8')), manifest)) {
    fail(`${tarball}: its package.json is not the one this commit makes`);
  }
  for (const file of copies) {
    if (!found.get(`package/${file}`).equals(readFileSync(here(file)))) fail(`${tarball}: ${file} differs from this commit`);
  }
  for (const file of [...copies, ...built]) {
    mkdirSync(dirname(join(out, to, file)), { recursive: true });
    writeFileSync(join(out, to, file), found.get(`package/${file}`));
  }
  chmodSync(join(out, to, program), 0o755);
  writeFileSync(join(out, to, 'package.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`check-tarballs: ${tarball} holds ${found.size} files, as expected; publish ${join(out, to)}`);
}

mkdirSync(out); // fails when it exists: nothing may be in it but what is written here
const main = JSON.parse(readFileSync(here('package.json'), 'utf8'));
if (main.version !== version) fail(`asked for ${version}, but package.json says ${main.version}`);
const platform = platformManifest(main, 'linux', 'x64');
const tarballs = [`periscope-test-${version}.tgz`, `periscope-test-linux-x64-${version}.tgz`];
if (!isDeepStrictEqual(readdirSync(dir).sort(), [...tarballs].sort())) fail(`${dir} holds something else than ${tarballs.join(' and ')}`);

const dist = readdirSync(here('src')).flatMap((file) => ['.js', '.d.ts'].map((end) => `dist/${file.replace(/\.ts$/, end)}`));
check(tarballs[0], { ...main, optionalDependencies: { [platform.name]: version } }, ['LICENSE', 'README.md', 'THIRD-PARTY-NOTICES', 'bin/periscope-test.js'], dist, 'main', 'bin/periscope-test.js');
check(tarballs[1], platform, ['LICENSE'], ['THIRD-PARTY-NOTICES', 'periscope-test'], 'linux-x64', 'periscope-test');

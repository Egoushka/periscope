// Writes the npm package that carries the runner for one platform; `@periscope/test` finds it beside itself.
// `node scripts/platform-package.mjs <runner binary> <directory> [platform] [arch]`
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const [binary, out, platform = process.platform, arch = process.arch] = process.argv.slice(2);
if (!binary || !out) {
  console.error('usage: platform-package.mjs <runner binary> <directory> [platform] [arch]');
  process.exit(2);
}
const targets = {
  'linux-x64': 'x86_64-unknown-linux-gnu',
  'linux-arm64': 'aarch64-unknown-linux-gnu',
  'darwin-x64': 'x86_64-apple-darwin',
  'darwin-arm64': 'aarch64-apple-darwin',
  'win32-x64': 'x86_64-pc-windows-msvc',
};
const target = targets[`${platform}-${arch}`];
if (!target) {
  console.error(`platform-package.mjs: no Rust target for ${platform}-${arch}`);
  process.exit(2);
}
const here = (file) => fileURLToPath(new URL(`../${file}`, import.meta.url));
const main = JSON.parse(readFileSync(here('package.json'), 'utf8'));
mkdirSync(out, { recursive: true });
copyFileSync(binary, join(out, 'periscope-test'));
chmodSync(join(out, 'periscope-test'), 0o755);
copyFileSync(here('LICENSE'), join(out, 'LICENSE'));
writeFileSync(join(out, 'THIRD-PARTY-NOTICES'), `${readFileSync(here('THIRD-PARTY-NOTICES'), 'utf8')}\n${crateNotices()}`);
writeFileSync(join(out, 'package.json'), `${JSON.stringify({
  name: `${main.name}-${platform}-${arch}`,
  version: main.version,
  description: `The periscope-test runner for ${platform} ${arch}`,
  license: main.license,
  repository: main.repository,
  os: [platform],
  cpu: [arch],
  // The Linux builds link glibc.
  ...(platform === 'linux' ? { libc: ['glibc'] } : {}),
  files: ['periscope-test', 'THIRD-PARTY-NOTICES'],
}, null, 2)}\n`);

// Every crate compiled into the runner for this target, with the licence files its source carries.
function crateNotices() {
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', target, '--manifest-path', here('../crates/periscope-test/Cargo.toml')], { encoding: 'utf8', maxBuffer: 1 << 28 }));
  const packages = new Map(metadata.packages.map((p) => [p.id, p]));
  const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));
  const linked = new Set();
  const visit = (id) => {
    if (linked.has(id)) return;
    linked.add(id);
    // A null kind is a normal dependency: build scripts and tests are not in the binary.
    for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) visit(dep.pkg);
  };
  visit(metadata.packages.find((p) => p.name === 'periscope-test').id);
  const crates = [...linked]
    .filter((id) => !metadata.workspace_members.includes(id))
    .map((id) => packages.get(id))
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
  const sections = crates.map((crate) => {
    const root = dirname(crate.manifest_path);
    const texts = readdirSync(root, { withFileTypes: true })
      .filter((f) => f.isFile() && /^(licen[cs]e|copying|notice)/i.test(f.name))
      .map((f) => `--- ${f.name}\n${readFileSync(join(root, f.name), 'utf8').trim()}`);
    return [`${crate.name} ${crate.version}`, `Licence: ${crate.license ?? 'see the files below'}`, `Source: ${crate.repository ?? `https://crates.io/crates/${crate.name}`}`, ...texts].join('\n');
  });
  return `Rust crates compiled into this runner\n\n${sections.join('\n\n')}\n`;
}

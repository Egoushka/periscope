// Sums the initial JS/CSS chunks of the production build and prints `initial-bundle-bytes: N` for CI.
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

const dist = join(import.meta.dirname, '..', 'dist', 'periscope', 'browser');
const html = readFileSync(join(dist, 'index.html'), 'utf8');
const files = new Set();
for (const m of html.matchAll(/(?:src|href)="([^"]+\.(?:js|css))"/g)) files.add(m[1]);
for (const f of [...files]) {
  if (!f.endsWith('.js')) continue;
  const src = readFileSync(join(dist, f), 'utf8');
  for (const m of src.matchAll(/^(?:import|export)[^'"]*from\s*"(\.\/[^"]+\.js)"/gm)) files.add(m[1].slice(2));
}
let total = 0;
for (const f of files) total += statSync(join(dist, f)).size;
console.log(`initial-bundle-bytes: ${total}`);

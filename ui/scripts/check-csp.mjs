// Fails when the built UI depends on something the control plane's Content-Security-Policy forbids.
// The policy is read from crates/periscope/src/routes.rs (the string `security_headers` serves), so the build output
// and the served header are compared, not two copies. Issue #25: Beasties' critical-CSS inlining emitted
// `<link media="print" onload="this.media='all'">`, the inline handler was blocked, and the UI rendered unstyled.
// Usage: node scripts/check-csp.mjs [--if-built] [dist-dir]
//   --if-built  exit 0 with a note when there is no build output yet (used by `npm test`, CI builds before it).
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const args = process.argv.slice(2);
const ifBuilt = args.includes('--if-built');
const dist = resolve(args.find((a) => !a.startsWith('--')) ?? join(import.meta.dirname, '..', 'dist', 'periscope', 'browser'));
const routes = join(import.meta.dirname, '..', '..', 'crates', 'periscope', 'src', 'routes.rs');

if (!existsSync(join(dist, 'index.html'))) {
  if (ifBuilt) {
    console.log(`check:csp skipped, no build output at ${dist} (run npm run build first)`);
    process.exit(0);
  }
  console.error(`FAIL: ${dist}/index.html not found, run npm run build first`);
  process.exit(1);
}

const failures = [];
const fail = (file, msg) => failures.push(`${file}: ${msg}`);

// The served policy.
const m = readFileSync(routes, 'utf8').match(/"content-security-policy",\s*"([^"]+)"/);
if (!m) {
  console.error(`FAIL: no content-security-policy string found in ${routes}`);
  process.exit(1);
}
const policy = new Map();
for (const part of m[1].split(';')) {
  const [name, ...sources] = part.trim().split(/\s+/);
  if (name) policy.set(name.toLowerCase(), sources);
}
const sourcesFor = (directive) => policy.get(directive) ?? policy.get('default-src') ?? [];
const allows = (directive, token) => sourcesFor(directive).includes(token);

const walk = (dir) =>
  readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)]));
const files = walk(dist);
const rel = (f) => f.slice(dist.length + 1);

const isExternal = (url) => /^(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(url.trim()) && !/^data:|^blob:/i.test(url.trim());
const attr = (tag, name) => tag.match(new RegExp(`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i'))?.slice(1).find((v) => v !== undefined);

for (const file of files.filter((f) => f.endsWith('.html'))) {
  const name = rel(file);
  const html = readFileSync(file, 'utf8');

  for (const s of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
    const src = attr(`<script ${s[1]}`, 'src');
    if (src === undefined) fail(name, `inline <script> (${s[2].trim().slice(0, 40) || 'empty'}...) which script-src forbids`);
    else if (isExternal(src)) fail(name, `external script ${src}, script-src allows ${sourcesFor('script-src').join(' ')}`);
  }
  if (allows('script-src', "'unsafe-inline'")) fail('routes.rs', "script-src allows 'unsafe-inline' (via default-src or script-src)");

  // Inline event handlers (onload, onclick, ...) are inline script as far as the policy is concerned.
  for (const t of html.matchAll(/<[a-z][^>]*?\s(on[a-z]+)\s*=[^>]*>/gi)) fail(name, `inline event handler ${t[1]}= in ${t[0].slice(0, 80)}`);
  if (/\sjavascript:/i.test(html)) fail(name, 'javascript: URL');

  for (const t of html.matchAll(/<link\b[^>]*>/gi)) {
    const tag = t[0];
    const rels = (attr(tag, 'rel') ?? '').toLowerCase().split(/\s+/);
    const href = attr(tag, 'href');
    if (rels.includes('stylesheet')) {
      const media = (attr(tag, 'media') ?? 'all').toLowerCase();
      if (media === 'print' || /\sdata-beasties-media\b/i.test(tag)) fail(name, `stylesheet swapped by script (media="${media}"): ${tag}`);
    }
    if (href && isExternal(href)) fail(name, `external resource ${href} in ${tag.slice(0, 60)}`);
    if (rels.includes('stylesheet') && !allows('style-src', "'self'")) fail(name, 'style-src does not allow self');
  }

  for (const t of html.matchAll(/<(?:img|source|iframe|embed|object|video|audio|track)\b[^>]*>/gi)) {
    const src = attr(t[0], 'src') ?? attr(t[0], 'data');
    if (src && isExternal(src)) fail(name, `external resource ${src}`);
  }
  for (const t of html.matchAll(/<style\b[^>]*>([\s\S]*?)<\/style>/gi)) {
    if (!allows('style-src', "'unsafe-inline'")) fail(name, 'inline <style> but style-src has no unsafe-inline');
    for (const u of t[1].matchAll(/(?:url\(\s*|@import\s+)["']?([^"')\s]+)/gi)) if (isExternal(u[1])) fail(name, `external ${u[1]} in inline <style>`);
  }
}

// Fonts and images pulled in by CSS: Angular's font inlining downloads Google Fonts at build time; the CSS must not still point there.
for (const file of files.filter((f) => f.endsWith('.css'))) {
  const css = readFileSync(file, 'utf8');
  for (const u of css.matchAll(/(?:url\(\s*|@import\s+)["']?([^"')\s]+)/gi)) if (isExternal(u[1])) fail(rel(file), `external ${u[1]} in stylesheet`);
}

if (failures.length) {
  console.error(`check:csp FAIL, the build disagrees with the served CSP (${m[1]}):`);
  for (const f of failures) console.error(`  - ${f}`);
  process.exit(1);
}
console.log(`check:csp ok: ${files.filter((f) => f.endsWith('.html')).length} html file(s) in ${dist} agree with the CSP in routes.rs`);

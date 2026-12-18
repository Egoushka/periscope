// A fast replacement for `@axe-core/playwright` in suites that inspect `violations`, which is every
// usage across the owner's suites.
//
// Playwright's AxeBuilder re-injects the whole axe source (1.3 MB) into the page and opens a blank page for
// `runPartial`/`finishRun` on *every* `analyze()`. In a suite that looks at each tab, that is seconds per test.
// Here axe is injected once per document, configured once, and run in place with `axe.run()`. No blank page is
// opened and no second copy of the script is compiled. By default only the violations group is serialized in
// full (axe still runs every enabled rule); a caller that needs passes, incomplete or inapplicable asks for
// them with `.options({ resultTypes: [...] })`, the same option axe-core takes.

import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { gunzipSync } from 'node:zlib';

const MARKER = '__periscopeAxeInjected';

let cachedSource: string | null = null;

function requireFrom(base: string) {
  return createRequire(base);
}

function sourceFrom(req: NodeRequire): string | null {
  // The minified build is the same axe-core with a smaller script to send and compile.
  try {
    return readFileSync(req.resolve('axe-core/axe.min.js'), 'utf8');
  } catch {}
  try {
    const loaded = req('axe-core') as { source?: string };
    return typeof loaded.source === 'string' ? loaded.source : null;
  } catch {}
  return null;
}

function axeSource(custom?: string): string {
  if (custom) return custom;
  if (cachedSource) return cachedSource;
  const root = requireFrom(resolve(process.cwd(), 'package.json'));
  let source = sourceFrom(root);
  if (!source) {
    try {
      // axe-core may be nested under @axe-core/playwright instead of hoisted to the suite.
      const axePackage = root.resolve('@axe-core/playwright');
      source = sourceFrom(requireFrom(axePackage));
    } catch {}
  }
  if (!source) throw new Error('@periscope/test: axe-core is not installed in this suite');
  cachedSource = source;
  return source;
}

interface Context {
  include: string[];
  exclude: string[];
}

function normalizeContext(includes: string[], excludes: string[]): Context {
  const base: Context = { include: [], exclude: [] };
  if (excludes.length) base.exclude.push(...excludes);
  if (includes.length) base.include = includes;
  return base;
}

export class AxeBuilder {
  page: any;
  includes: string[];
  excludes: string[];
  option: any;
  axeSource: string | undefined;
  legacyMode: boolean;
  errorUrl: string;

  constructor({ page, axeSource }: { page: any; axeSource?: string }) {
    this.page = page;
    this.includes = [];
    this.excludes = [];
    this.option = {};
    this.axeSource = axeSource;
    this.legacyMode = false;
    this.errorUrl =
      'https://github.com/dequelabs/axe-core-npm/blob/develop/packages/playwright/error-handling.md';
  }

  include(selector: string) {
    this.includes.push(selector);
    return this;
  }

  exclude(selector: string) {
    this.excludes.push(selector);
    return this;
  }

  options(options: any) {
    this.option = options;
    return this;
  }

  withRules(rules: string | string[]) {
    const list = Array.isArray(rules) ? rules : [rules];
    this.option = this.option || {};
    this.option.runOnly = { type: 'rule', values: list };
    return this;
  }

  withTags(tags: string | string[]) {
    const list = Array.isArray(tags) ? tags : [tags];
    this.option = this.option || {};
    this.option.runOnly = { type: 'tag', values: list };
    return this;
  }

  disableRules(rules: string | string[]) {
    const list = Array.isArray(rules) ? rules : [rules];
    this.option = this.option || {};
    this.option.rules = {};
    for (const rule of list) this.option.rules[rule] = { enabled: false };
    return this;
  }

  setLegacyMode(legacyMode = true) {
    this.legacyMode = legacyMode;
    return this;
  }

  script() {
    return this.axeSource || axeSource();
  }

  async analyze() {
    const context = normalizeContext(this.includes, this.excludes);
    const options = { ...(this.option || {}) };
    if (!options.resultTypes) options.resultTypes = ['violations'];
    const installed = await this.page.evaluate(
      `!!(window.${MARKER} && window.axe && typeof window.axe.run === "function")`,
    );
    if (!installed) {
      await this.page.evaluate(this.script());
      await this.page.evaluate(`(function () {
        window.axe.configure({
          allowedOrigins: ["<same_origin>"],
          branding: { application: "playwright" }
        });
        window.${MARKER} = true;
      })()`);
    }
    // axe's report is mostly redundant DOM snippets for the rules that passed: 300 KB to 900 KB of JSON goes
    // across CDP and the RPC pipe per view. The requested groups are kept as axe produced them; a large report
    // is also compressed (~15x for an HTML page's JSON) so it travels as gzip bytes and is decoded here.
    const result = await this.page.evaluate(
      async (input: any) => {
        try {
          const results = await (window as any).axe.run(input.context || document, input.options || {});
          const json = JSON.stringify(results);
          if (json.length < input.compressAbove || typeof CompressionStream !== 'function') {
            return { error: null, results };
          }
          const stream = new Blob([json]).stream().pipeThrough(new CompressionStream('gzip'));
          const bytes = new Uint8Array(await new Response(stream).arrayBuffer());
          let binary = '';
          for (let i = 0; i < bytes.length; i += 0x8000) {
            binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
          }
          return { error: null, gzip: btoa(binary) };
        } catch (e: any) {
          return { error: e?.message ?? String(e), results: null };
        }
      },
      { context, options, compressAbove: 16 * 1024 },
    );
    if (result.error) {
      throw new Error(`${result.error}\n Please check out ${this.errorUrl}`);
    }
    if (result.gzip !== undefined) {
      return JSON.parse(gunzipSync(Buffer.from(result.gzip, 'base64')).toString('utf8'));
    }
    return result.results;
  }
}

export default AxeBuilder;

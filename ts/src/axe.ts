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
  cachedSource = optimizeAxeSource(source);
  if (cachedSource === source) {
    // stderr: the worker's stdout carries the runner's protocol.
    const version = /\baxe v(\d[\w.-]*)/.exec(source)?.[1] ?? 'of an unknown version';
    console.warn(
      `@periscope/test: axe-core ${version} has a build this package does not recognise; axe.run() uses it unmodified (same results, slower colour checks)`,
    );
  }
  return cachedSource;
}

// The whole of `_flattenColors` in the minified build of axe-core 4.14: name, body, Color class, blending helper.
const LATER_MIN =
  /function ([\w$]+)\(e,t\)\{((?:(?!function )[^])*?return 0===e\?new ([\w$]+)\(a,o,n,e\):\([^;{}]*\))\}(?=function ([\w$]+)\(e,t,r,n,a\)\{)/g;

// `_flattenColors` runs for every element's background stack in color-contrast. With the default
// `normal` blend mode the source channel is the blended channel, so the generic blend allocates a
// temporary Color, walks three channels through an array/forEach and sets seven private fields per
// call only to hand back the source channels. This replaces that function with the identical
// arithmetic for `normal` and falls back to the original for every other blend mode. It matches
// known axe-core builds by exact shape and leaves any other source untouched.
export function optimizeAxeSource(source: string): string {
  const minStart = 'function tg(e,t){';
  const minEnd = '}function ng(e,t,n,r,a){';
  if (source.split(minStart).length === 2) {
    const a = source.indexOf(minStart);
    const b = source.indexOf(minEnd, a);
    const original = b >= 0 ? source.slice(a, b + 1) : '';
    if (b >= 0 && original.includes('Qh.includes(r)') && source.indexOf(minEnd, b + 1) < 0) {
      const renamed = original.replace(minStart, 'function __periscopeFlattenColors(e,t){');
      const wrapper =
        'function tg(e,t){var r=2<arguments.length&&void 0!==arguments[2]?arguments[2]:"normal";' +
        'if("normal"!==r)return __periscopeFlattenColors(e,t,r);' +
        'var a=ng(e.red,e.alpha,t.red,t.alpha,255*e.r),o=ng(e.green,e.alpha,t.green,t.alpha,255*e.g),' +
        'i=ng(e.blue,e.alpha,t.blue,t.alpha,255*e.b),' +
        's=Math.min(Math.max(e.alpha+t.alpha*(1-e.alpha),0),1);' +
        'return 0===s?new O(a,o,i,s):new O(Math.round(a/s),Math.round(o/s),Math.round(i/s),s)}';
      return source.slice(0, a) + renamed + wrapper + source.slice(b + 1);
    }
  }
  // Later minified builds rename everything, so the names come from the match; the arithmetic is the same.
  const later = [...source.matchAll(LATER_MIN)].filter((m) => m[2].includes('.includes(n)?') && m[2].includes(':"normal"'));
  if (later.length === 1) {
    const [whole, name, body, color, alpha] = later[0];
    const at = later[0].index;
    const wrapper =
      `function ${name}(e,t){var r=2<arguments.length&&void 0!==arguments[2]?arguments[2]:"normal";` +
      'if("normal"!==r)return __periscopeFlattenColors(e,t,r);' +
      `var a=${alpha}(e.red,e.alpha,t.red,t.alpha,255*e.r),o=${alpha}(e.green,e.alpha,t.green,t.alpha,255*e.g),` +
      `i=${alpha}(e.blue,e.alpha,t.blue,t.alpha,255*e.b),` +
      's=Math.min(Math.max(e.alpha+t.alpha*(1-e.alpha),0),1);' +
      `return 0===s?new ${color}(a,o,i,s):new ${color}(Math.round(a/s),Math.round(o/s),Math.round(i/s),s)}`;
    const renamed = `function __periscopeFlattenColors(e,t){${body}}`;
    return source.slice(0, at) + renamed + wrapper + source.slice(at + whole.length);
  }
  const plainStart = '    function _flattenColors(sourceColor, backdrop) {';
  const plainEnd = '\n    function simpleAlphaCompositing';
  if (source.split(plainStart).length === 2) {
    const a = source.indexOf(plainStart);
    const b = source.indexOf(plainEnd, a);
    const original = b >= 0 ? source.slice(a, b) : '';
    if (b >= 0 && original.includes('blend(backdrop, sourceColor, blendMode)') && source.indexOf(plainEnd, b + 1) < 0) {
      const renamed = original.replace(
        plainStart,
        '    function __periscopeFlattenColors(sourceColor, backdrop, blendMode) {',
      ).replace(
        "      var blendMode = arguments.length > 2 && arguments[2] !== undefined ? arguments[2] : 'normal';\n",
        '',
      );
      const wrapper =
        '    function _flattenColors(sourceColor, backdrop) {\n' +
        "      var blendMode = arguments.length > 2 && arguments[2] !== undefined ? arguments[2] : 'normal';\n" +
        "      if (blendMode !== 'normal') return __periscopeFlattenColors(sourceColor, backdrop, blendMode);\n" +
        '      var r = simpleAlphaCompositing(sourceColor.red, sourceColor.alpha, backdrop.red, backdrop.alpha, 255 * sourceColor.r);\n' +
        '      var g2 = simpleAlphaCompositing(sourceColor.green, sourceColor.alpha, backdrop.green, backdrop.alpha, 255 * sourceColor.g);\n' +
        '      var b2 = simpleAlphaCompositing(sourceColor.blue, sourceColor.alpha, backdrop.blue, backdrop.alpha, 255 * sourceColor.b);\n' +
        '      var \u03b1o = clamp2(sourceColor.alpha + backdrop.alpha * (1 - sourceColor.alpha), 0, 1);\n' +
        '      if (\u03b1o === 0) return new color_default(r, g2, b2, \u03b1o);\n' +
        '      return new color_default(Math.round(r / \u03b1o), Math.round(g2 / \u03b1o), Math.round(b2 / \u03b1o), \u03b1o);\n' +
        '    }';
      return source.slice(0, a) + renamed + '\n' + wrapper + source.slice(b);
    }
  }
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
    // axe's report is mostly redundant DOM snippets for the rules that passed: 300 KB to 900 KB of JSON goes
    // across CDP and the RPC pipe per view. The requested groups are kept as axe produced them; a large report
    // is also compressed (~15x for an HTML page's JSON) so it travels as gzip bytes and is decoded here.
    const runInPage = async (input: any) => {
      try {
        const win = window as any;
        if (!win.__periscopeAxeInjected || typeof (win.axe && win.axe.run) !== 'function') {
          return { error: null, missing: true, results: null };
        }
        const results = await win.axe.run(input.context || document, input.options || {});
        const json = JSON.stringify(results);
        if (json.length < input.compressAbove || typeof CompressionStream !== 'function') {
          return { error: null, missing: false, results };
        }
        const stream = new Blob([json]).stream().pipeThrough(new CompressionStream('gzip'));
        const bytes = new Uint8Array(await new Response(stream).arrayBuffer());
        let binary = '';
        for (let i = 0; i < bytes.length; i += 0x8000) {
          binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
        }
        return { error: null, missing: false, gzip: btoa(binary) };
      } catch (e: any) {
        return { error: e?.message ?? String(e), missing: false, results: null };
      }
    };
    const input = { context, options, compressAbove: 16 * 1024 };
    let result = await this.page.evaluate(runInPage, input);
    if (result.missing) {
      await this.page.evaluate(this.installScript());
      result = await this.page.evaluate(runInPage, input);
    }
    if (result.error) {
      throw new Error(`${result.error}\n Please check out ${this.errorUrl}`);
    }
    if (result.gzip !== undefined) {
      return JSON.parse(gunzipSync(Buffer.from(result.gzip, 'base64')).toString('utf8'));
    }
    return result.results;
  }

  private installScript(): string {
    return (
      this.script() +
      `\n;(function () {
        window.axe.configure({
          allowedOrigins: ["<same_origin>"],
          branding: { application: "playwright" }
        });
        // axe parses the same computed color strings (rgb(), rgba(), transparent, ...) thousands of times
        // per run through a full color-space parser. Color is a plain value object, so remembering the
        // parsed channels for each input string keeps identical results and avoids re-parsing each time.
        var Color = window.axe && window.axe.commons && window.axe.commons.color &&
          window.axe.commons.color.Color;
        if (Color && Color.prototype && typeof Color.prototype.parseString === "function") {
          var parse = Color.prototype.parseString;
          var cache = new Map();
          Color.prototype.parseString = function (input) {
            var hit = cache.get(input);
            if (hit !== undefined) {
              this.r = hit[0];
              this.g = hit[1];
              this.b = hit[2];
              this.alpha = hit[3];
              return this;
            }
            parse.call(this, input);
            if (cache.size >= 4096) cache.clear();
            cache.set(input, [this.r, this.g, this.b, this.alpha]);
            return this;
          };
        }
        window.${MARKER} = true;
      })();`
    );
  }
}

export default AxeBuilder;

// Node resolve hooks: @playwright/test imports resolve to @periscope/test, and extensionless relative imports
// find their .ts/.js file the way the suite's bundler and TypeScript do.

import { registerHooks } from 'node:module';
import { dirname, extname, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

let installed = false;

export function installResolveHooks(indexPath: string) {
  if (installed) return;
  installed = true;
  const indexUrl = pathToFileURL(indexPath).href;
  const axeUrl = pathToFileURL(resolve(dirname(indexPath), `axe${extname(indexPath)}`)).href;
  registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === '@playwright/test' || specifier === '@periscope/test') {
        return { url: indexUrl, shortCircuit: true };
      }
      // Suites import @axe-core/playwright directly; the runner swaps in an equivalent that injects axe once
      // per document and runs it in place instead of a blank-page runPartial/finishRun round trip each time.
      if (specifier === '@axe-core/playwright') {
        return { url: axeUrl, shortCircuit: true };
      }
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        const siblings = ['.ts', '.tsx', '.mts', '.js', '.mjs', '.cjs', '.json'];
        const isFile = specifier.match(/\.[a-zA-Z0-9]+$/);
        if (!isFile) {
          for (const ext of siblings) {
            try {
              return nextResolve(specifier + ext, context);
            } catch {}
          }
          for (const idx of ['/index.ts', '/index.tsx', '/index.js']) {
            try {
              return nextResolve(specifier + idx, context);
            } catch {}
          }
        }
      }
      return nextResolve(specifier, context);
    },
  });
}

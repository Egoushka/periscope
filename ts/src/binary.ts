// The runner binary that came with the package: one package per platform, installed beside this one.

import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';

export function platformRunner(): string | undefined {
  try {
    const manifest = createRequire(import.meta.url).resolve(`@periscope/test-${process.platform}-${process.arch}/package.json`);
    return join(dirname(manifest), 'periscope-test');
  } catch {
    return undefined;
  }
}

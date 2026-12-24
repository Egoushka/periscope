// Run by test/starting.test.ts. Every process that reads this file or a spec leaves a line in FIXTURE_LOG.
import { appendFileSync } from 'node:fs';
import { defineConfig } from '@playwright/test';

const log = process.env.FIXTURE_LOG!;
appendFileSync(log, 'config\n');

export default defineConfig({
  testDir: '.',
  fullyParallel: process.env.FIXTURE_PARALLEL === '1',
  globalSetup: process.env.FIXTURE_SETUP === '1' ? () => appendFileSync(log, 'setup\n') : undefined,
});

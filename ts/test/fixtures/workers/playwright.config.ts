// Run by test/workers.test.ts, which sets the worker count, the free ports and which mistake to make, if any.
import { defineConfig } from '@playwright/test';

const url = `http://127.0.0.1:${process.env.FIXTURE_PORT}/`;

export default defineConfig({
  testDir: '.',
  timeout: 180_000,
  // Without it the tests of one file stay on one worker.
  fullyParallel: true,
  retries: 0,
  workers: Number(process.env.FIXTURE_WORKERS),
  use: { baseURL: url },
  webServer: { command: 'node server.mjs', url, timeout: 60_000 },
});

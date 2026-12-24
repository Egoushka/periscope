// Run by test/suite.test.ts, which picks the free port and the state folder.
import { defineConfig } from '@playwright/test';

const url = `http://127.0.0.1:${process.env.FIXTURE_PORT}/`;

export default defineConfig({
  testDir: '.',
  timeout: 60_000,
  retries: 1,
  workers: 2,
  use: { baseURL: url },
  projects: [
    { name: 'wide', use: { viewport: { width: 1200, height: 700 } } },
    { name: 'narrow', use: { viewport: { width: 400, height: 700 } } },
  ],
  webServer: { command: 'node server.mjs', url, timeout: 60_000 },
});

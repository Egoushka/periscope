// The UI against the real control plane and a real browser. Run from the repo root, after the builds in docs/test/library.md:
//   target/debug/periscope-test run --config ui/e2e/periscope.config.ts
import { randomBytes } from 'node:crypto';
import { createServer, type AddressInfo } from 'node:net';
import { defineConfig } from '@periscope/test';

async function freePort() {
  const server = createServer();
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  const { port } = server.address() as AddressInfo;
  await new Promise((done) => server.close(done));
  return port;
}

// What the config sets reaches the stack and every test.
process.env['E2E_UI_PORT'] ??= String(await freePort());
process.env['E2E_SITE_PORT'] ??= String(await freePort());
process.env['E2E_OWNER_TOKEN'] ??= randomBytes(24).toString('hex');

const url = `http://127.0.0.1:${process.env['E2E_UI_PORT']}`;

export default defineConfig({
  testDir: '.',
  timeout: 120_000,
  retries: 0,
  // One control plane and one browser behind it: the empty session list must stay empty while it is read.
  workers: 1,
  use: { baseURL: url },
  webServer: { command: 'node stack.ts', url: `${url}/healthz`, timeout: 120_000 },
});

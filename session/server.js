'use strict';
// Runs as the neko user under supervisord. Waits for Neko's X display, then serves one headed browser on it.
const { execFile } = require('node:child_process');
const playwright = require('playwright');

const engine = process.env.ENGINE || 'chromium';
const display = process.env.DISPLAY || ':99.0';
const port = Number(process.env.PW_PORT || 3000);

if (!['chromium', 'firefox', 'webkit'].includes(engine)) {
  console.error(`unsupported ENGINE "${engine}"`);
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const displayUp = () =>
  new Promise((resolve) =>
    execFile('xdotool', ['getdisplaygeometry'], { env: { ...process.env, DISPLAY: display } }, (err) => resolve(!err)));

(async () => {
  while (!(await displayUp())) await sleep(250);
  const server = await playwright[engine].launchServer({
    headless: false,
    host: '0.0.0.0', // the default is loopback only; access control is the docker network (no auth in the protocol)
    port,
    wsPath: 'pw',
    env: { ...process.env, DISPLAY: display },
  });
  console.log(`playwright ${engine} server on ${server.wsEndpoint()} display ${display}`);
  server.on('close', () => process.exit(1));
  for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => server.close().finally(() => process.exit(0)));
})().catch((e) => {
  console.error(e);
  process.exit(1);
});

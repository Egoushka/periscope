// What the UI needs behind it: the control plane, the Chromium it drives, and a small site for the sessions to visit.
// Everything ends with this process.
import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from '../../ts/src/index.ts';

const root = fileURLToPath(new URL('../..', import.meta.url));
const wwwroot = join(root, 'ui/dist/periscope/browser');
const server = process.env['PERISCOPE_BIN'] ?? join(root, 'target/debug/periscope');
if (!existsSync(join(wwwroot, 'index.html'))) throw new Error(`no UI build at ${wwwroot}: npm run build in ui/`);
if (!existsSync(server)) throw new Error(`no control plane at ${server}: cargo build -p periscope, or set PERISCOPE_BIN`);

const scratch = mkdtempSync(join(tmpdir(), 'periscope-ui-e2e-'));
const children: ChildProcess[] = [];
let stopping = false;

async function stop(code: number) {
  if (stopping) return;
  stopping = true;
  // The control plane first: it closes its sessions in the browser.
  for (const child of children.reverse()) {
    if (child.exitCode !== null || child.signalCode !== null) continue;
    const ended = new Promise((done) => child.once('exit', done));
    const force = setTimeout(() => child.kill('SIGKILL'), 5_000);
    child.kill('SIGTERM');
    await ended;
    clearTimeout(force);
  }
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5 });
  process.exit(code);
}
process.on('SIGTERM', () => void stop(0));
process.on('SIGINT', () => void stop(0));

function start(command: string, args: string[], env: NodeJS.ProcessEnv = {}) {
  const child = spawn(command, args, { env: { ...process.env, ...env }, stdio: ['ignore', 2, 2] });
  child.on('error', (e) => (console.error(`cannot start ${command}: ${e.message}`), void stop(1)));
  child.on('exit', (code, signal) => {
    if (!stopping) console.error(`${command} ended early (${code ?? signal})`);
    void stop(1);
  });
  children.push(child);
}

// One button over the whole page, so a click anywhere in the live view presses it.
let presses = 0;
const site = `127.0.0.1:${process.env['E2E_SITE_PORT']}`;
createServer((req, res) => {
  if (req.url === '/presses') return void res.end(String(presses));
  if (req.url === '/press') return void res.end(String(++presses));
  res.writeHead(200, { 'content-type': 'text/html' }).end(`<!doctype html><title>Press</title>
<style>body { margin: 0 } button { position: fixed; inset: 0; width: 100%; border: 0; background: rgb(0, 128, 64) }</style>
<button onclick="fetch('/press').then((r) => r.text()).then((n) => (this.textContent = 'Pressed ' + n))">Press me</button>`);
}).listen(Number(process.env['E2E_SITE_PORT']), '127.0.0.1');

const profile = join(scratch, 'browser');
start(chromium.executablePath(), [
  '--headless=new',
  '--no-sandbox',
  '--disable-gpu',
  '--disable-dev-shm-usage',
  '--no-first-run',
  '--remote-debugging-port=0',
  `--user-data-dir=${profile}`,
  'about:blank',
]);
const portFile = join(profile, 'DevToolsActivePort');
for (const until = Date.now() + 60_000; !existsSync(portFile) && Date.now() < until; ) await new Promise((r) => setTimeout(r, 100));
const [port, path] = readFileSync(portFile, 'utf8').split('\n');
// The WebSocket address, not http://: Chromium keeps the /json/version connection open and the driver waits for its end.
const engine = `ws://127.0.0.1:${port}${path}`;

start(server, [], {
  PERISCOPE_LISTEN: `127.0.0.1:${process.env['E2E_UI_PORT']}`,
  PERISCOPE_DATA_DIR: join(scratch, 'data'),
  PERISCOPE_WWWROOT: wwwroot,
  PERISCOPE_OWNER_TOKEN: process.env['E2E_OWNER_TOKEN'],
  PERISCOPE_ENGINE_CHROMIUM: engine,
  PERISCOPE_ALLOW_PRIVATE_HOSTS: site,
  PERISCOPE_ALLOW_HTTP: '1',
  RUST_LOG: process.env['RUST_LOG'] ?? 'warn',
});

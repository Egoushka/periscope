// One origin for every worker, so nothing but the browser context keeps their storage apart.
import { createServer } from 'node:http';

const workers = Number(process.env.FIXTURE_WORKERS);
const MEET_MS = 120_000;

/** Tests waiting to meet. A group goes on once one test per worker is here, so all of them run at the same moment. */
let waiting = [];
/** Set once a test cannot come, so that the others do not wait for it. */
let broken = false;

function meet(index, res) {
  if (broken) return res.writeHead(503).end('another test could not come');
  const entry = { index, answer: (code, text) => (clearTimeout(entry.timer), res.writeHead(code).end(text)) };
  entry.timer = setTimeout(() => {
    waiting = waiting.filter((w) => w !== entry);
    entry.answer(504, `only ${waiting.length + 1} of ${workers} workers met within ${MEET_MS} ms`);
  }, MEET_MS);
  waiting.push(entry);
  if (waiting.length < workers) return;
  const group = waiting;
  waiting = [];
  const indexes = group.map((w) => w.index).sort((a, b) => a - b);
  for (const w of group) w.answer(200, JSON.stringify(indexes));
}

const SERVICE_WORKER = `
const own = new URL(location.href).searchParams.get('own');
addEventListener('install', () => skipWaiting());
addEventListener('activate', (e) => e.waitUntil(clients.claim()));
addEventListener('fetch', (e) => {
  if (new URL(e.request.url).pathname === '/who') e.respondWith(new Response(own));
});
`;

createServer((req, res) => {
  const url = new URL(req.url, 'http://fixture');
  if (url.pathname === '/meet') return meet(Number(url.searchParams.get('index')), res);
  if (url.pathname === '/absent') {
    broken = true;
    for (const w of waiting.splice(0)) w.answer(503, 'another test could not come');
    return res.end();
  }
  if (url.pathname === '/sw.js') return res.writeHead(200, { 'content-type': 'text/javascript' }).end(SERVICE_WORKER);
  if (url.pathname === '/who') return res.writeHead(200, { 'cache-control': 'no-store' }).end('server');
  if (url.pathname === '/cookie') return res.writeHead(200, { 'cache-control': 'no-store' }).end(req.headers.cookie ?? '');
  res.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>workers</title><h1>workers</h1>');
}).listen(Number(process.env.FIXTURE_PORT), '127.0.0.1');

import { createServer } from 'node:http';

const page = `<!doctype html><html lang="en"><title>fixture</title>
<style>
  body { background: #fff; font: 16px sans-serif }
  .faint { color: #bbb }
  .veil { background: rgba(0, 0, 0, .5); color: rgba(255, 255, 255, .6) }
  .blend { background: #9ab; color: #789; mix-blend-mode: multiply }
</style>
<main>
  <h1>Fixture</h1>
  <button onclick="this.textContent = 'Saved'">Save</button>
  <p class="faint">Too faint</p>
  <div class="veil"><p>Half <span class="faint">seen</span></p></div>
  <p class="blend">Blended</p>
  <img src="data:,">
</main></html>`;

createServer((_req, res) => {
  res.setHeader('content-type', 'text/html');
  res.end(page);
}).listen(Number(process.env.FIXTURE_PORT), '127.0.0.1');

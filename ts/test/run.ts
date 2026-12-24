// Starts the runner under test and watches every process it creates.

import { spawn } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { createServer, type AddressInfo } from 'node:net';
import { fileURLToPath } from 'node:url';

export const packageDir = fileURLToPath(new URL('..', import.meta.url));
export const fixture = (name: string) => fileURLToPath(new URL(`fixtures/${name}`, import.meta.url));

export const runner = process.env.PERISCOPE_TEST_BIN ?? fileURLToPath(new URL('../../target/debug/periscope-test', import.meta.url));
if (!existsSync(runner)) throw new Error(`no runner at ${runner}: cargo build -p periscope-test, or set PERISCOPE_TEST_BIN`);

interface Proc {
  pid: number;
  parent: number;
  /** Start time: with the pid it names one process, even after the pid is reused. */
  started: string;
  command: string;
}

function processes(): Proc[] {
  const out: Proc[] = [];
  for (const name of readdirSync('/proc')) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const stat = readFileSync(`/proc/${name}/stat`, 'utf8');
      const end = stat.lastIndexOf(')');
      const rest = stat.slice(end + 2).split(' ');
      // A zombie has ended; only its parent has not collected it yet.
      if (rest[0] === 'Z') continue;
      out.push({ pid: Number(name), parent: Number(rest[1]), started: rest[19], command: stat.slice(stat.indexOf('(') + 1, end) });
    } catch {
      // it ended while we looked
    }
  }
  return out;
}

export interface Run {
  code: number | null;
  stdout: string;
  stderr: string;
  /** Commands of the processes seen under the runner. */
  seen: Set<string>;
  /** Those still alive after the runner ended. Empty when it cleaned up. */
  left: string[];
}

/** `periscope-test run ARGS` in `cwd`. Linux only: it reads /proc. */
export async function run(cwd: string, args: string[] = [], env: Record<string, string | undefined> = {}): Promise<Run> {
  const child = spawn(runner, ['run', ...args], { cwd, env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
  const known = new Map<string, Proc>();
  const key = (p: Proc) => `${p.pid}:${p.started}`;
  const look = () => {
    const all = processes();
    const family = new Set([child.pid!, ...[...known.values()].map((p) => p.pid)]);
    for (let grew = true; grew; ) {
      grew = false;
      for (const p of all) {
        if (family.has(p.parent) && !known.has(key(p))) {
          known.set(key(p), p);
          family.add(p.pid);
          grew = true;
        }
      }
    }
  };
  const watch = setInterval(look, 100);
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', (d) => (stdout += d));
  child.stderr.setEncoding('utf8').on('data', (d) => (stderr += d));
  const code = await new Promise<number | null>((done, fail) => {
    child.on('error', fail);
    child.on('close', done);
  });
  clearInterval(watch);
  const alive = () => processes().filter((p) => known.has(key(p)));
  // A killed process takes a moment to leave the table on a busy machine.
  const until = Date.now() + 15_000;
  while (alive().length && Date.now() < until) await new Promise((r) => setTimeout(r, 100));
  return { code, stdout, stderr, seen: new Set([...known.values()].map((p) => p.command)), left: alive().map((p) => `${p.pid} ${p.command}`) };
}

export async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  const { port } = server.address() as AddressInfo;
  await new Promise((done) => server.close(done));
  return port;
}

/** The first of `count` free ports in a row. */
export async function freePorts(count: number): Promise<number> {
  for (let tries = 0; tries < 50; tries++) {
    const first = await freePort();
    if (first + count > 65_536) continue;
    const servers = Array.from({ length: count }, () => createServer());
    const taken = await Promise.allSettled(
      servers.map((s, i) => new Promise<void>((done, fail) => s.once('error', fail).listen(first + i, '127.0.0.1', done))),
    );
    await Promise.all(servers.filter((s) => s.listening).map((s) => new Promise((done) => s.close(done))));
    if (taken.every((t) => t.status === 'fulfilled')) return first;
  }
  throw new Error(`no ${count} free ports in a row`);
}

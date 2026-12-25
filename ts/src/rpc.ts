// JSON-line RPC over stdio to `periscope-test serve`, with server-pushed page events.

import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { resolve } from 'node:path';
import { platformRunner } from './binary.ts';
import { PeriscopeError } from './state.ts';

function findBinary(): string {
  if (process.env.PERISCOPE_TEST_BIN) return process.env.PERISCOPE_TEST_BIN;
  const installed = platformRunner();
  if (installed) return installed;
  const local = resolve(process.cwd(), 'periscope-test');
  if (existsSync(local)) return local;
  return 'periscope-test';
}

export class RpcClient {
  private child: ChildProcess;
  private buffer = '';
  private nextId = 1;
  private pending = new Map<number, { resolve: (v: any) => void; reject: (e: any) => void }>();
  private listeners = new Set<(msg: any) => void>();
  private closed = false;
  private gate?: Promise<void>;

  constructor() {
    const bin = findBinary();
    this.child = spawn(bin, ['serve'], {
      stdio: ['pipe', 'pipe', 'pipe'],
      env: process.env,
    });
    this.child.stdout!.setEncoding('utf8');
    this.child.stdout!.on('data', (chunk: string) => this.onData(chunk));
    this.child.stderr!.setEncoding('utf8');
    this.child.stderr!.on('data', (chunk: string) => {
      if (process.env.PERISCOPE_DEBUG_RPC) process.stderr.write(chunk);
    });
    this.child.on('exit', (code, signal) => {
      this.closed = true;
      const e = new PeriscopeError('closed', `periscope-test serve exited (${code ?? signal})`);
      for (const p of this.pending.values()) p.reject(e);
      this.pending.clear();
    });
    this.child.on('error', (err) => {
      this.closed = true;
      const e = new PeriscopeError('browser', `cannot start ${bin}: ${err.message}`);
      for (const p of this.pending.values()) p.reject(e);
      this.pending.clear();
    });
  }

  private onData(chunk: string) {
    this.buffer += chunk;
    for (;;) {
      const i = this.buffer.indexOf('\n');
      if (i < 0) break;
      const line = this.buffer.slice(0, i).trim();
      this.buffer = this.buffer.slice(i + 1);
      if (!line) continue;
      let msg: any;
      try {
        msg = JSON.parse(line);
      } catch {
        continue;
      }
      if (msg && Object.prototype.hasOwnProperty.call(msg, 'id') && (msg.result !== undefined || msg.error !== undefined)) {
        if (process.env.PERISCOPE_TRACE) process.stderr.write(`[rpc ${process.pid}] <- ${msg.id} ${msg.error ? 'ERR ' + JSON.stringify(msg.error) : 'ok'}\n`);
        const p = this.pending.get(msg.id);
        if (!p) continue;
        this.pending.delete(msg.id);
        if (msg.error) p.reject(new PeriscopeError(msg.error.kind ?? 'invalid', msg.error.message ?? 'error'));
        else p.resolve(msg.result ?? {});
      } else if (msg && msg.event) {
        for (const fn of this.listeners) {
          try {
            fn(msg);
          } catch {
            // a listener failure must not stop the event stream
          }
        }
      }
    }
  }

  onEvent(fn: (msg: any) => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  /** A call that ends before any later call is sent: what it turns on must see what those calls cause. */
  first(method: string, params: Record<string, any> = {}): Promise<any> {
    const done = this.call(method, params);
    const gate = done.then(() => {}, () => {}).then(() => {
      if (this.gate === gate) this.gate = undefined;
    });
    this.gate = gate;
    return done;
  }

  call(method: string, params: Record<string, any> = {}): Promise<any> {
    // The page may be stopped until its route or dialog is answered or it is resumed, so those never wait.
    if (this.gate && !['page.routeAnswer', 'page.resume', 'page.handleDialog'].includes(method)) return this.gate.then(() => this.send(method, params));
    return this.send(method, params);
  }

  private send(method: string, params: Record<string, any>): Promise<any> {
    if (process.env.PERISCOPE_TRACE) process.stderr.write(`[rpc ${process.pid}] -> ${method} ${JSON.stringify(params).slice(0, 300)}\n`);
    if (this.closed) return Promise.reject(new PeriscopeError('closed', 'runner connection closed'));
    const id = this.nextId++;
    return new Promise((resolvePromise, reject) => {
      this.pending.set(id, { resolve: resolvePromise, reject });
      try {
        this.child.stdin!.write(`${JSON.stringify({ id, method, params })}\n`);
      } catch (e: any) {
        this.pending.delete(id);
        reject(new PeriscopeError('closed', `write failed: ${e.message}`));
      }
    });
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    try {
      this.child.stdin!.end();
    } catch {}
    await new Promise<void>((resolvePromise) => {
      const timer = setTimeout(() => {
        try {
          this.child.kill('SIGKILL');
        } catch {}
        resolvePromise();
      }, 2000);
      this.child.once('exit', () => {
        clearTimeout(timer);
        resolvePromise();
      });
    });
  }
}

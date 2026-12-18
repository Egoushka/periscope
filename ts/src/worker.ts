// One Node worker: loads the spec files, reports their tests, runs one at a time in a fresh browser context
// through a per-worker `periscope-test serve` process, and reports results as JSON lines.

import { readFileSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createInterface } from 'node:readline';
import { installResolveHooks } from './hooks.ts';
import { RpcClient } from './rpc.ts';
import { state, SkipSignal } from './state.ts';
import {
  Page,
  APIRequestContext,
  effectiveAfterEach,
  effectiveBeforeEach,
  registry,
  resetRegistry,
  setCurrentFile,
  testConfigFor,
} from './api.ts';

const here = dirname(fileURLToPath(import.meta.url));
installResolveHooks(resolve(here, 'index.ts'));

function emit(msg: any) {
  process.stdout.write(`${JSON.stringify(msg)}\n`);
}

function errorText(e: any): string {
  if (!e) return 'unknown error';
  if (e.stack) return String(e.stack);
  return String(e.message ?? e);
}

async function configMode(configPath: string) {
  try {
    const mod = await import(pathToFileURL(resolve(configPath)).href);
    process.stdout.write(`${JSON.stringify(mod.default ?? mod)}\n`);
    process.exit(0);
  } catch (e: any) {
    process.stderr.write(`config load failed: ${errorText(e)}\n`);
    process.exit(1);
  }
}

interface WorkerConfig {
  timeout?: number;
  expect?: { timeout?: number };
  use?: any;
  [key: string]: any;
}

function timeoutsFor(cfg: WorkerConfig) {
  const timeout = cfg.timeout ?? 30000;
  return {
    launchMs: 60000,
    navigationMs: cfg.use?.navigationTimeout ?? timeout,
    actionMs: cfg.use?.actionTimeout ?? Math.max(timeout, 30000),
    expectMs: cfg.expect?.timeout ?? 5000,
  };
}

// Which Playwright fixtures a test or hook asks for. Parsing the parameter destructuring lets a
// `{ request }` test skip starting Chromium entirely.
function fixtureUse(fn: Function): { page: boolean; context: boolean; request: boolean } {
  const src = Function.prototype.toString.call(fn);
  const match = src.match(/^\s*(?:async\s+)?(?:function\b[^(]*)?\(([\s\S]*?)\)/);
  const params = match?.[1] ?? '';
  const names = new Set<string>();
  const brace = params.match(/\{([\s\S]*?)\}/);
  if (brace) {
    for (const part of brace[1].split(',')) {
      const raw = part.trim();
      if (!raw) continue;
      const name = raw.split(/[:=]/)[0].trim().replace(/^\.\.\./, '');
      if (name) names.add(name);
    }
  } else {
    for (const n of ['page', 'context', 'request']) {
      if (new RegExp(`\\b${n}\\b`).test(params)) names.add(n);
    }
  }
  return { page: names.has('page'), context: names.has('context'), request: names.has('request') };
}

function fixtureNeeds(test: any, cfg: WorkerConfig): { browser: boolean; request: boolean } {
  const uses = [
    test.fn,
    ...effectiveBeforeEach(test),
    ...effectiveAfterEach(test),
  ].map((fn) => fixtureUse(fn));
  const browser = uses.some((u) => u.page || u.context);
  const request = uses.some((u) => u.request);
  return { browser, request };
}

function traceEnabled(setting: any): boolean {
  if (setting === true) return true;
  const s = String(setting ?? '').toLowerCase();
  return s === 'on' || s === 'all' || s === 'retain-on-failure' || s === 'on-first-retry';
}

function traceRetained(setting: any, status: string, attempt = 0): boolean {
  if (!traceEnabled(setting)) return false;
  const s = String(setting ?? '').toLowerCase();
  if (s === 'retain-on-failure') return status === 'failed';
  if (s === 'on-first-retry') return attempt > 0;
  return true;
}

function tracePath(outDir: string, test: any): string {
  const file = String(test.file ?? 'test').replace(/[^a-zA-Z0-9._-]+/g, '_');
  return resolve(outDir, `${file}-${test.index ?? 0}`, 'trace.jsonl');
}

async function runWorker(cfg: WorkerConfig, specFiles: string[], workerId: string) {
  const cwd = process.cwd();
  resetRegistry();
  for (const file of specFiles) {
    setCurrentFile(file.startsWith(cwd) ? file.slice(cwd.length + 1).replace(/^\/+/, '') : file);
    await import(pathToFileURL(file).href);
  }

  let rpc: RpcClient | null = null;
  let launched = false;

  async function ensureRpc() {
    if (!rpc) {
      rpc = new RpcClient();
      state.rpc = rpc;
    }
    return rpc;
  }

  async function ensureBrowser() {
    const client = await ensureRpc();
    if (!launched) {
      const params: any = { timeouts: timeoutsFor(cfg) };
      if (cfg.use?.testIdAttribute) params.testIdAttribute = cfg.use.testIdAttribute;
      await client.call('browser.launch', params);
      launched = true;
      state.testIdAttribute = cfg.use?.testIdAttribute;
    }
    return client;
  }

  async function listTests() {
    return registry.tests.map((t) => ({
      id: t.id,
      file: t.file,
      index: t.index,
      title: t.title,
      titlePath: t.titlePath.filter((x) => x !== '__skip__'),
      skipped: t.titlePath.includes('__skip__'),
    }));
  }

  async function runOne(testId: string, projectUse: any = {}) {
    const test = registry.tests.find((t) => t.id === testId);
    if (!test) {
      emit({ type: 'result', test: testId, status: 'failed', error: `unknown test ${testId}`, durationMs: 0 });
      return;
    }
    const started = Date.now();
    const rpcClient = await ensureRpc();
    const testCfg = testConfigFor(test, { ...(cfg.use ?? {}), ...projectUse });
    const baseTimeout = cfg.timeout ?? 30000;
    state.baseURL = testCfg.baseURL;
    state.defaultTimeoutMs = baseTimeout;
    state.expectTimeoutMs = cfg.expect?.timeout ?? 5000;
    state.actionTimeoutMs = testCfg.actionTimeout ?? Math.max(baseTimeout, 30000);
    const needed = fixtureNeeds(test, cfg);

    let contextId: string | null = null;
    let page: Page | null = null;
    let apiRequest: APIRequestContext | null = null;
    let timedOut = false;
    let timeoutMs = baseTimeout;
    let timer: any = null;
    let rejectTimeout: (e: any) => void = () => {};
    const timeoutPromise = new Promise<never>((_, reject) => {
      rejectTimeout = reject;
    });
    timeoutPromise.catch(() => {});
    const arm = () => {
      if (timer) clearTimeout(timer);
      const elapsed = Date.now() - started;
      const remain = Math.max(1, timeoutMs - elapsed);
      timer = setTimeout(() => {
        timedOut = true;
        rejectTimeout(new Error(`Test timeout of ${timeoutMs}ms exceeded.`));
      }, remain);
    };

    const cur = { id: test.id, title: test.title, slow: false, onSlow: () => { timeoutMs = baseTimeout * 3; arm(); } };
    state.currentTest = cur;
    arm();

    let status: 'passed' | 'failed' | 'skipped' = 'passed';
    let error: string | undefined;
    let skipMessage: string | undefined;
    const traceEvents: any[] = [];
    state.traceSink = (event: any) => {
      traceEvents.push(event);
    };

    try {
      if (needed.browser) {
        await ensureBrowser();
        const cr = await rpcClient.call('context.new', {});
        contextId = cr.context;
        const pr = await rpcClient.call('page.new', { context: contextId });
        page = await Page._create(rpcClient, pr.page, contextId);

        const viewport = testCfg.viewport === undefined ? { width: 1280, height: 720 } : testCfg.viewport;
        if (viewport) await page.setViewportSize(viewport);
        await page._setColorScheme(testCfg.colorScheme ?? 'light');
      }
      if (needed.request) {
        apiRequest = new APIRequestContext(rpcClient, {
          contextId: contextId ?? undefined,
          baseURL: testCfg.baseURL,
        });
      }

      const fixture: any = {};
      if (page) {
        fixture.page = page;
        fixture.context = page.context();
      }
      if (apiRequest) fixture.request = apiRequest;
      const body = (async () => {
        for (const hook of effectiveBeforeEach(test)) await hook(fixture);
        await test.fn(fixture);
        for (const hook of effectiveAfterEach(test)) await hook(fixture);
      })();
      type Outcome = { ok: true } | { ok: false; error: any };
      const bodyOutcome: Promise<Outcome> = body.then(
        () => ({ ok: true as const }),
        (e: any) => ({ ok: false as const, error: e }),
      );
      const raced = await Promise.race<Outcome | { ok: false; error: any; timeout: true }>([
        bodyOutcome,
        timeoutPromise.then(() => ({ ok: false as const, error: new Error(`Test timeout of ${timeoutMs}ms exceeded.`), timeout: true as const })),
      ]);
      if (!raced.ok) {
        const e: any = raced.error;
        if (e instanceof SkipSignal) {
          status = 'skipped';
          skipMessage = e.message;
        } else {
          status = 'failed';
          error = errorText(e);
        }
      }
    } catch (e: any) {
      if (e instanceof SkipSignal) {
        status = 'skipped';
        skipMessage = e.message;
      } else {
        status = 'failed';
        error = errorText(e);
      }
    } finally {
      if (timer) clearTimeout(timer);
      state.currentTest = null;
      state.traceSink = undefined;
      if (apiRequest) {
        const disposing = apiRequest.dispose().catch(() => {});
        await Promise.race([disposing, new Promise((r) => setTimeout(r, 1500))]);
      }
      if (contextId && rpcClient) {
        const closing = rpcClient.call('context.close', { context: contextId }).catch(() => {});
        await Promise.race([closing, new Promise((r) => setTimeout(r, timedOut ? 1500 : 5000))]);
      }
      if (page) {
        try {
          (page as any)._rpcClient && (await Promise.resolve());
        } catch {}
      }
    }

    const traceSetting = (testCfg as any).trace ?? (cfg as any).trace;
    let traceFile: string | undefined;
    if (traceEvents.length > 0 && traceRetained(traceSetting, status, 0)) {
      const outDir = (testCfg as any).outputDir ?? (cfg as any).outputDir ?? 'test-results';
      traceFile = tracePath(outDir, test);
      try {
        await mkdir(dirname(traceFile), { recursive: true });
        await writeFile(traceFile, `${traceEvents.map((e) => JSON.stringify(e)).join('\n')}\n`);
      } catch {
        traceFile = undefined;
      }
    }

    emit({
      type: 'result',
      test: test.id,
      status,
      durationMs: Date.now() - started,
      error,
      skipMessage,
      ...(traceEvents.length ? { trace: traceEvents } : {}),
      ...(traceFile ? { traceFile } : {}),
    });
  }

  let chain: Promise<void> = Promise.resolve();
  const rl = createInterface({ input: process.stdin });
  rl.on('line', (line) => {
    const text = line.trim();
    if (!text) return;
    let cmd: any;
    try {
      cmd = JSON.parse(text);
    } catch {
      return;
    }
    chain = chain.then(async () => {
      try {
        if (cmd.cmd === 'list') {
          emit({ type: 'tests', tests: await listTests() });
        } else if (cmd.cmd === 'run') {
          await runOne(cmd.test, cmd.use ?? {});
        } else if (cmd.cmd === 'exit') {
          if (rpc && launched) {
            await Promise.race([rpc.call('browser.close', {}).catch(() => {}), new Promise((r) => setTimeout(r, 3000))]);
          }
          if (rpc) await rpc.close();
          process.exit(0);
        }
      } catch (e: any) {
        if (cmd.cmd === 'run') {
          emit({ type: 'result', test: cmd.test, status: 'failed', error: errorText(e), durationMs: 0 });
        } else {
          emit({ type: 'fatal', error: errorText(e) });
        }
      }
    });
  });
  rl.on('close', () => {
    if (rpc && launched) void rpc.call('browser.close', {}).finally(() => rpc?.close());
    else if (rpc) void rpc.close();
    process.exit(0);
  });

  emit({ type: 'ready', worker: workerId, tests: registry.tests.length });
}

const argv = process.argv.slice(2);
if (argv[0] === 'config') {
  void configMode(argv[1]);
} else {
  const cfg: WorkerConfig = JSON.parse(process.env.PERISCOPE_CONFIG ?? '{}');
  const specs: string[] = JSON.parse(process.env.PERISCOPE_SPECS ?? '[]');
  const workerId = process.env.PERISCOPE_WORKER_ID ?? '1';
  runWorker(cfg, specs, workerId).catch((e: any) => {
    emit({ type: 'fatal', error: errorText(e) });
    process.exit(1);
  });
}

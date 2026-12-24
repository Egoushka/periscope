// One Node worker: loads the spec files, reports their tests, runs one at a time in a fresh browser context
// through a per-worker `periscope-test serve` process, and reports results as JSON lines.

import { readFileSync } from 'node:fs';
import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createInterface } from 'node:readline';
import { installResolveHooks } from './hooks.ts';
import { RpcClient } from './rpc.ts';
import { state, SkipSignal } from './state.ts';
import {
  Browser,
  Context,
  Page,
  APIRequestContext,
  effectiveAfterAll,
  effectiveAfterEach,
  effectiveBeforeAll,
  effectiveBeforeEach,
  expectedFailures,
  suiteTimeout,
  onlyMarks,
  registry,
  resetRegistry,
  setCurrentFile,
  testConfigFor,
} from './api.ts';

const here = dirname(fileURLToPath(import.meta.url));
// `.ts` in the repository, `.js` in the built package.
installResolveHooks(resolve(here, `index${extname(fileURLToPath(import.meta.url))}`));

function emit(msg: any) {
  process.stdout.write(`${JSON.stringify(msg)}\n`);
}

function errorText(e: any): string {
  if (!e) return 'unknown error';
  if (e.stack) return String(e.stack);
  return String(e.message ?? e);
}

// RegExp survives JSON.stringify only as this marker, so the runner can honor testIgnore/testMatch.
function configReplacer(_key: string, value: any) {
  if (value instanceof RegExp) return { __periscopeRegex: value.source, flags: value.flags };
  return value;
}

async function configMode(configPath: string) {
  try {
    const beforeEnv: Record<string, string | undefined> = { ...process.env };
    const mod = await import(pathToFileURL(resolve(configPath)).href);
    const cfg = mod.default ?? mod;
    const envDiff: Record<string, string> = {};
    for (const [k, v] of Object.entries(process.env)) {
      if (v !== undefined && beforeEnv[k] !== v) envDiff[k] = v;
    }
    const payload = cfg && typeof cfg === 'object' && !Array.isArray(cfg) ? { ...cfg, __periscopeEnv: envDiff, __periscopeGlobalSetup: !!cfg.globalSetup } : cfg;
    process.stdout.write(`${JSON.stringify(payload, configReplacer)}\n`);
    process.exit(0);
  } catch (e: any) {
    process.stderr.write(`config load failed: ${errorText(e)}\n`);
    process.exit(1);
  }
}

// Runs the config's globalSetup and keeps the process alive so a returned teardown runs before exit.
async function globalSetupMode(configPath: string, workersArg: string) {
  try {
    const mod = await import(pathToFileURL(resolve(configPath)).href);
    const config = mod.default ?? mod;
    let teardown: any;
    const setup = config?.globalSetup;
    if (setup) {
      const fn = typeof setup === 'string'
        ? (await import(pathToFileURL(resolve(dirname(configPath), setup)).href)).default
        : setup;
      if (typeof fn === 'function') {
        const workers = Number(workersArg) || Number(config?.workers) || 1;
        teardown = await fn({ ...config, workers });
      }
    }
    process.stdout.write(`${JSON.stringify({ type: 'ready' })}\n`);
    const rl = createInterface({ input: process.stdin });
    const finish = async () => {
      try {
        if (typeof teardown === 'function') await teardown();
      } catch (e: any) {
        process.stderr.write(`global teardown failed: ${errorText(e)}\n`);
      }
      process.exit(0);
    };
    rl.on('line', (line) => {
      if (line.trim() === 'teardown') void finish();
    });
    rl.on('close', () => { void finish(); });
  } catch (e: any) {
    process.stdout.write(`${JSON.stringify({ type: 'fatal', error: errorText(e) })}\n`);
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
function fixtureUse(fn: Function): { page: boolean; context: boolean; browser: boolean; request: boolean; baseURL: boolean } {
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
    for (const n of ['page', 'context', 'browser', 'request', 'baseURL']) {
      if (new RegExp(`\\b${n}\\b`).test(params)) names.add(n);
    }
  }
  return {
    page: names.has('page'),
    context: names.has('context'),
    browser: names.has('browser'),
    request: names.has('request'),
    baseURL: names.has('baseURL'),
  };
}

function fixtureNeeds(test: any, cfg: WorkerConfig): { browser: boolean; page: boolean; context: boolean; request: boolean } {
  const beforeAllHooks = effectiveBeforeAll(test).flatMap((s: any) => s.beforeAll ?? []);
  const afterAllHooks = effectiveAfterAll(test).flatMap((s: any) => s.afterAll ?? []);
  const conditions = expectedFailures(test).flatMap((f) => f.condition ?? []);
  const allFns = [
    test.fn,
    ...conditions,
    ...beforeAllHooks,
    ...afterAllHooks,
    ...effectiveBeforeEach(test),
    ...effectiveAfterEach(test),
  ];
  const allUses = allFns.map((fn) => fixtureUse(fn));
  const testUses = [test.fn, ...conditions, ...effectiveBeforeEach(test), ...effectiveAfterEach(test)].map((fn) => fixtureUse(fn));
  const page = testUses.some((u) => u.page);
  const context = page || testUses.some((u) => u.context);
  const browser = allUses.some((u) => u.browser || u.page || u.context);
  const request = testUses.some((u) => u.request);
  return { browser, page, context, request };
}

const contentTypes: Record<string, string> = {
  '.css': 'text/css', '.csv': 'text/csv', '.gif': 'image/gif', '.html': 'text/html', '.jpeg': 'image/jpeg', '.jpg': 'image/jpeg', '.js': 'text/javascript',
  '.json': 'application/json', '.log': 'text/plain', '.md': 'text/markdown', '.pdf': 'application/pdf', '.png': 'image/png', '.svg': 'image/svg+xml',
  '.txt': 'text/plain', '.webm': 'video/webm', '.webp': 'image/webp', '.xml': 'application/xml', '.zip': 'application/zip',
};

// The trace holds a copy of an attachment up to this size, the limit `serve` has too.
const attachmentLimit = 5 * 1024 * 1024;

/** `testInfo.attach`: lists the attachment and hands its content to `record`. */
async function attach(info: any, record: (params: any) => Promise<unknown>, name: string, options: { path?: string; body?: string | Buffer; contentType?: string } = {}) {
  const { path, body } = options;
  if ((path === undefined) === (body === undefined)) throw new Error('testInfo.attach: exactly one of "path" and "body" must be given');
  const contentType = options.contentType
    ?? (path !== undefined ? contentTypes[extname(path).toLowerCase()] ?? 'application/octet-stream' : typeof body === 'string' ? 'text/plain' : 'application/octet-stream');
  let bytes: Buffer | undefined;
  let omitted: string | undefined;
  if (path !== undefined) {
    const { size } = await stat(path);
    if (size > attachmentLimit) omitted = `${size} bytes is over the limit of ${attachmentLimit}`;
    else bytes = await readFile(path);
  } else bytes = Buffer.from(body as any);
  info.attachments.push({ name, contentType, ...(path !== undefined ? { path: resolve(path) } : { body: bytes }) });
  await record({ name, contentType, ...(bytes ? { base64: bytes.toString('base64') } : { omitted }) });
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
  let browserFixture: Browser | null = null;
  const suitesBeforeAll = new Set<any>();
  const suiteOrder: any[] = [];

  // Ends every suite the next test is not inside, deepest first: an afterAll stops the daemons and pages its
  // beforeAll started, and dropping the suite from suitesBeforeAll lets a later test enter it again.
  async function leaveSuites(keep: Set<any>, hookFixtures: any = {}) {
    for (const suite of [...suiteOrder].reverse()) {
      if (keep.has(suite)) continue;
      for (const hook of [...suite.afterAll].reverse()) {
        try {
          await hook(hookFixtures);
        } catch (e: any) {
          process.stderr.write(`afterAll failed: ${errorText(e)}\n`);
        }
      }
      const at = suiteOrder.indexOf(suite);
      if (at >= 0) suiteOrder.splice(at, 1);
      suitesBeforeAll.delete(suite);
    }
  }

  async function ensureBeforeAll(test: any, hookFixtures: any = {}) {
    const chain = effectiveBeforeAll(test);
    await leaveSuites(new Set(chain), hookFixtures);
    for (const suite of chain) {
      if (suitesBeforeAll.has(suite)) continue;
      for (const hook of suite.beforeAll) await hook(hookFixtures);
      suitesBeforeAll.add(suite);
      suiteOrder.push(suite);
    }
  }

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
    if (!browserFixture) browserFixture = new Browser(client);
    return browserFixture;
  }

  async function listTests() {
    return registry.tests.map((t) => ({
      id: t.id,
      file: t.file,
      index: t.index,
      title: t.title,
      titlePath: t.titlePath.filter((x) => x !== '__skip__'),
      skipped: t.titlePath.includes('__skip__'),
      only: onlyMarks(t),
    }));
  }

  async function runOne(testId: string, projectUse: any = {}, projectName = '', attempt = 0) {
    const test = registry.tests.find((t) => t.id === testId);
    if (!test) {
      emit({ type: 'result', test: testId, status: 'failed', error: `unknown test ${testId}`, durationMs: 0 });
      return;
    }
    const started = Date.now();
    const rpcClient = await ensureRpc();
    const testCfg = testConfigFor(test, { ...(cfg.use ?? {}), ...projectUse });
    const baseTimeout = suiteTimeout(test) ?? cfg.timeout ?? 30000;
    state.baseURL = testCfg.baseURL;
    state.expectTimeoutMs = cfg.expect?.timeout ?? 5000;
    // Zero is no limit. A wait inside the test needs a number all the same, and this one outlasts any run.
    const waitsUpTo = (ms: number) => {
      const longest = ms > 0 ? ms : 24 * 3600 * 1000;
      state.defaultTimeoutMs = longest;
      state.actionTimeoutMs = testCfg.actionTimeout || Math.max(longest, 30000);
    };
    waitsUpTo(baseTimeout);
    const needed = fixtureNeeds(test, cfg);

    let page: Page | null = null;
    let context: Context | null = null;
    let browserObj: Browser | null = null;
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
      if (timedOut || !timeoutMs) return;
      const elapsed = Date.now() - started;
      // A Node timer set for longer than this fires at once.
      const remain = Math.min(Math.max(1, timeoutMs - elapsed), 2 ** 31 - 1);
      timer = setTimeout(() => {
        timedOut = true;
        rejectTimeout(new Error(`Test timeout of ${timeoutMs}ms exceeded.`));
      }, remain);
    };

    const outputDir = testCfg.outputDir ?? cfg.outputDir ?? 'test-results';
    const outputBase = resolve(
      outputDir,
      `${String(test.file ?? 'test').replace(/^\.\//, '').replace(/[^a-zA-Z0-9._-]+/g, '_')}-${test.index ?? 0}`,
    );
    // Its own directory for each project and attempt, so that none overwrites another's.
    const artifactDir = `${outputBase}${projectName ? `-${projectName.replace(/[^a-zA-Z0-9._-]+/g, '_')}` : ''}${attempt ? `-retry${attempt}` : ''}`;
    let traceFile: string | undefined;
    let shots = { passed: false, failed: false };
    const screenshots: string[] = [];
    const testInfo: any = {
      title: test.title,
      titlePath: test.titlePath,
      file: test.file,
      line: 1,
      column: 1,
      retry: attempt,
      workerIndex: Math.max(0, (Number(workerId) || 1) - 1),
      parallelIndex: Math.max(0, (Number(workerId) || 1) - 1),
      repeatEachIndex: 0,
      project: {
        name: projectName || 'default',
        testDir: cfg.testDir ?? '.',
        outputDir,
        use: { ...(cfg.use ?? {}), ...projectUse },
      },
      config: cfg,
      annotations: [],
      tags: [],
      attachments: [],
      errors: [],
      status: 'passed',
      expectedStatus: 'passed',
      timeout: timeoutMs,
      snapshotDir: testCfg.snapshotDir ?? 'test-results',
      outputPath: (name = '') => resolve(outputBase, name),
      attach: (name: string, options?: any) => attach(testInfo, async (params) => {
        if (traceFile) await rpcClient.call('trace.attach', params).catch(() => {});
      }, name, options),
    };
    const setTestTimeout = (ms: number) => {
      if (typeof ms !== 'number' || !(ms >= 0)) throw new Error(`test.setTimeout: expected a number of milliseconds, 0 for no limit, received ${String(ms)}`);
      timeoutMs = ms;
      testInfo.timeout = timeoutMs;
      waitsUpTo(ms);
      arm();
    };
    testInfo.setTimeout = setTestTimeout;
    testInfo.fail = (...args: any[]) => {
      if (typeof args[0] === 'function') {
        throw new Error('test.fail() inside a test takes a condition, not a callback: test.fail(isMobile, "why")');
      }
      if (args.length >= 1 && !args[0]) return;
      const description = args.length === 1 && typeof args[0] === 'string' ? args[0] : args[1];
      testInfo.annotations.push({ type: 'fail', description });
      if (testInfo.expectedStatus !== 'skipped') testInfo.expectedStatus = 'failed';
    };
    const cur = { id: test.id, title: test.title, slow: false, info: testInfo, onSlow: () => setTestTimeout(timeoutMs * 3) };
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
      const settings = { trace: testCfg.trace ?? cfg.trace, screenshot: testCfg.screenshot ?? cfg.screenshot };
      if (Object.values(settings).some((v) => v && v !== 'off')) {
        const recording = await rpcClient.call('trace.start', {
          ...settings,
          attempt,
          dir: artifactDir,
          test: { file: test.file, title: test.title, project: projectName },
        });
        shots = recording.screenshot;
        if (recording.file) {
          traceFile = recording.file;
          emit({ type: 'trace', file: traceFile });
        }
      }
      let hookFixtures: any = { baseURL: testCfg.baseURL, browserName: 'chromium' };
      if (needed.browser) {
        browserObj = await ensureBrowser();
        hookFixtures = { ...hookFixtures, browser: browserObj };
      }
      // As in Playwright, the config and `test.use` options also apply to contexts a test opens itself.
      const contextDefaults: any = {
        viewport: testCfg.viewport === undefined ? { width: 1280, height: 720 } : testCfg.viewport,
        colorScheme: testCfg.colorScheme ?? 'light',
        reducedMotion: testCfg.reducedMotion,
        javaScriptEnabled: testCfg.javaScriptEnabled,
        extraHTTPHeaders: testCfg.extraHTTPHeaders,
        offline: testCfg.offline,
        userAgent: testCfg.userAgent,
        deviceScaleFactor: testCfg.deviceScaleFactor,
        isMobile: testCfg.isMobile,
        hasTouch: testCfg.hasTouch,
        screen: testCfg.screen,
        baseURL: testCfg.baseURL,
        permissions: testCfg.permissions,
        storageState: testCfg.storageState,
        serviceWorkers: testCfg.serviceWorkers,
      };
      for (const k of Object.keys(contextDefaults)) if (contextDefaults[k] === undefined) delete contextDefaults[k];
      state.contextDefaults = contextDefaults;
      await ensureBeforeAll(test, hookFixtures);
      if (browserObj) browserObj._testContexts = new Set();
      if (needed.context && browserObj) {
        context = await browserObj.newContext();
        if (needed.page) page = await context.newPage();
      }
      if (needed.request) {
        apiRequest = new APIRequestContext(rpcClient, {
          contextId: context?.contextId,
          baseURL: testCfg.baseURL,
        });
      }

      const fixture: any = { baseURL: testCfg.baseURL, browserName: 'chromium' };
      if (browserObj) fixture.browser = browserObj;
      if (page) fixture.page = page;
      if (context) fixture.context = context;
      if (apiRequest) fixture.request = apiRequest;
      const body = (async () => {
        let failure: any = null;
        let failed = false;
        try {
          for (const { condition, description } of expectedFailures(test)) {
            if (!condition) testInfo.fail(true, description);
            else testInfo.fail(!!(await condition(fixture)), description);
          }
          for (const hook of effectiveBeforeEach(test)) await hook(fixture);
          await Promise.race([Promise.resolve().then(() => test.fn(fixture, testInfo)), timeoutPromise]);
        } catch (e: any) {
          failed = true;
          failure = e;
        }
        try {
          for (const hook of effectiveAfterEach(test)) await hook(fixture);
        } catch (e: any) {
          if (!failed) {
            failed = true;
            failure = e;
          } else {
            process.stderr.write(`afterEach failed: ${errorText(e)}\n`);
          }
        }
        if (failed) throw failure;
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
      // Running out of time is never the failure a test expects.
      if (testInfo.expectedStatus === 'failed' && status !== 'skipped' && !timedOut) {
        [status, error] = status === 'failed' ? ['passed', undefined] : ['failed', 'Expected to fail, but passed.'];
      }
      const bounded = (work: Promise<any>, ms: number) => Promise.race([work, new Promise<undefined>((r) => setTimeout(r, ms))]);
      if (traceFile) {
        const kept = await bounded(rpcClient.call('trace.stop', { status, error, timedOut }).catch((e: any) => ({ error: errorText(e) })), 15000);
        if (kept && !kept.error) traceFile = kept.file ?? undefined;
        else {
          traceFile = undefined;
          process.stderr.write(`there is no trace: ${kept?.error ?? 'no answer in 15000 ms'}\n`);
        }
      }
      if (status !== 'skipped' && (status === 'failed' ? shots.failed : shots.passed)) {
        const open = [...(browserObj?._testContexts ?? [])].flatMap((c) => c.pages()).filter((p: any) => !p._closed);
        for (const p of open) {
          const path = join(artifactDir, `test-${status === 'failed' ? 'failed' : 'finished'}-${screenshots.length + 1}.png`);
          const png = await bounded(p.screenshot().catch(() => undefined), 5000);
          if (!png) continue;
          await mkdir(artifactDir, { recursive: true, mode: 0o700 });
          await writeFile(path, png, { mode: 0o600 });
          screenshots.push(path);
          testInfo.attachments.push({ name: 'screenshot', contentType: 'image/png', path });
        }
      }
      if (apiRequest) {
        const disposing = apiRequest.dispose().catch(() => {});
        await Promise.race([disposing, new Promise((r) => setTimeout(r, 1500))]);
      }
      if (browserObj) {
        const owned = browserObj._testContexts;
        browserObj._testContexts = null;
        if (owned) {
          for (const ctx of [...owned]) {
            try {
              await Promise.race([
                ctx.close().catch(() => {}),
                new Promise((r) => setTimeout(r, timedOut ? 1500 : 5000)),
              ]);
            } catch {}
          }
          owned.clear();
        }
      }
      if (page) {
        try {
          (page as any)._rpcClient && (await Promise.resolve());
        } catch {}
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
      ...(screenshots.length ? { screenshots } : {}),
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
          await runOne(cmd.test, cmd.use ?? {}, cmd.project ?? '', cmd.attempt ?? 0);
        } else if (cmd.cmd === 'exit') {
          await leaveSuites(new Set(), {
            ...(browserFixture ? { browser: browserFixture } : {}),
            ...(state.baseURL !== undefined ? { baseURL: state.baseURL } : {}),
            browserName: 'chromium',
          });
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
    void (async () => {
      await leaveSuites(new Set());
      if (rpc && launched) await rpc.call('browser.close', {}).catch(() => {});
      if (rpc) await rpc.close();
      process.exit(0);
    })();
  });

  emit({ type: 'ready', worker: workerId, tests: registry.tests.length });
}

const argv = process.argv.slice(2);
if (argv[0] === 'config') {
  void configMode(argv[1]);
} else if (argv[0] === 'global-setup') {
  void globalSetupMode(argv[1], argv[2] ?? '');
} else {
  const cfg: WorkerConfig = JSON.parse(process.env.PERISCOPE_CONFIG ?? '{}');
  const specs: string[] = JSON.parse(process.env.PERISCOPE_SPECS ?? '[]');
  const workerId = process.env.PERISCOPE_WORKER_ID ?? '1';
  runWorker(cfg, specs, workerId).catch((e: any) => {
    emit({ type: 'fatal', error: errorText(e) });
    process.exit(1);
  });
}

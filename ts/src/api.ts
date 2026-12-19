// The @playwright/test surface his suites use, over the JSON-line RPC to periscope-test.

import { mkdir, writeFile } from 'node:fs/promises';
import { dirname } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { PeriscopeError, SkipSignal, requireRpc, state } from './state.ts';

const pagesById = new Map<string, Page>();
let routerInstalled = new WeakSet<object>();

export function installEventRouter(rpc: any) {
  if (routerInstalled.has(rpc)) return;
  routerInstalled.add(rpc);
  rpc.onEvent((msg: any) => {
    if (!msg || !msg.page) return;
    const page = pagesById.get(msg.page);
    if (!page) return;
    page._onEvent(msg);
  });
}

// ---- text matching and locator steps ----------------------------------------------------------------------------

function regexMatch(re: RegExp) {
  return { kind: 'regex', value: re.source, flags: re.flags.replace(/[gy]/g, ''), ignoreCase: false };
}

function userText(value: any, exact = false) {
  if (value instanceof RegExp) return regexMatch(value);
  const s = String(value);
  return exact
    ? { kind: 'exact', value: s, ignoreCase: false, flags: '' }
    : { kind: 'contains', value: s, ignoreCase: true, flags: '' };
}

function assertText(value: any) {
  if (value instanceof RegExp) return regexMatch(value);
  return String(value);
}

function roleStep(role: string, opts: any = {}) {
  const step: any = { kind: 'role', role };
  if (opts.name !== undefined) {
    if (opts.name instanceof RegExp) step.name = regexMatch(opts.name);
    else if (opts.exact) step.name = { kind: 'exact', value: String(opts.name), ignoreCase: false, flags: '' };
    else step.name = { kind: 'contains', value: String(opts.name), ignoreCase: true, flags: '' };
  }
  for (const k of ['level', 'checked', 'disabled', 'expanded', 'pressed', 'selected']) {
    if (opts[k] !== undefined) step[k] = opts[k];
  }
  if (opts.includeHidden) step.includeHidden = true;
  return step;
}

function filterSteps(parent: any, opts: any) {
  const out: any[] = [];
  if (opts?.hasText !== undefined) out.push({ kind: 'hasText', text: userText(opts.hasText) });
  if (opts?.hasNotText !== undefined) out.push({ kind: 'hasText', text: userText(opts.hasNotText), negate: true });
  if (opts?.has !== undefined) out.push({ kind: 'has', steps: opts.has.steps });
  if (opts?.hasNot !== undefined) out.push({ kind: 'has', steps: opts.hasNot.steps, negate: true });
  return out;
}

// ---- Request, Response, Route, Context, Keyboard, Mouse, Frame ---------------------------------------------------

export class Request {
  _url: string;
  _method: string;
  _headers: Record<string, string>;
  _postData: string | null;
  constructor(raw: any) {
    this._url = raw.url ?? '';
    this._method = raw.method ?? 'GET';
    this._headers = {};
    for (const [k, v] of Object.entries(raw.headers ?? {})) this._headers[k.toLowerCase()] = String(v);
    this._postData = raw.postData ?? null;
  }
  url() { return this._url; }
  method() { return this._method; }
  headers() { return this._headers; }
  postData() { return this._postData; }
  postDataJSON() { return this._postData ? JSON.parse(this._postData) : null; }
}

export class Response {
  _url: string;
  _status: number;
  _headers: Record<string, string>;
  constructor(raw: any) {
    this._url = raw.url ?? '';
    this._status = raw.status ?? 0;
    this._headers = {};
    for (const [k, v] of Object.entries(raw.headers ?? {})) this._headers[k.toLowerCase()] = String(v);
  }
  url() { return this._url; }
  status() { return this._status; }
  headers() { return this._headers; }
  ok() { return this._status >= 200 && this._status < 300; }
}

function headerRecord(headers: any): Record<string, string> {
  const out: Record<string, string> = {};
  if (!headers) return out;
  if (Array.isArray(headers)) {
    for (const [k, v] of headers) if (k !== undefined && v !== undefined) out[String(k)] = String(v);
    return out;
  }
  for (const [k, v] of Object.entries(headers)) {
    if (v === undefined || v === null) continue;
    out[k] = Array.isArray(v) ? v.map(String).join(', ') : String(v);
  }
  return out;
}

function hasHeader(headers: Record<string, string>, name: string): boolean {
  const lower = name.toLowerCase();
  return Object.keys(headers).some((k) => k.toLowerCase() === lower);
}

function encodeForm(form: any): string {
  if (form instanceof URLSearchParams) return form.toString();
  const params = new URLSearchParams();
  if (Array.isArray(form)) {
    for (const pair of form) {
      if (Array.isArray(pair) && pair.length >= 2) params.append(String(pair[0]), String(pair[1]));
      else if (pair && typeof pair === 'object' && 'name' in pair) params.append(String(pair.name), String((pair as any).value ?? ''));
    }
    return params.toString();
  }
  for (const [k, v] of Object.entries(form ?? {})) {
    if (v === undefined) continue;
    if (Array.isArray(v)) for (const item of v) params.append(k, String(item));
    else params.append(k, String(v));
  }
  return params.toString();
}

function appendParams(target: string, params: any): string {
  if (params === undefined || params === null) return target;
  const url = new URL(target);
  if (params instanceof URLSearchParams) {
    for (const [k, v] of params) url.searchParams.append(k, v);
  } else if (Array.isArray(params)) {
    for (const pair of params) {
      if (Array.isArray(pair) && pair.length >= 2) url.searchParams.append(String(pair[0]), String(pair[1]));
      else if (pair && typeof pair === 'object' && 'name' in pair) url.searchParams.append(String(pair.name), String((pair as any).value ?? ''));
    }
  } else {
    for (const [k, v] of Object.entries(params)) {
      if (v === undefined) continue;
      if (Array.isArray(v)) for (const item of v) url.searchParams.append(k, String(item));
      else url.searchParams.append(k, String(v));
    }
  }
  return url.href;
}

function resolveUrl(url: string, baseURL?: string): string {
  const target = String(url);
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(target)) return target;
  if (!baseURL) return target;
  return new URL(target, baseURL).href;
}

export class APIResponse {
  _raw: any;
  _body: Buffer | null;

  constructor(raw: any) {
    this._raw = raw;
    this._body = null;
  }
  status(): number { return Number(this._raw.status ?? 0); }
  statusText(): string { return String(this._raw.statusText ?? ''); }
  ok(): boolean { return !!this._raw.ok; }
  url(): string { return String(this._raw.url ?? ''); }
  headers(): Record<string, string> {
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(this._raw.headers ?? {})) out[k.toLowerCase()] = String(v);
    return out;
  }
  headersArray(): Array<{ name: string; value: string }> {
    return Object.entries(this.headers()).map(([name, value]) => ({ name, value }));
  }
  async body(): Promise<Buffer> {
    if (!this._body) this._body = Buffer.from(String(this._raw.bodyBase64 ?? ''), 'base64');
    return this._body;
  }
  async text(): Promise<string> {
    return (await this.body()).toString('utf8');
  }
  async json(): Promise<any> {
    return JSON.parse(await this.text());
  }
  async dispose(): Promise<void> {}
}

export class APIRequestContext {
  _rpc: any;
  _requestId: string | null;
  _contextId: string | undefined;
  _baseURL: string | undefined;
  _extraHeaders: Record<string, string>;
  _disposed: boolean;

  constructor(rpc: any, options: any = {}) {
    this._rpc = rpc;
    this._requestId = options.requestId ?? null;
    this._contextId = options.contextId ?? options.context;
    this._baseURL = options.baseURL;
    this._extraHeaders = headerRecord(options.extraHTTPHeaders ?? options.headers);
    this._disposed = false;
  }

  async _ensureRequest(): Promise<string> {
    if (this._disposed) throw new Error('Target request context has been disposed');
    if (!this._requestId) {
      const params: any = {};
      if (this._contextId) params.context = this._contextId;
      const r = await this._rpc.call('request.new', params);
      this._requestId = r.request;
    }
    return this._requestId;
  }

  async _fetch(method: string, url: string, options: any = {}): Promise<APIResponse> {
    const id = await this._ensureRequest();
    const baseURL = options.baseURL ?? this._baseURL ?? state.baseURL;
    let target = resolveUrl(url, baseURL);
    if (options.params !== undefined) target = appendParams(target, options.params);

    const headers: Record<string, string> = { ...this._extraHeaders, ...headerRecord(options.headers) };
    const params: any = {
      request: id,
      method: String(method).toUpperCase(),
      url: target,
      headers,
    };
    if (options.timeout !== undefined) params.timeoutMs = Number(options.timeout);
    if (options.maxRedirects !== undefined) params.maxRedirects = Number(options.maxRedirects);

    if (options.json !== undefined) {
      params.body = JSON.stringify(options.json);
      if (!hasHeader(headers, 'content-type')) headers['content-type'] = 'application/json';
    } else if (options.form !== undefined) {
      params.body = encodeForm(options.form);
      if (!hasHeader(headers, 'content-type')) headers['content-type'] = 'application/x-www-form-urlencoded';
    } else if (options.data !== undefined) {
      const data = options.data;
      if (Buffer.isBuffer(data) || data instanceof Uint8Array) {
        params.bodyBase64 = Buffer.from(data).toString('base64');
      } else if (typeof data === 'string') {
        params.body = data;
      } else {
        params.body = JSON.stringify(data);
        if (!hasHeader(headers, 'content-type')) headers['content-type'] = 'application/json';
      }
    }
    params.headers = headers;

    const r = await this._rpc.call('request.fetch', params);
    if (r.trace && state.traceSink) {
      try {
        state.traceSink(r.trace);
      } catch {}
    }
    const response = new APIResponse(r);
    if (options.failOnStatusCode && !response.ok()) {
      throw new Error(`Request failed: ${response.status()} ${response.statusText()} ${target}`);
    }
    return response;
  }

  async fetch(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch(options.method ?? 'GET', url, options);
  }
  async get(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('GET', url, options);
  }
  async post(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('POST', url, options);
  }
  async put(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('PUT', url, options);
  }
  async patch(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('PATCH', url, options);
  }
  async delete(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('DELETE', url, options);
  }
  async head(url: string, options: any = {}): Promise<APIResponse> {
    return this._fetch('HEAD', url, options);
  }
  async dispose(): Promise<void> {
    if (this._disposed) return;
    this._disposed = true;
    const id = this._requestId;
    this._requestId = null;
    if (id) {
      try {
        await this._rpc.call('request.dispose', { request: id });
      } catch {}
    }
  }
}

function globMatcher(pattern: any): (url: string) => boolean {
  if (pattern instanceof RegExp) return (url) => pattern.test(url);
  if (typeof pattern === 'function') return (url) => !!pattern(url);
  if (typeof pattern !== 'string') return () => true;
  let re = '';
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i];
    if (c === '*') {
      if (pattern[i + 1] === '*') {
        re += '.*';
        i++;
      } else re += '[^/]*';
    } else if (c === '?') re += '[^/]';
    else re += c.replace(/[.+^${}()|[\]\\]/g, '\\$&');
  }
  const rx = new RegExp(`^${re}$`);
  return (url) => rx.test(url);
}

function cdpPattern(pattern: any): string {
  if (typeof pattern !== 'string') return '*';
  return pattern.replace(/\*\*/g, '*');
}

export class Route {
  page: Page;
  requestId: string;
  requestObj: Request;
  handlers: Array<{ pattern: any; handler: Function }>;
  index: number;
  acted: boolean;

  constructor(page: Page, requestId: string, requestObj: Request, handlers: Array<{ pattern: any; handler: Function }>, index: number) {
    this.page = page;
    this.requestId = requestId;
    this.requestObj = requestObj;
    this.handlers = handlers;
    this.index = index;
    this.acted = false;
  }

  request() { return this.requestObj; }

  private async _answer(params: any) {
    await this.page._rpc().call('page.routeAnswer', { page: this.page.pageId, requestId: this.requestId, ...params });
  }

  async _run() {
    if (this.index >= this.handlers.length) {
      this.acted = true;
      return this._sendContinue();
    }
    const h = this.handlers[this.index];
    this.acted = false;
    try {
      await h.handler(this);
    } catch (e) {
      if (!this.acted) {
        this.acted = true;
        await this._sendFail('Failed');
      }
      return;
    }
    if (!this.acted) {
      this.acted = true;
      await this._sendContinue();
    }
  }

  async _sendContinue(opts?: any) {
    const params: any = { action: 'continue', requestId: this.requestId };
    if (opts?.url) params.url = String(opts.url);
    if (opts?.headers) params.headers = headerPairs(opts.headers);
    if (opts?.postData !== undefined) params.postData = toBase64(opts.postData);
    else if (opts?.postDataJSON !== undefined) params.postData = toBase64(JSON.stringify(opts.postDataJSON));
    await this._answer(params);
  }

  async _sendFail(reason: string) {
    await this._answer({ action: 'fail', reason });
  }

  async continue(opts?: any) {
    if (this.acted) return;
    this.acted = true;
    await this._sendContinue(opts);
  }

  async abort(errorCode?: string) {
    if (this.acted) return;
    this.acted = true;
    const map: Record<string, string> = {
      aborted: 'Aborted',
      accessdenied: 'AccessDenied',
      addressunreachable: 'AddressUnreachable',
      blockedbyclient: 'BlockedByClient',
      blockedbyresponse: 'BlockedByResponse',
      connectionaborted: 'ConnectionAborted',
      connectionclosed: 'ConnectionClosed',
      connectionfailed: 'ConnectionFailed',
      connectionrefused: 'ConnectionRefused',
      connectionreset: 'ConnectionReset',
      internetdisconnected: 'InternetDisconnected',
      namenotresolved: 'NameNotResolved',
      timedout: 'TimedOut',
      failed: 'Failed',
    };
    const key = String(errorCode ?? 'failed').toLowerCase();
    await this._sendFail(map[key] ?? 'Failed');
  }

  async fallback(opts?: any) {
    if (this.acted) return;
    this.acted = true;
    this.index++;
    if (this.index < this.handlers.length) {
      await this._run();
      this.acted = true;
      return;
    }
    await this._sendContinue(opts);
  }

  async fulfill(opts: any = {}) {
    if (this.acted) return;
    this.acted = true;
    const status = opts.status ?? 200;
    const headers: Record<string, string> = {};
    for (const [k, v] of Object.entries(opts.headers ?? {})) headers[k.toLowerCase()] = String(v);
    let body: string | Buffer;
    if (opts.json !== undefined) {
      body = JSON.stringify(opts.json);
      if (!headers['content-type']) headers['content-type'] = 'application/json';
    } else if (opts.body !== undefined) {
      body = opts.body;
      if (!headers['content-type']) headers['content-type'] = opts.contentType ?? 'text/plain';
    } else {
      body = '';
      if (opts.contentType && !headers['content-type']) headers['content-type'] = opts.contentType;
    }
    if (opts.contentType) headers['content-type'] = opts.contentType;
    const pairs = Object.entries(headers);
    await this._answer({ action: 'fulfill', status, headers: pairs, body: toBase64(body) });
  }
}

function toBase64(body: string | Buffer | Uint8Array): string {
  const buf = typeof body === 'string' ? Buffer.from(body, 'utf8') : Buffer.from(body);
  return buf.toString('base64');
}

function headerPairs(headers: any): Array<[string, string]> {
  if (Array.isArray(headers)) return headers;
  return Object.entries(headers ?? {}).map(([k, v]) => [k, String(v)]);
}

export class Context {
  page: Page;
  contextId: string;
  _apiRequest?: APIRequestContext;
  constructor(page: Page, contextId: string) {
    this.page = page;
    this.contextId = contextId;
  }
  get request(): APIRequestContext {
    if (!this._apiRequest) {
      this._apiRequest = new APIRequestContext(this.page._rpc(), { contextId: this.contextId });
    }
    return this._apiRequest;
  }
  async cookies() {
    const r = await this.page._rpc().call('context.cookies', { context: this.contextId });
    return r.cookies ?? [];
  }
  async newPage(): Promise<Page> {
    const r = await this.page._rpc().call('page.new', { context: this.contextId });
    return Page._create(this.page._rpc(), r.page, this.contextId);
  }
  async close() {
    await this.page._rpc().call('context.close', { context: this.contextId });
  }
}

class Keyboard {
  page: Page;
  constructor(page: Page) { this.page = page; }
  async press(key: string) {
    await this.page._rpc().call('page.press', { page: this.page.pageId, key });
  }
}

class Mouse {
  page: Page;
  constructor(page: Page) { this.page = page; }
  async move(x: number, y: number) {
    await this.page._rpc().call('page.mouseMove', { page: this.page.pageId, x, y });
  }
}

class Frame {
  page: Page;
  constructor(page: Page) { this.page = page; }
  async evaluate(fn: any, arg?: any) { return this.page.evaluate(fn, arg); }
  async evaluateHandle(fn: any, arg?: any) { return this.page.evaluateHandle(fn, arg); }
  url() { return this.page.url(); }
}

// ---- Page and Locator --------------------------------------------------------------------------------------------

export class Page {
  pageId: string;
  contextId: string;
  _context: Context;
  _keyboard: Keyboard;
  _mouse: Mouse;
  _handlers: Map<string, Function[]>;
  _routeHandlers: Array<{ pattern: any; handler: Function }>;
  _routeListening: boolean;
  _waiters: Array<{ predicate: Function; resolve: Function; reject: Function; timer: any }>;
  _rpcClient: any;

  constructor(rpc: any, pageId: string, contextId: string) {
    installEventRouter(rpc);
    this._rpcClient = rpc;
    this.pageId = pageId;
    this.contextId = contextId;
    this._context = new Context(this, contextId);
    this._keyboard = new Keyboard(this);
    this._mouse = new Mouse(this);
    this._handlers = new Map();
    this._routeHandlers = [];
    this._routeListening = false;
    this._waiters = [];
    pagesById.set(pageId, this);
  }

  static async _create(rpc: any, pageId: string, contextId: string): Promise<Page> {
    const page = new Page(rpc, pageId, contextId);
    for (const kind of ['console', 'pageerror', 'request']) {
      await rpc.call('page.listen', { page: pageId, kind });
    }
    return page;
  }

  _rpc() { return this._rpcClient; }
  context() { return this._context; }
  get request() { return this._context.request; }
  get keyboard() { return this._keyboard; }
  get mouse() { return this._mouse; }
  mainFrame() { return new Frame(this); }
  frames() { return [new Frame(this)]; }

  on(event: string, handler: Function) {
    const list = this._handlers.get(event) ?? [];
    list.push(handler);
    this._handlers.set(event, list);
  }

  once(event: string, handler: Function) {
    const wrapped = (...args: any[]) => {
      this.off(event, wrapped);
      return handler(...args);
    };
    this.on(event, wrapped);
  }

  off(event: string, handler: Function) {
    const list = this._handlers.get(event);
    if (!list) return;
    const i = list.indexOf(handler);
    if (i >= 0) list.splice(i, 1);
  }

  _emit(event: string, arg: any) {
    const list = this._handlers.get(event);
    if (list) for (const h of [...list]) h(arg);
  }

  _onEvent(msg: any) {
    const kind = String(msg.event).replace(/^page\./, '');
    if (kind === 'route') {
      void this._onRoute(msg);
      return;
    }
    if (kind === 'console') {
      const m = { type: () => msg.type, text: () => msg.text };
      this._emit('console', m);
    } else if (kind === 'pageerror') {
      this._emit('pageerror', { message: msg.message });
    } else if (kind === 'request') {
      const req = new Request(msg);
      this._emit('request', req);
      for (const w of [...this._waiters]) {
        let ok = false;
        try {
          ok = !!w.predicate(req);
        } catch {}
        if (ok) {
          clearTimeout(w.timer);
          this._waiters.splice(this._waiters.indexOf(w), 1);
          w.resolve(req);
        }
      }
    }
  }

  async _onRoute(ev: any) {
    const req = new Request(ev);
    const matches: Array<{ pattern: any; handler: Function }> = [];
    for (let i = this._routeHandlers.length - 1; i >= 0; i--) {
      const h = this._routeHandlers[i];
      if (globMatcher(h.pattern)(req.url())) matches.push(h);
    }
    const route = new Route(this, ev.requestId, req, matches, 0);
    if (!matches.length) {
      await route.continue().catch(() => {});
      return;
    }
    await route._run().catch(() => {});
  }

  async route(pattern: any, handler: Function) {
    this._routeHandlers.push({ pattern, handler });
    if (!this._routeListening) {
      await this._rpc().call('page.listen', { page: this.pageId, kind: 'route' });
      this._routeListening = true;
    }
    const patterns: string[] = [];
    for (const h of this._routeHandlers) {
      const p = cdpPattern(h.pattern);
      if (!patterns.includes(p)) patterns.push(p);
    }
    await this._rpc().call('page.routePatterns', { page: this.pageId, patterns });
  }

  async unroute(pattern?: any) {
    this._routeHandlers = this._routeHandlers.filter((h) => pattern !== undefined && h.pattern !== pattern);
    const patterns: string[] = [];
    for (const h of this._routeHandlers) {
      const p = cdpPattern(h.pattern);
      if (!patterns.includes(p)) patterns.push(p);
    }
    await this._rpc().call('page.routePatterns', { page: this.pageId, patterns });
  }

  async goto(url: string, _opts?: any): Promise<Response | null> {
    let target = url;
    if (state.baseURL && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(url)) {
      target = new URL(url, state.baseURL).href;
    }
    const r = await this._rpc().call('page.goto', { page: this.pageId, url: target });
    return r.response ? new Response(r.response) : null;
  }

  async reload(_opts?: any) {
    await this._rpc().call('page.reload', { page: this.pageId });
  }

  async url() {
    const r = await this._rpc().call('page.url', { page: this.pageId });
    return r.url;
  }

  async title() {
    const r = await this._rpc().call('page.title', { page: this.pageId });
    return r.title;
  }

  async evaluate(fn: any, arg?: any) {
    if (typeof fn === 'string') {
      const r = await this._rpc().call('page.evaluate', { page: this.pageId, function: fn, expression: true });
      return r.value;
    }
    const params: any = { page: this.pageId, function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._rpc().call('page.evaluate', params);
    return r.value;
  }

  async evaluateHandle(fn: any, arg?: any) {
    const value = await this.evaluate(fn, arg);
    return {
      asElement: () => null,
      jsonValue: async () => value,
      dispose: async () => {},
    };
  }

  waitForTimeout(ms: number) {
    return new Promise<void>((r) => setTimeout(r, ms));
  }

  async waitForLoadState(stateName = 'load', _opts?: any) {
    await this._rpc().call('page.waitForLoadState', { page: this.pageId, state: stateName });
  }

  async addInitScript(script: any, arg?: any) {
    let source: string;
    if (typeof script === 'function') {
      const args = arg === undefined ? '' : JSON.stringify(arg);
      source = `(${String(script)})(${args})`;
    } else {
      source = String(script);
    }
    await this._rpc().call('page.addInitScript', { page: this.pageId, source });
  }

  async screenshot(opts: any = {}) {
    const r = await this._rpc().call('page.screenshot', { page: this.pageId, fullPage: !!opts.fullPage });
    const buf = Buffer.from(r.base64 ?? '', 'base64');
    if (opts.path) {
      await mkdir(dirname(String(opts.path)), { recursive: true });
      await writeFile(String(opts.path), buf);
    }
    return buf;
  }

  waitForRequest(predicate: any): Promise<Request> {
    const pred = typeof predicate === 'function'
      ? predicate
      : predicate instanceof RegExp
        ? (r: Request) => predicate.test(r.url())
        : (r: Request) => r.url() === predicate;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const i = this._waiters.findIndex((w) => w.resolve === resolve);
        if (i >= 0) this._waiters.splice(i, 1);
        reject(new Error('page.waitForRequest: timeout'));
      }, Math.max(state.defaultTimeoutMs, 30000));
      this._waiters.push({ predicate: pred, resolve, reject, timer });
    });
  }

  async close() {
    pagesById.delete(this.pageId);
    await this._rpc().call('page.close', { page: this.pageId });
  }

  async setViewportSize(viewport: { width: number; height: number }) {
    await this._rpc().call('page.setViewport', { page: this.pageId, width: viewport.width, height: viewport.height });
  }

  async _setColorScheme(scheme: string) {
    await this._rpc().call('page.setColorScheme', { page: this.pageId, scheme });
  }

  locator(selector: string, opts?: any): Locator {
    const steps: any[] = [{ kind: 'css', selector }];
    if (opts) steps.push(...filterSteps(null, opts));
    return new Locator(this, steps);
  }
  getByRole(role: string, opts?: any): Locator {
    return new Locator(this, [roleStep(role, opts)]);
  }
  getByText(text: any, opts?: any): Locator {
    return new Locator(this, [{ kind: 'text', text: userText(text, !!opts?.exact) }]);
  }
  getByLabel(text: any, opts?: any): Locator {
    return new Locator(this, [{ kind: 'label', text: userText(text, !!opts?.exact) }]);
  }
  getByPlaceholder(text: any, opts?: any): Locator {
    return new Locator(this, [{ kind: 'placeholder', text: userText(text, !!opts?.exact) }]);
  }
  getByTitle(text: any, opts?: any): Locator {
    return new Locator(this, [{ kind: 'title', text: userText(text, !!opts?.exact) }]);
  }
  getByAltText(text: any, opts?: any): Locator {
    return new Locator(this, [{ kind: 'alt', text: userText(text, !!opts?.exact) }]);
  }
  getByTestId(id: string): Locator {
    return new Locator(this, [{ kind: 'testId', id }]);
  }
}

export class Locator {
  page: Page;
  steps: any[];
  constructor(page: Page, steps: any[]) {
    this.page = page;
    this.steps = steps;
  }

  private get _loc() {
    return { page: this.page.pageId, steps: this.steps };
  }

  private async _act(method: string, params: any = {}) {
    return this.page._rpc().call(`locator.${method}`, { locator: this._loc, ...params });
  }

  locator(selector: string, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'css', selector }, ...(opts ? filterSteps(this, opts) : [])]);
  }
  getByRole(role: string, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, roleStep(role, opts)]);
  }
  getByText(text: any, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'text', text: userText(text, !!opts?.exact) }]);
  }
  getByLabel(text: any, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'label', text: userText(text, !!opts?.exact) }]);
  }
  getByPlaceholder(text: any, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'placeholder', text: userText(text, !!opts?.exact) }]);
  }
  getByTitle(text: any, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'title', text: userText(text, !!opts?.exact) }]);
  }
  getByAltText(text: any, opts?: any): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'alt', text: userText(text, !!opts?.exact) }]);
  }
  getByTestId(id: string): Locator {
    return new Locator(this.page, [...this.steps, { kind: 'testId', id }]);
  }
  first(): Locator { return this.nth(0); }
  last(): Locator { return this.nth(-1); }
  nth(index: number): Locator { return new Locator(this.page, [...this.steps, { kind: 'nth', index }]); }
  filter(opts: any): Locator { return new Locator(this.page, [...this.steps, ...filterSteps(this, opts)]); }
  or(other: Locator): Locator {
    return new Locator(this.page, [{ kind: 'or', left: this.steps, right: other.steps }]);
  }

  async click(_opts?: any) { await this._act('click'); }
  async hover(_opts?: any) { await this._act('hover'); }
  async fill(text: string, _opts?: any) { await this._act('fill', { text }); }
  async type(text: string, _opts?: any) { await this._act('type', { text }); }
  async press(key: string, _opts?: any) { await this._act('press', { key }); }
  async check(_opts?: any) { await this._act('check'); }
  async uncheck(_opts?: any) { await this._act('uncheck'); }
  async setChecked(checked: boolean, _opts?: any) { await this._act('setChecked', { checked }); }
  async selectOption(values: any, _opts?: any) {
    const list = Array.isArray(values) ? values : [values];
    const flat = list.map((v) => (typeof v === 'object' && v !== null ? String(v.value ?? v.label ?? '') : String(v)));
    const r = await this._act('selectOption', { values: flat });
    return r.values ?? flat;
  }
  async textContent(_opts?: any) {
    const r = await this._act('textContent');
    return r.value ?? null;
  }
  async innerText(_opts?: any) {
    const r = await this._act('innerText');
    return r.value ?? '';
  }
  async getAttribute(name: string, _opts?: any) {
    const r = await this._act('getAttribute', { name });
    return r.value ?? null;
  }
  async inputValue(_opts?: any) {
    const r = await this._act('inputValue');
    return r.value ?? '';
  }
  async isVisible(_opts?: any) {
    const r = await this._act('isVisible');
    return !!r.value;
  }
  async isChecked(_opts?: any) {
    const r = await this._act('isChecked');
    return !!r.value;
  }
  async count() {
    const r = await this._act('count');
    return r.value ?? 0;
  }
  async all(): Promise<Locator[]> {
    const n = await this.count();
    const out: Locator[] = [];
    for (let i = 0; i < n; i++) out.push(this.nth(i));
    return out;
  }
  async evaluate(fn: any, arg?: any) {
    const params: any = { function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._act('evaluate', params);
    return r.value;
  }
  async evaluateAll(fn: any, arg?: any) {
    const params: any = { function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._act('evaluateAll', params);
    return r.value;
  }
  async boundingBox(_opts?: any) {
    const r = await this._act('boundingBox');
    return r.value ?? null;
  }
  async scrollIntoViewIfNeeded(_opts?: any) { await this._act('scrollIntoViewIfNeeded'); }
  async focus() { await this._act('focus'); }
  async waitFor(opts?: any) {
    const stateName = typeof opts === 'string' ? opts : opts?.state ?? 'visible';
    const params: any = { state: stateName };
    if (opts?.timeout !== undefined) params.timeoutMs = opts.timeout;
    await this._act('waitFor', params);
  }
  async screenshot(_opts?: any) {
    const r = await this._act('screenshot');
    return Buffer.from(r.base64 ?? '', 'base64');
  }
}

// ---- expect ------------------------------------------------------------------------------------------------------

class AssertionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AssertionError';
  }
}

function show(v: any): string {
  if (typeof v === 'string') return JSON.stringify(v);
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}

function partialMatch(actual: any, expected: any): boolean {
  if (expected instanceof RegExp) return typeof actual === 'string' && expected.test(actual);
  if (Array.isArray(expected)) {
    if (!Array.isArray(actual) || actual.length !== expected.length) return false;
    return expected.every((e, i) => partialMatch(actual[i], e));
  }
  if (expected && typeof expected === 'object') {
    if (!actual || typeof actual !== 'object') return false;
    for (const k of Object.keys(expected)) {
      if (!partialMatch(actual[k], expected[k])) return false;
    }
    return true;
  }
  return Object.is(actual, expected);
}

function assertValue(actual: any, negated: boolean, pass: boolean, message: string) {
  if (negated ? pass : !pass) throw new AssertionError(negated ? `not: ${message}` : message);
}

function genericMatchers(actual: any, negated: boolean) {
  return {
    toBe(expected: any) {
      assertValue(actual, negated, Object.is(actual, expected), `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toEqual(expected: any) {
      assertValue(actual, negated, isDeepStrictEqual(actual, expected), `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toStrictEqual(expected: any) {
      assertValue(actual, negated, isDeepStrictEqual(actual, expected), `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toMatchObject(expected: any) {
      assertValue(actual, negated, partialMatch(actual, expected), `Expected object to match: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toContain(expected: any) {
      let pass = false;
      if (typeof actual === 'string') pass = actual.includes(String(expected));
      else if (Array.isArray(actual)) pass = actual.some((v) => isDeepStrictEqual(v, expected) || v === expected);
      else if (actual instanceof Set) pass = actual.has(expected);
      assertValue(actual, negated, pass, `Expected: ${show(actual)}\nto contain: ${show(expected)}`);
    },
    toHaveLength(expected: number) {
      const len = actual == null ? undefined : actual.length;
      assertValue(actual, negated, len === expected, `Expected length: ${expected}\nReceived: ${len} (${show(actual)})`);
    },
    toMatch(expected: any) {
      let pass = false;
      if (expected instanceof RegExp) pass = expected.test(String(actual));
      else pass = String(actual).includes(String(expected));
      assertValue(actual, negated, pass, `Expected ${show(actual)} to match ${expected instanceof RegExp ? expected : show(expected)}`);
    },
    toBeGreaterThan(expected: number) {
      assertValue(actual, negated, actual > expected, `Expected: > ${expected}\nReceived: ${actual}`);
    },
    toBeGreaterThanOrEqual(expected: number) {
      assertValue(actual, negated, actual >= expected, `Expected: >= ${expected}\nReceived: ${actual}`);
    },
    toBeLessThan(expected: number) {
      assertValue(actual, negated, actual < expected, `Expected: < ${expected}\nReceived: ${actual}`);
    },
    toBeLessThanOrEqual(expected: number) {
      assertValue(actual, negated, actual <= expected, `Expected: <= ${expected}\nReceived: ${actual}`);
    },
    toBeTruthy() {
      assertValue(actual, negated, !!actual, `Expected truthy, received ${show(actual)}`);
    },
    toBeFalsy() {
      assertValue(actual, negated, !actual, `Expected falsy, received ${show(actual)}`);
    },
    toBeNull() {
      assertValue(actual, negated, actual === null, `Expected null, received ${show(actual)}`);
    },
    toBeDefined() {
      assertValue(actual, negated, actual !== undefined, `Expected defined, received ${show(actual)}`);
    },
    toBeUndefined() {
      assertValue(actual, negated, actual === undefined, `Expected undefined, received ${show(actual)}`);
    },
    toBeInstanceOf(expected: any) {
      assertValue(actual, negated, actual instanceof expected, `Expected instance of ${expected?.name}, received ${show(actual)}`);
    },
    toBeCloseTo(expected: number, precision = 2) {
      const pass = Math.abs(actual - expected) < Math.pow(10, -precision) / 2;
      assertValue(actual, negated, pass, `Expected ${expected} within ${precision} digits, received ${actual}`);
    },
  };
}

function locatorExpect(locator: Locator, negated: boolean) {
  const call = async (method: string, params: any = {}, options?: any) => {
    if (options?.timeout !== undefined) params.timeoutMs = options.timeout;
    if (negated) params.not = true;
    try {
      await locator.page._rpc().call(`expect.${method}`, { locator: locator._loc, ...params });
    } catch (e: any) {
      if (e instanceof PeriscopeError) throw new AssertionError(e.message);
      throw e;
    }
  };
  const textExpected = (expected: any) => {
    if (Array.isArray(expected)) return expected.map((v) => assertText(v));
    return assertText(expected);
  };
  return {
    toBeVisible(options?: any) { return call('toBeVisible', {}, options); },
    toBeHidden(options?: any) { return call('toBeHidden', {}, options); },
    toBeEnabled(options?: any) { return call('toBeEnabled', {}, options); },
    toBeDisabled(options?: any) { return call('toBeDisabled', {}, options); },
    toBeEditable(options?: any) { return call('toBeEditable', {}, options); },
    toBeChecked(options?: any) { return call('toBeChecked', {}, options); },
    toBeFocused(options?: any) { return call('toBeFocused', {}, options); },
    toHaveText(expected: any, options?: any) { return call('toHaveText', { expected: textExpected(expected) }, options); },
    toContainText(expected: any, options?: any) { return call('toContainText', { expected: textExpected(expected) }, options); },
    toHaveValue(expected: any, options?: any) { return call('toHaveValue', { expected: assertText(expected) }, options); },
    toHaveCount(expected: number, options?: any) { return call('toHaveCount', { expected }, options); },
    toHaveAttribute(name: string, expected: any, options?: any) { return call('toHaveAttribute', { name, expected: assertText(expected) }, options); },
    toHaveClass(expected: any, options?: any) { return call('toHaveClass', { expected: assertText(expected) }, options); },
  };
}

function pageExpect(page: Page, negated: boolean) {
  const call = async (method: string, expected: any, options?: any) => {
    const params: any = { page: page.pageId, expected: assertText(expected) };
    if (options?.timeout !== undefined) params.timeoutMs = options.timeout;
    if (negated) params.not = true;
    try {
      await page._rpc().call(`expect.${method}`, params);
    } catch (e: any) {
      if (e instanceof PeriscopeError) throw new AssertionError(e.message);
      throw e;
    }
  };
  return {
    toHaveURL(expected: any, options?: any) { return call('toHaveUrl', expected, options); },
    toHaveUrl(expected: any, options?: any) { return call('toHaveUrl', expected, options); },
    toHaveTitle(expected: any, options?: any) { return call('toHaveTitle', expected, options); },
  };
}

function makeExpect(actual: any, negated: boolean): any {
  const generic = genericMatchers(actual, negated);
  let specific: any = {};
  if (actual instanceof Locator) specific = locatorExpect(actual, negated);
  else if (actual instanceof Page) specific = pageExpect(actual, negated);
  else if (actual instanceof APIResponse) {
    specific.toBeOK = async () => {
      const ok = actual.ok();
      if (negated ? ok : !ok) {
        throw new AssertionError(
          `expect(response).toBeOK: expected status 2xx, got ${actual.status()} ${actual.statusText()}`,
        );
      }
    };
  }
  const out: any = { ...generic, ...specific };
  Object.defineProperty(out, 'not', {
    get() { return makeExpect(actual, !negated); },
  });
  Object.defineProperty(out, 'resolves', {
    get() {
      return new Proxy({}, {
        get(_t, prop) {
          return async (...args: any[]) => {
            const resolved = await actual;
            const m = makeExpect(resolved, negated);
            return m[prop](...args);
          };
        },
      });
    },
  });
  Object.defineProperty(out, 'rejects', {
    get() {
      return new Proxy({}, {
        get(_t, prop) {
          return async (...args: any[]) => {
            let err: any;
            try {
              await actual;
            } catch (e) {
              err = e;
            }
            if (!err) throw new AssertionError('Expected promise to reject');
            const m = makeExpect(err, negated);
            return m[prop](...args);
          };
        },
      });
    },
  });
  return out;
}

export function expect(actual: any, _message?: string): any {
  return makeExpect(actual, false);
}

function pollMatchers(fn: Function, negated: boolean, options?: any) {
  const timeout = options?.timeout ?? state.expectTimeoutMs;
  const intervals = options?.intervals ?? [100, 250, 500, 1000];
  const method = (name: string) => async (...args: any[]) => {
    const deadline = Date.now() + timeout;
    let lastError: any;
    let attempt = 0;
    for (;;) {
      try {
        const value = await fn();
        const m = genericMatchers(value, negated);
        m[name](...args);
        return;
      } catch (e) {
        lastError = e;
        if (Date.now() >= deadline) throw lastError;
        const wait = intervals[Math.min(attempt, intervals.length - 1)];
        attempt++;
        await new Promise((r) => setTimeout(r, wait));
      }
    }
  };
  const names = [
    'toBe', 'toEqual', 'toStrictEqual', 'toMatchObject', 'toContain', 'toHaveLength', 'toMatch',
    'toBeGreaterThan', 'toBeGreaterThanOrEqual', 'toBeLessThan', 'toBeLessThanOrEqual',
    'toBeTruthy', 'toBeFalsy', 'toBeNull', 'toBeDefined', 'toBeUndefined',
  ];
  const out: any = {};
  for (const n of names) out[n] = method(n);
  Object.defineProperty(out, 'not', { get() { return pollMatchers(fn, !negated, options); } });
  return out;
}

expect.poll = (fn: Function, options?: any) => pollMatchers(fn, false, options);
expect.soft = (actual: any, message?: string) => makeExpect(actual, false);
expect.configure = () => expect;

// ---- test registration -------------------------------------------------------------------------------------------

export interface TestConfig {
  viewport?: { width: number; height: number };
  colorScheme?: string;
  baseURL?: string;
  [key: string]: any;
}

export interface Suite {
  title: string;
  parent: Suite | null;
  config: TestConfig;
  beforeEach: Function[];
  afterEach: Function[];
  tests: TestDef[];
}

export interface TestDef {
  id: string;
  file: string;
  index: number;
  title: string;
  titlePath: string[];
  fn: Function;
  suite: Suite;
}

export const registry: {
  root: Suite;
  currentSuite: Suite;
  currentFile: string;
  fileCounts: Map<string, number>;
  tests: TestDef[];
} = {
  root: { title: '', parent: null, config: {}, beforeEach: [], afterEach: [], tests: [] },
  currentSuite: null as any,
  currentFile: '',
  fileCounts: new Map(),
  tests: [],
};
registry.currentSuite = registry.root;

export function setCurrentFile(file: string) {
  registry.currentFile = file;
}

export function resetRegistry() {
  registry.root = { title: '', parent: null, config: {}, beforeEach: [], afterEach: [], tests: [] };
  registry.currentSuite = registry.root;
  registry.tests = [];
  registry.fileCounts.clear();
}

function suiteChain(suite: Suite): Suite[] {
  const out: Suite[] = [];
  for (let s: Suite | null = suite; s; s = s.parent) out.unshift(s);
  return out;
}

export function testConfigFor(test: TestDef, globalUse: any = {}): TestConfig {
  const out: TestConfig = { ...globalUse };
  for (const s of suiteChain(test.suite)) Object.assign(out, s.config);
  return out;
}

function currentTestOrNull() {
  return state.currentTest;
}

function testFn(title: string, fn: Function) {
  const file = registry.currentFile;
  const index = registry.fileCounts.get(file) ?? 0;
  registry.fileCounts.set(file, index + 1);
  const suite = registry.currentSuite;
  const titles: string[] = [];
  for (let s: Suite | null = suite; s; s = s.parent) if (s.title) titles.unshift(s.title);
  titles.push(title);
  const def: TestDef = { id: `${file}::${index}`, file, index, title, titlePath: titles, fn, suite };
  suite.tests.push(def);
  registry.tests.push(def);
  return def;
}

export const test: any = function (title: string, fn: Function) {
  return testFn(title, fn);
};

test.describe = function (title: string, fn: Function) {
  const parent = registry.currentSuite;
  const suite: Suite = { title, parent, config: {}, beforeEach: [], afterEach: [], tests: [] };
  registry.currentSuite = suite;
  try {
    fn();
  } finally {
    registry.currentSuite = parent;
  }
};
test.describe.skip = function (title: string, fn: Function) {
  const parent = registry.currentSuite;
  const suite: Suite = { title, parent, config: {}, beforeEach: [], afterEach: [], tests: [] };
  registry.currentSuite = suite;
  const before = registry.tests.length;
  try {
    fn();
  } finally {
    registry.currentSuite = parent;
  }
  for (const t of registry.tests.slice(before)) t.titlePath.unshift('__skip__');
};
test.describe.only = test.describe;
test.describe.configure = () => {};
test.use = function (opts: TestConfig) {
  Object.assign(registry.currentSuite.config, opts);
};
test.beforeEach = function (fn: Function) {
  registry.currentSuite.beforeEach.push(fn);
};
test.afterEach = function (fn: Function) {
  registry.currentSuite.afterEach.push(fn);
};
test.beforeAll = function (_fn: Function) {};
test.afterAll = function (_fn: Function) {};
test.skip = function (condition?: any, description?: string) {
  const cur = currentTestOrNull();
  if (cur) {
    if (condition === undefined || condition) throw new SkipSignal(description ?? '');
    return;
  }
  if (typeof condition === 'string' && typeof description === 'function') {
    const def = testFn(condition, description);
    def.titlePath.unshift('__skip__');
  }
};
test.slow = function (condition = true) {
  const cur = currentTestOrNull();
  if (cur && condition) {
    cur.slow = true;
    cur.onSlow?.();
  }
};
test.fail = function () {};
test.only = test;
test.fixme = test.skip;
test.step = async function (_title: string, fn: Function) { return fn(); };
test.info = function () {
  return { annotations: [], attach: async () => {}, timeout: state.defaultTimeoutMs };
};
test.setTimeout = function (ms: number) {
  if (state.currentTest) {
    state.defaultTimeoutMs = ms;
  }
};
test.expect = expect;

export function effectiveBeforeEach(test: TestDef): Function[] {
  return suiteChain(test.suite).flatMap((s) => s.beforeEach);
}

export function effectiveAfterEach(test: TestDef): Function[] {
  const chain = suiteChain(test.suite).reverse();
  return chain.flatMap((s) => s.afterEach);
}

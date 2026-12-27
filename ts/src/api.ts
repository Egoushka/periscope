// The @playwright/test surface his suites use, over the JSON-line RPC to periscope-test.

import { createReadStream } from 'node:fs';
import { copyFile, mkdir, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, resolve } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { Clock, type ClockStep } from './clock.ts';
import { inputFiles, waitForEvent, type InputFile } from './events.ts';
import { read, shape, socketMatcher, type Message, type WebSocketServerSide } from './sockets.ts';
import { PeriscopeError, SkipSignal, requireRpc, state } from './state.ts';

const pagesById = new Map<string, Page>();
const contextsById = new Map<string, Context>();
let routerInstalled = new WeakSet<object>();

function cookieDomainMatches(domain: string, host: string) {
  const d = domain.startsWith('.') ? domain.slice(1) : domain;
  return host === d || host.endsWith('.' + d);
}

function normalizeCookieOut(c: any) {
  const out = { ...c };
  if (out.expires === null || out.expires === undefined) out.expires = -1;
  return out;
}

function filterCookies(cookies: any[], urls: string[]) {
  const now = Date.now() / 1000;
  return cookies.filter((c) => {
    if (!(c.expires === undefined || c.expires === null || c.expires < 0 || c.expires > now)) return false;
    return urls.some((u) => {
      try {
        const url = new URL(u);
        if (c.secure && url.protocol !== 'https:') return false;
        if (!cookieDomainMatches(String(c.domain ?? ''), url.hostname)) return false;
        const path = String(c.path || '/');
        if (!(url.pathname === path || url.pathname.startsWith(path.endsWith('/') ? path : path + '/'))) return false;
        return true;
      } catch {
        return false;
      }
    });
  });
}

async function resolveStorageState(input: any): Promise<{ cookies: any[]; origins: any[] }> {
  if (!input) return { cookies: [], origins: [] };
  if (typeof input === 'string') {
    const { readFile } = await import('node:fs/promises');
    const raw = await readFile(resolve(input), 'utf8');
    const parsed = JSON.parse(raw);
    return { cookies: parsed.cookies ?? [], origins: parsed.origins ?? [] };
  }
  return { cookies: input.cookies ?? [], origins: input.origins ?? [] };
}

function toDriverStorageState(state: any) {
  return {
    cookies: (state.cookies ?? []).map((c: any) => ({
      ...c,
      expires: typeof c.expires === 'number' && c.expires > 0 ? c.expires : null,
    })),
    origins: (state.origins ?? []).map((o: any) => ({
      origin: String(o.origin ?? ''),
      localStorage: Array.isArray(o.localStorage)
        ? o.localStorage.map((e: any) => (Array.isArray(e) ? [String(e[0]), String(e[1])] : [String(e.name), String(e.value)]))
        : [],
      ...(o.indexedDB !== undefined ? { indexedDb: o.indexedDB } : o.indexedDb !== undefined ? { indexedDb: o.indexedDb } : {}),
    })),
  };
}

function toPlaywrightStorageState(state: any) {
  return {
    cookies: (state.cookies ?? []).map(normalizeCookieOut),
    origins: (state.origins ?? []).map((o: any) => ({
      origin: String(o.origin ?? ''),
      localStorage: (Array.isArray(o.localStorage) ? o.localStorage : []).map((e: any) =>
        Array.isArray(e) ? { name: String(e[0]), value: String(e[1]) } : { name: String(e.name), value: String(e.value) }),
    })),
  };
}

export function installEventRouter(rpc: any) {
  if (routerInstalled.has(rpc)) return;
  routerInstalled.add(rpc);
  rpc.onEvent((msg: any) => {
    if (!msg || !msg.page) return;
    if (msg.event === 'context.page') {
      void contextsById.get(msg.context)?._onOpened(msg);
      return;
    }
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
  _resourceType: string;
  _raw: any;
  constructor(raw: any) {
    this._url = raw.url ?? '';
    this._method = raw.method ?? 'GET';
    this._headers = {};
    for (const [k, v] of Object.entries(raw.headers ?? {})) this._headers[k.toLowerCase()] = String(v);
    this._postData = raw.postData ?? null;
    this._resourceType = String(raw.resourceType ?? '');
    this._raw = raw;
  }
  url() { return this._url; }
  method() { return this._method; }
  headers() { return this._headers; }
  postData() { return this._postData; }
  postDataJSON() { return this._postData ? JSON.parse(this._postData) : null; }
  resourceType() { return this._resourceType; }
  async sizes() {
    const s = this._raw?.sizes ?? {};
    return {
      requestBodySize: Number(s.requestBodySize ?? 0),
      requestHeadersSize: Number(s.requestHeadersSize ?? 0),
      responseBodySize: Number(s.responseBodySize ?? 0),
      responseHeadersSize: Number(s.responseHeadersSize ?? 0),
    };
  }
}

export class Response {
  _url: string;
  _status: number;
  _headers: Record<string, string>;
  _requestId: string;
  _page: Page | null;
  constructor(raw: any, page: Page | null = null) {
    this._url = raw.url ?? '';
    this._status = raw.status ?? 0;
    this._headers = {};
    for (const [k, v] of Object.entries(raw.headers ?? {})) this._headers[k.toLowerCase()] = String(v);
    this._requestId = String(raw.requestId ?? '');
    this._page = page;
  }
  url() { return this._url; }
  status() { return this._status; }
  headers() { return this._headers; }
  ok() { return this._status >= 200 && this._status < 300; }
  async body(): Promise<Buffer> {
    if (!this._page || !this._requestId) throw new Error('response.body: response has no page or request id');
    const r = await this._page._rpc().call('page.responseBody', { page: this._page.pageId, requestId: this._requestId });
    return Buffer.from(String(r.body ?? ''), r.base64Encoded ? 'base64' : 'utf8');
  }
  async text(): Promise<string> {
    return (await this.body()).toString('utf8');
  }
  async json(): Promise<any> {
    return JSON.parse(await this.text());
  }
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
      const r: { request: string } = await this._rpc.call('request.new', params);
      this._requestId = r.request;
      return r.request;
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

// As in Playwright, registering does nothing and says so in the console.
const BLOCK_SERVICE_WORKERS = "if (navigator.serviceWorker) navigator.serviceWorker.register = async () => { console.warn('Service Worker registration blocked by Periscope Test'); };";

export class Context {
  page?: Page;
  contextId: string;
  _rpcClient: any;
  _defaults: any;
  _pages: Set<Page>;
  _initScripts: Array<{ script: any; arg: any }>;
  _routes: Array<{ pattern: any; handler: Function }>;
  _socketRoutes: Array<{ matches: (url: string) => boolean; handler: Function }> = [];
  _apiRequest?: APIRequestContext;
  _browser?: Browser;
  _closed = false;
  _handlers: Map<string, Function[]> = new Map();
  _clockSteps: ClockStep[] = [];
  /** One clock for every page of the context, as in Playwright. */
  readonly clock = new Clock((step) => this._stepClock(step));
  constructor(source: Page | any, contextId: string, defaults: any = {}) {
    if (source && typeof source._rpc === 'function' && source.pageId) {
      this.page = source;
      this._rpcClient = source._rpc();
      this._pages = new Set([source]);
    } else {
      this._rpcClient = source;
      this._pages = new Set();
    }
    this.contextId = contextId;
    this._defaults = defaults ?? {};
    this._initScripts = [];
    this._routes = [];
    if (this._defaults.serviceWorkers === 'block') this._initScripts.push({ script: BLOCK_SERVICE_WORKERS, arg: undefined });
  }
  _rpc() {
    return this._rpcClient ?? this.page?._rpc();
  }
  get request(): APIRequestContext {
    if (!this._apiRequest) {
      this._apiRequest = new APIRequestContext(this._rpc(), { contextId: this.contextId, baseURL: this._defaults?.baseURL });
    }
    return this._apiRequest;
  }
  async cookies(urls?: string | string[]) {
    const r = await this._rpc().call('context.cookies', { context: this.contextId });
    let list = (r.cookies ?? []).map(normalizeCookieOut);
    const listUrls = urls === undefined ? [] : (Array.isArray(urls) ? urls : [urls]).map(String);
    if (listUrls.length) list = filterCookies(list, listUrls);
    return list;
  }
  async storageState(options: any = {}) {
    const r = await this._rpc().call('context.storageState', { context: this.contextId });
    const state = toPlaywrightStorageState(r.state ?? { cookies: [], origins: [] });
    if (options?.path) {
      await mkdir(dirname(String(options.path)), { recursive: true });
      await writeFile(String(options.path), JSON.stringify(state, null, 2));
    }
    return state;
  }
  async newCDPSession(page?: Page) {
    const target = page ?? this.page ?? [...this._pages][0];
    if (!target) throw new Error('context.newCDPSession: no page');
    return new CDPSession(target);
  }
  async newPage(): Promise<Page> {
    if (this._closed) throw new Error('context.newPage: context is closed');
    const r = await this._rpc().call('page.new', { context: this.contextId });
    const page = await Page._create(this._rpc(), r.page, this.contextId);
    page._context = this;
    page._baseURL = this._defaults?.baseURL ?? state.baseURL;
    this._pages.add(page);
    await this._furnish(page);
    this._emit('page', page);
    return page;
  }
  pages() { return [...this._pages]; }
  /** What the context promises every page it has. */
  async _furnish(page: Page) {
    if (this._defaults && Object.keys(this._defaults).length) await applyPageDefaults(page, this._defaults);
    if (this._clockSteps.length) await page._rpc().call('page.clock', { page: page.pageId, steps: this._clockSteps, past: true });
    for (const s of this._initScripts) await page.addInitScript(s.script, s.arg);
    for (const rt of this._routes) await page.route(rt.pattern, rt.handler);
    if (this._socketRoutes.length) await page._routeSockets();
    if (this._handlers.get('dialog')?.length) page._ensureListen('dialog');
  }
  /** A page of this context opened another. It is held, and some held pages answer nothing, so its set-up is collected
   * and sent along with the call that lets it go on. */
  async _onOpened(msg: any) {
    const rpc = this._rpc();
    const page = new Page(rpc, msg.page, this.contextId);
    page._context = this;
    page._baseURL = this._defaults?.baseURL ?? state.baseURL;
    this._pages.add(page);
    const calls: any[] = [];
    const collect = async (method: string, params: any) => { calls.push({ method, params }); return {}; };
    page._rpcClient = { call: collect, first: collect };
    try {
      for (const kind of BASE_EVENTS) page._ensureListen(kind);
      await this._furnish(page);
    } finally {
      page._rpcClient = rpc;
    }
    try {
      const r = await rpc.call('page.resume', { page: msg.page, calls });
      page._url = String(r.url || page._url);
      for (const e of r.failed ?? []) process.stderr.write(`periscope: setting up the page opened at ${page._url}: ${e.message}\n`);
    } catch (e: any) {
      if (this._closed) return;
      process.stderr.write(`periscope: a page opened by another page did not go on: ${e.message}\n`);
    }
    if (this._closed) return;
    this._emit('page', page);
    if (msg.opener) pagesById.get(msg.opener)?._emit('popup', page);
  }
  on(event: string, handler: Function) {
    if (!['page', 'close', 'dialog'].includes(event)) throw new PeriscopeError('unsupported', `context.on: event "${event}" is not supported; "page", "close" and "dialog" are`);
    this._handlers.set(event, [...(this._handlers.get(event) ?? []), handler]);
    if (event === 'dialog') for (const page of this._pages) page._ensureListen('dialog');
  }
  once(event: string, handler: Function) {
    const wrapped = (arg: any) => {
      this.off(event, wrapped);
      return handler(arg);
    };
    this.on(event, wrapped);
  }
  off(event: string, handler: Function) {
    this._handlers.set(event, (this._handlers.get(event) ?? []).filter((h) => h !== handler));
  }
  _emit(event: string, arg: any) {
    for (const h of this._handlers.get(event) ?? []) h(arg);
  }
  waitForEvent(event: string, optionsOrPredicate?: any): Promise<any> {
    return waitForEvent(this, 'context.waitForEvent', event, optionsOrPredicate, [this, 'context']);
  }
  async close() {
    if (this._closed) return;
    this._closed = true;
    const pages = [...this._pages];
    contextsById.delete(this.contextId);
    this._pages.clear();
    this._browser?._contexts?.delete(this);
    for (const page of pages) page._ended();
    await this._rpc().call('context.close', { context: this.contextId });
    this._emit('close', this);
  }
  async _stepClock(step: ClockStep) {
    this._clockSteps.push(step);
    const open = [...this._pages].filter((page) => !page._closed);
    await Promise.all(open.map((page) => page._rpc().call('page.clock', { page: page.pageId, steps: [step] })));
  }
  async addInitScript(script: any, arg?: any) {
    this._initScripts.push({ script, arg });
    for (const page of this._pages) if (!page._closed) await page.addInitScript(script, arg);
  }
  async route(pattern: any, handler: Function) {
    this._routes.push({ pattern, handler });
    for (const page of this._pages) if (!page._closed) await page.route(pattern, handler);
  }
  async routeWebSocket(url: string | RegExp | ((url: URL) => boolean), handler: (ws: WebSocketRoute) => unknown) {
    this._socketRoutes.unshift({ matches: socketMatcher(url, this._defaults?.baseURL ?? state.baseURL, globMatcher), handler });
    for (const page of this._pages) if (!page._closed) await page._routeSockets();
  }
  async unroute(pattern?: any, handler?: Function) {
    this._routes = this._routes.filter((r) => !(pattern === undefined || (r.pattern === pattern && (handler === undefined || r.handler === handler))));
    for (const page of this._pages) if (!page._closed) await page.unroute(pattern);
  }
  async setOffline(offline: boolean) {
    this._defaults = { ...this._defaults, offline };
    for (const page of this._pages) if (!page._closed) await page._setOffline(offline);
  }
  async emulateMedia(options: any = {}) {
    this._defaults = { ...this._defaults, ...options };
    for (const page of this._pages) {
      if (page._closed) continue;
      if (options.colorScheme) await page._setColorScheme(options.colorScheme);
      if (options.reducedMotion) await page._setReducedMotion(options.reducedMotion);
    }
  }
  async setExtraHTTPHeaders(headers: Record<string, string>) {
    this._defaults = { ...this._defaults, extraHTTPHeaders: { ...(this._defaults?.extraHTTPHeaders ?? {}), ...headers } };
    for (const page of this._pages) if (!page._closed) await page.setExtraHTTPHeaders(headers);
  }
  async setDefaultTimeout(timeout: number) { state.defaultTimeoutMs = timeout; }
  async setDefaultNavigationTimeout(timeout: number) { state.defaultTimeoutMs = timeout; }
}

export class Browser {
  _rpcClient: any;
  _contexts: Set<Context> = new Set();
  _testContexts: Set<Context> | null = null;
  _closed = false;
  _version = '';
  constructor(rpc: any) {
    this._rpcClient = rpc;
  }
  _rpc() { return this._rpcClient; }
  isConnected() { return !this._closed; }
  version() { return this._version; }
  contexts() { return [...this._contexts]; }
  async newContext(given: any = {}): Promise<Context> {
    const options = { ...(state.contextDefaults ?? {}), ...(given ?? {}) };
    if (![undefined, 'allow', 'block'].includes(options.serviceWorkers)) {
      throw new PeriscopeError('invalid', `browser.newContext: serviceWorkers: expected one of (allow|block), received ${show(options.serviceWorkers)}`);
    }
    const rpc = this._rpc();
    const r = await rpc.call('context.new', {});
    const ctx = new Context(rpc, r.context, options);
    installEventRouter(rpc);
    contextsById.set(r.context, ctx);
    await rpc.call('context.listen', { context: r.context, kind: 'page' });
    ctx._browser = this;
    this._contexts.add(ctx);
    this._testContexts?.add(ctx);
    if (Array.isArray(options?.permissions) && options.permissions.length) {
      await rpc.call('context.grantPermissions', { context: r.context, permissions: options.permissions });
    }
    if (options?.storageState) {
      const storage = await resolveStorageState(options.storageState);
      if ((storage.cookies?.length ?? 0) > 0 || (storage.origins?.length ?? 0) > 0) {
        await rpc.call('context.storageImport', { context: r.context, state: toDriverStorageState(storage) });
      }
    }
    return ctx;
  }
  async newPage(options?: any): Promise<Page> {
    const ctx = await this.newContext(options ?? {});
    return ctx.newPage();
  }
  async close() {
    if (this._closed) return;
    this._closed = true;
    for (const ctx of [...this._contexts]) {
      try { await ctx.close(); } catch {}
    }
    this._contexts.clear();
    try { await this._rpc().call('browser.close', {}); } catch {}
    try { await this._rpc().close?.(); } catch {}
  }
}

export async function applyPageDefaults(page: Page, opts: any = {}) {
  if (opts.viewport || opts.deviceScaleFactor !== undefined || opts.isMobile !== undefined || opts.screen) {
    const vp = opts.viewport ?? { width: 1280, height: 720 };
    await page._setViewport({
      ...page._viewport,
      width: vp.width,
      height: vp.height,
      deviceScaleFactor: opts.deviceScaleFactor ?? 1,
      mobile: opts.isMobile ?? false,
      screen: opts.screen ?? page._viewport.screen,
    });
  }
  if (opts.userAgent) await page._setUserAgent(opts.userAgent);
  if (opts.hasTouch !== undefined) await page._setTouch(!!opts.hasTouch);
  if (opts.colorScheme) await page._setColorScheme(opts.colorScheme);
  if (opts.reducedMotion) await page._setReducedMotion(opts.reducedMotion);
  if (opts.javaScriptEnabled === false) await page._setJavaScriptEnabled(false);
  if (opts.extraHTTPHeaders) await page.setExtraHTTPHeaders(opts.extraHTTPHeaders);
  if (opts.offline) await page._setOffline(true);
}

class Keyboard {
  page: Page;
  constructor(page: Page) { this.page = page; }
  async press(key: string) {
    await this.page._rpc().call('page.press', { page: this.page.pageId, key });
  }
  async down(key: string) {
    await this.page._rpc().call('page.keyDown', { page: this.page.pageId, key });
  }
  async up(key: string) {
    await this.page._rpc().call('page.keyUp', { page: this.page.pageId, key });
  }
  async type(text: string) {
    await this.page._rpc().call('page.keyboardType', { page: this.page.pageId, text });
  }
  async insertText(text: string) {
    await this.page._rpc().call('page.insertText', { page: this.page.pageId, text });
  }
}

export class CDPSession {
  page: Page;
  constructor(page: Page) { this.page = page; }
  async send(method: string, params: any = {}) {
    const r = await this.page._rpc().call('page.cdp', { page: this.page.pageId, method, params });
    return r.value;
  }
  async detach() {}
  on(_event: string, _handler: Function) {}
  off(_event: string, _handler: Function) {}
  once(_event: string, _handler: Function) {}
}

// ---- what a page's events hand out ------------------------------------------------------------------------------

export class Download {
  _page: Page;
  _guid: string;
  _url: string;
  _name: string;
  _end?: Promise<{ path?: string; failure?: string }>;

  constructor(page: Page, msg: any) {
    this._page = page;
    this._guid = String(msg.guid);
    this._url = String(msg.url ?? '');
    this._name = String(msg.suggestedFilename ?? '');
  }

  private _ended() {
    this._end ??= this._page._rpc().call('download.end', { context: this._page.contextId, guid: this._guid });
    return this._end!;
  }

  page(): Page { return this._page; }
  url(): string { return this._url; }
  suggestedFilename(): string { return this._name; }

  /** Where the finished file is until its context closes. */
  async path(): Promise<string> {
    const end = await this._ended();
    if (!end.path) throw new PeriscopeError('invalid', `download.path: the download failed: ${end.failure}`);
    return end.path;
  }
  async failure(): Promise<string | null> { return (await this._ended()).failure ?? null; }
  async saveAs(path: string): Promise<void> {
    const from = await this.path();
    await mkdir(dirname(resolve(path)), { recursive: true });
    await copyFile(from, path);
  }
  async createReadStream() { return createReadStream(await this.path()); }
  async cancel(): Promise<void> { await this._page._rpc().call('download.cancel', { context: this._page.contextId, guid: this._guid }); }
  async delete(): Promise<void> {
    const { path } = await this._ended();
    if (path) await rm(path, { force: true });
  }
  toString() { return `Download<${basename(this._name)}>`; }
}

export class FileChooser {
  _page: Page;
  _node: number;
  _multiple: boolean;

  constructor(page: Page, msg: any) {
    this._page = page;
    this._node = Number(msg.node);
    this._multiple = !!msg.multiple;
  }

  page(): Page { return this._page; }
  isMultiple(): boolean { return this._multiple; }
  element(): never {
    throw new PeriscopeError('unsupported', 'fileChooser.element: element handles are not supported; use a locator');
  }
  async setFiles(files: InputFile | InputFile[], _opts?: any): Promise<void> {
    const list = inputFiles(files);
    if (list.length > 1 && !this._multiple) throw new PeriscopeError('invalid', 'fileChooser.setFiles: this input takes one file (it has no `multiple`)');
    await this._page._rpc().call('filechooser.setFiles', { page: this._page.pageId, node: this._node, files: list });
  }
}

/** An open `alert`, `confirm`, `prompt` or `beforeunload`. The page stands still until it is accepted or dismissed. */
export class Dialog {
  _page: Page;
  _msg: any;
  _handled = false;

  constructor(page: Page, msg: any) {
    this._page = page;
    this._msg = msg;
  }

  page(): Page { return this._page; }
  type(): string { return String(this._msg.type); }
  message(): string { return String(this._msg.message ?? ''); }
  defaultValue(): string { return String(this._msg.defaultValue ?? ''); }

  accept(promptText?: string): Promise<void> { return this._answer('accept', { accept: true, promptText }); }
  dismiss(): Promise<void> { return this._answer('dismiss', { accept: false }); }

  private async _answer(how: string, answer: any): Promise<void> {
    if (this._handled) throw new PeriscopeError('invalid', `dialog.${how}: Cannot ${how} dialog which is already handled!`);
    this._handled = true;
    await this._page._rpc().call('page.handleDialog', { page: this._page.pageId, ...answer });
  }
}

export class WebSocketRoute {
  _page: Page;
  _document: number;
  _socket: string;
  _url: string;
  _protocols: string[];
  _connected = false;
  _gone = false;
  _queue: any[] = [];
  _sending?: Promise<void>;
  _pageMessage?: Function;
  _pageClose?: Function;
  _serverMessage?: Function;
  _serverClose?: Function;

  constructor(page: Page, document: number, message: any) {
    this._page = page;
    this._document = document;
    this._socket = message.socket;
    this._url = message.url;
    this._protocols = message.protocols ?? [];
  }

  url(): string { return this._url; }
  protocols(): string[] { return [...this._protocols]; }
  send(message: string | Uint8Array): void { void this._tell('toPage', shape(message)); }
  onMessage(handler: (message: Message) => unknown): void { this._pageMessage = handler; }
  onClose(handler: (code: number | undefined, reason: string | undefined) => unknown): void { this._pageClose = handler; }
  close(options: { code?: number; reason?: string } = {}): Promise<void> { return this._tell('closePage', options); }

  connectToServer(): WebSocketServerSide {
    if (this._connected) throw new Error('Already connected to the server');
    this._connected = true;
    void this._tell('connect');
    return {
      url: () => this._url,
      protocols: () => this.protocols(),
      send: (message) => void this._tell('toServer', shape(message)),
      onMessage: (handler) => { this._serverMessage = handler; },
      onClose: (handler) => { this._serverClose = handler; },
      close: (options = {}) => this._tell('closeServer', options),
      connectToServer: () => { throw new Error('connectToServer must be called on the page-side WebSocketRoute'); },
    };
  }

  /** In order: what is told while a call is under way goes together in the next one. */
  _tell(type: string, more: any = {}): Promise<void> {
    if (this._gone) return Promise.resolve();
    this._queue.push({ socket: this._socket, type, ...more });
    this._sending ??= (async () => {
      while (this._queue.length) {
        const messages = this._queue.splice(0);
        // Fails when the document has just gone, and the socket with it.
        await this._page._rpc().call('page.answerSockets', { page: this._page.pageId, document: this._document, messages }).catch(() => {});
      }
      this._sending = undefined;
    })();
    return this._sending;
  }

  async _handle(handler: Function) {
    await this._run(handler, this);
    if (!this._connected) await this._tell('open');
  }

  async _run(handler: Function, ...args: any[]) {
    try {
      await handler(...args);
    } catch (e: any) {
      process.stderr.write(`periscope: a handler of the WebSocket ${this._url} failed: ${e?.stack ?? e}\n`);
    }
  }

  _onReport(m: any) {
    if (m.type === 'pageMessage') {
      if (this._pageMessage) void this._run(this._pageMessage, read(m));
      else if (this._connected) void this._tell('toServer', { text: m.text, base64: m.base64 });
    } else if (m.type === 'serverMessage') {
      if (this._serverMessage) void this._run(this._serverMessage, read(m));
      else void this._tell('toPage', { text: m.text, base64: m.base64 });
    } else if (m.type === 'pageClose') {
      if (this._pageClose) void this._run(this._pageClose, m.code, m.reason);
      else void this._tell('closeServer', { code: m.code, reason: m.reason });
    } else if (m.type === 'serverClose') {
      if (this._serverClose) void this._run(this._serverClose, m.code, m.reason);
      else void this._tell('closePage', { code: m.code, reason: m.reason });
    }
  }

  /** The document, and the socket in it, no longer exist. */
  _end() {
    if (this._gone) return;
    this._gone = true;
    if (this._pageClose) void this._run(this._pageClose, undefined, undefined);
    if (this._serverClose) void this._run(this._serverClose, undefined, undefined);
  }
}

/** Text as a string, a binary frame as its bytes. */
function framePayload(msg: any): string | Buffer {
  return msg.opcode === 2 ? Buffer.from(msg.payload ?? '', 'base64') : msg.payload ?? '';
}

export class WebSocket {
  _page: Page;
  _requestId: string;
  _url: string;
  _closed = false;
  _handlers: Map<string, Function[]>;
  constructor(page: Page, requestId: string, url: string) {
    this._page = page;
    this._requestId = requestId;
    this._url = url;
    this._handlers = new Map();
  }
  url() { return this._url; }
  isClosed() { return this._closed; }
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
  _emit(event: string, arg?: any) {
    const list = this._handlers.get(event);
    if (list) for (const h of [...list]) h(arg);
  }
}

// Not a live reference to an object in the page: what the function returned, copied once. It has no properties to
// walk and cannot be handed back to `evaluate`.
function valueHandle(value: any) {
  return { asElement: () => null, jsonValue: async () => value, dispose: async () => {} };
}

class Mouse {
  page: Page;
  x = 0;
  y = 0;
  constructor(page: Page) { this.page = page; }
  async move(x: number, y: number, opts?: any) {
    const steps = Math.max(1, Math.floor(opts?.steps ?? 1));
    const sx = this.x;
    const sy = this.y;
    for (let i = 1; i <= steps; i++) {
      const nx = sx + ((x - sx) * i) / steps;
      const ny = sy + ((y - sy) * i) / steps;
      await this.page._rpc().call('page.mouseMove', { page: this.page.pageId, x: nx, y: ny });
    }
    this.x = x;
    this.y = y;
  }
  async down(opts?: any) {
    await this.page._rpc().call('page.mouseDown', { page: this.page.pageId, x: this.x, y: this.y, button: opts?.button ?? 'left' });
  }
  async up(opts?: any) {
    await this.page._rpc().call('page.mouseUp', { page: this.page.pageId, x: this.x, y: this.y, button: opts?.button ?? 'left' });
  }
  async click(x: number, y: number, opts?: { button?: string; clickCount?: number; delay?: number }) {
    await this.page._rpc().call('page.mouseClick', { page: this.page.pageId, x, y, button: opts?.button ?? 'left', clickCount: opts?.clickCount ?? 1, delay: opts?.delay ?? 0 });
    this.x = x;
    this.y = y;
  }
  async dblclick(x: number, y: number, opts?: { button?: string; delay?: number }) {
    await this.click(x, y, { ...opts, clickCount: 2 });
  }
  async wheel(deltaX: number, deltaY: number) {
    await this.page._rpc().call('page.mouseWheel', { page: this.page.pageId, deltaX, deltaY });
  }
}

class Frame {
  page: Page;
  _frameId: string | null;
  _url: string;
  _main: boolean;
  _detached = false;
  constructor(page: Page, frameId: string | null = null, url = '', main = false) {
    this.page = page;
    this._frameId = frameId;
    this._url = url;
    this._main = main;
  }
  async evaluate(fn: any, arg?: any) {
    if (this._main) return this.page.evaluate(fn, arg);
    return this.page._evaluateInFrame(this._frameId ?? '', fn, arg);
  }
  async evaluateHandle(fn: any, arg?: any) {
    return valueHandle(await this.evaluate(fn, arg));
  }
  url() { return this._main ? this.page._url : this._url; }
  isDetached() { return this._detached; }
}

export class Worker {
  _page: Page;
  _id: string;
  _url: string;
  constructor(page: Page, id: string, url: string) {
    this._page = page;
    this._id = id;
    this._url = url;
  }
  url() { return this._url; }
  async evaluate(fn: any, arg?: any) { return this._page.evaluate(fn, arg); }
  async evaluateHandle(fn: any, arg?: any) { return this._page.evaluateHandle(fn, arg); }
  async close() {}
  on() {}
  once() {}
  off() {}
}

// ---- Page and Locator --------------------------------------------------------------------------------------------

// What every page reports from the start.
const BASE_EVENTS = ['console', 'pageerror', 'request', 'navigation', 'worker'];
// Reported once something listens for it.
const LAZY_EVENTS = ['response', 'requestfinished', 'requestfailed', 'websocket', 'load', 'domcontentloaded', 'download', 'filechooser', 'dialog'];
const PAGE_EVENTS = ['console', 'pageerror', 'request', 'framenavigated', 'popup', 'close', ...LAZY_EVENTS];

export class Page {
  pageId: string;
  contextId: string;
  _context: Context;
  _keyboard: Keyboard;
  _mouse: Mouse;
  _handlers: Map<string, Function[]>;
  _routeHandlers: Array<{ pattern: any; handler: Function }>;
  _routeListening: boolean;
  _socketRoutes: Array<{ matches: (url: string) => boolean; handler: Function }> = [];
  _routedSockets: Map<string, WebSocketRoute> = new Map();
  _waiters: Array<{ predicate: Function; resolve: Function; reject: Function; timer: any }>;
  _rpcClient: any;
  _listened: Set<string>;
  _pendingListens: Promise<void>[];
  _websockets: Map<string, WebSocket>;
  _viewport: any;
  _baseURL: string | undefined;
  _closed = false;
  _url = '';
  _mainFrame: Frame;
  _childFrames: Map<string, Frame>;
  _workers: Map<string, Worker>;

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
    this._listened = new Set();
    this._pendingListens = [];
    this._websockets = new Map();
    this._viewport = { width: 1280, height: 720, deviceScaleFactor: 1, mobile: false };
    this._childFrames = new Map();
    this._workers = new Map();
    this._mainFrame = new Frame(this, null, '', true);
    pagesById.set(pageId, this);
  }

  static async _create(rpc: any, pageId: string, contextId: string): Promise<Page> {
    const page = new Page(rpc, pageId, contextId);
    for (const kind of BASE_EVENTS) {
      await rpc.call('page.listen', { page: pageId, kind });
      page._listened.add(kind);
    }
    try {
      const u = await rpc.call('page.url', { page: pageId });
      page._url = String(u.url ?? '');
    } catch {}
    try {
      const w = await rpc.call('page.workers', { page: pageId });
      for (const item of w.workers ?? []) {
        const id = String(item.id ?? item.url ?? '');
        page._workers.set(id, new Worker(page, id, String(item.url ?? '')));
      }
    } catch {}
    return page;
  }

  _rpc() { return this._rpcClient; }
  context() { return this._context; }
  get clock() { return this._context.clock; }
  get request() { return this._context.request; }
  get keyboard() { return this._keyboard; }
  get mouse() { return this._mouse; }
  mainFrame() { return this._mainFrame; }
  frames() { return [this._mainFrame, ...this._childFrames.values()]; }
  workers() { return [...this._workers.values()]; }
  viewportSize() {
    return { width: Number(this._viewport.width), height: Number(this._viewport.height) };
  }

  _ensureListen(kind: string) {
    if (this._listened.has(kind)) return;
    this._listened.add(kind);
    const pending = this._rpc().first('page.listen', { page: this.pageId, kind }).then(() => {});
    this._pendingListens.push(pending);
    void pending.catch(() => {});
  }

  on(event: string, handler: Function) {
    const list = this._handlers.get(event) ?? [];
    list.push(handler);
    this._handlers.set(event, list);
    if (LAZY_EVENTS.includes(event)) this._ensureListen(event);
  }

  waitForEvent(event: string, optionsOrPredicate?: any): Promise<any> {
    if (!PAGE_EVENTS.includes(event)) return Promise.reject(new PeriscopeError('unsupported', `page.waitForEvent: event "${event}" is not supported; these are: ${PAGE_EVENTS.join(', ')}`));
    if (this._closed) return Promise.reject(new PeriscopeError('closed', 'page.waitForEvent: the page is closed'));
    return waitForEvent(this, 'page.waitForEvent', event, optionsOrPredicate, [this, 'page']);
  }

  isClosed() { return this._closed; }

  /** The page is gone, whoever closed it. */
  _ended() {
    if (this._closed) return;
    this._closed = true;
    pagesById.delete(this.pageId);
    this._context?._pages?.delete(this);
    this._endSockets(null);
    this._emit('close', this);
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
    if (kind === 'wsroute') {
      this._onSocketReport(msg.document, msg.message);
      return;
    }
    if (kind === 'route') {
      void this._onRoute(msg);
      return;
    }
    if (kind === 'navigation') {
      const main = msg.main !== false;
      const frameId = msg.frameId ? String(msg.frameId) : null;
      let frame: Frame;
      if (main || !frameId) {
        frame = this._mainFrame;
        if (frameId) this._mainFrame._frameId = frameId;
        if (msg.url !== undefined) this._url = String(msg.url ?? '');
      } else {
        let found = this._childFrames.get(frameId);
        if (!found) {
          found = new Frame(this, frameId, String(msg.url ?? ''));
          this._childFrames.set(frameId, found);
        }
        if (msg.url !== undefined) found._url = String(msg.url ?? '');
        frame = found;
      }
      if (msg.detached) {
        frame._detached = true;
        if (frameId) this._childFrames.delete(frameId);
      }
      this._emit('framenavigated', frame);
      return;
    }
    if (kind === 'worker') {
      const id = String(msg.workerId ?? msg.id ?? msg.url ?? '');
      if (msg.action === 'destroyed') this._workers.delete(id);
      else {
        const existing = this._workers.get(id);
        if (existing) existing._url = String(msg.url ?? existing._url);
        else this._workers.set(id, new Worker(this, id, String(msg.url ?? '')));
      }
      return;
    }
    if (kind === 'closed') {
      this._ended();
    } else if (kind === 'download') {
      this._emit(kind, new Download(this, msg));
    } else if (kind === 'filechooser') {
      this._emit(kind, new FileChooser(this, msg));
    } else if (kind === 'dialog') {
      this._onDialog(new Dialog(this, msg));
    } else if (kind === 'load' || kind === 'domcontentloaded') {
      this._emit(kind, this);
    } else if (kind === 'console') {
      const location = {
        url: msg.url ?? '',
        lineNumber: Number(msg.lineNumber ?? 0),
        columnNumber: Number(msg.columnNumber ?? 0),
      };
      const m = { type: () => msg.type, text: () => msg.text, location: () => location };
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
    } else if (kind === 'response') {
      this._emit('response', new Response(msg, this));
    } else if (kind === 'requestfinished' || kind === 'requestfailed') {
      this._emit(kind, new Request(msg));
    } else if (kind === 'websocket') {
      const id = String(msg.requestId ?? '');
      if (msg.action === 'created') {
        const ws = new WebSocket(this, id, String(msg.url ?? ''));
        this._websockets.set(id, ws);
        this._emit('websocket', ws);
        return;
      }
      const ws = this._websockets.get(id);
      if (!ws) return;
      if (msg.action === 'framesent') ws._emit('framesent', { payload: framePayload(msg) });
      else if (msg.action === 'framereceived') ws._emit('framereceived', { payload: framePayload(msg) });
      else if (msg.action === 'close') {
        ws._closed = true;
        ws._emit('close');
        this._websockets.delete(id);
      } else if (msg.action === 'socketerror') ws._emit('socketerror', String(msg.error ?? ''));
    }
  }

  _onDialog(dialog: Dialog) {
    const heard = this._handlers.get('dialog')?.length || this._context._handlers.get('dialog')?.length;
    if (heard) {
      this._context._emit('dialog', dialog);
      this._emit('dialog', dialog);
      return;
    }
    void (dialog.type() === 'beforeunload' ? dialog.accept() : dialog.dismiss()).catch(() => {});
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

  /** Only for WebSockets created after this. */
  async routeWebSocket(url: string | RegExp | ((url: URL) => boolean), handler: (ws: WebSocketRoute) => unknown) {
    this._socketRoutes.unshift({ matches: socketMatcher(url, this._baseURL ?? state.baseURL, globMatcher), handler });
    await this._routeSockets();
  }

  async _routeSockets() {
    if (this._listened.has('wsroute')) return;
    this._listened.add('wsroute');
    await this._rpc().first('page.listen', { page: this.pageId, kind: 'wsroute' });
  }

  _onSocketReport(document: number | null, m: any) {
    if (m.type === 'gone') {
      this._endSockets(document);
      return;
    }
    const key = `${document}/${m.socket}`;
    if (m.type !== 'created') {
      this._routedSockets.get(key)?._onReport(m);
      return;
    }
    const socket = new WebSocketRoute(this, document!, m);
    const route = [...this._socketRoutes, ...this._context._socketRoutes].find((r) => r.matches(m.url));
    if (!route) {
      void socket._tell('passthrough');
      return;
    }
    this._routedSockets.set(key, socket);
    void socket._handle(route.handler);
  }

  /** `null` is every document of the page. */
  _endSockets(document: number | null) {
    for (const [key, socket] of this._routedSockets) {
      if (document !== null && socket._document !== document) continue;
      this._routedSockets.delete(key);
      socket._end();
    }
  }

  async unroute(pattern?: any) {
    this._routeHandlers = pattern === undefined ? [] : this._routeHandlers.filter((h) => h.pattern !== pattern);
    const patterns: string[] = [];
    for (const h of this._routeHandlers) {
      const p = cdpPattern(h.pattern);
      if (!patterns.includes(p)) patterns.push(p);
    }
    await this._rpc().call('page.routePatterns', { page: this.pageId, patterns });
  }

  async goto(url: string, _opts?: any): Promise<Response | null> {
    if (this._pendingListens.length) await Promise.all(this._pendingListens);
    let target = url;
    const baseURL = this._baseURL ?? state.baseURL;
    if (baseURL && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(url)) {
      target = new URL(url, baseURL).href;
    }
    const r = await this._rpc().call('page.goto', { page: this.pageId, url: target });
    if (typeof r.url === 'string') this._url = r.url;
    return r.response ? new Response(r.response, this) : null;
  }

  async reload(_opts?: any) {
    if (this._pendingListens.length) await Promise.all(this._pendingListens);
    const r = await this._rpc().call('page.reload', { page: this.pageId });
    if (typeof r.url === 'string') this._url = r.url;
  }

  async goBack(_opts?: any) {
    const r = await this._rpc().call('page.goBack', { page: this.pageId });
    if (typeof r.url === 'string') this._url = r.url;
    return r.response ? new Response(r.response, this) : null;
  }

  async goForward(_opts?: any) {
    const r = await this._rpc().call('page.goForward', { page: this.pageId });
    if (typeof r.url === 'string') this._url = r.url;
    return r.response ? new Response(r.response, this) : null;
  }

  url() {
    return this._url;
  }

  async _evaluateInFrame(frameId: string, fn: any, arg?: any) {
    if (typeof fn === 'string') {
      const r = await this._rpc().call('page.frameEvaluate', { page: this.pageId, frameId, function: fn, expression: true });
      return r.value;
    }
    const params: any = { page: this.pageId, frameId, function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._rpc().call('page.frameEvaluate', params);
    return r.value;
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
    return valueHandle(await this.evaluate(fn, arg));
  }

  waitForTimeout(ms: number) {
    return new Promise<void>((r) => setTimeout(r, ms));
  }

  async waitForFunction(pageFunction: any, arg?: any, options: any = {}) {
    const timeoutMs = typeof options === 'number' ? options : options?.timeout ?? 30000;
    const deadline = Date.now() + timeoutMs;
    let lastError: any;
    for (;;) {
      try {
        const value = await this.evaluate(pageFunction, arg);
        if (value) return value;
        lastError = undefined;
      } catch (e) {
        lastError = e;
      }
      if (Date.now() >= deadline) {
        if (lastError) throw lastError;
        throw new Error(`page.waitForFunction: Timeout ${timeoutMs}ms exceeded.`);
      }
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  async waitForURL(url: any, options: any = {}) {
    const timeoutMs = typeof options === 'number' ? options : options?.timeout ?? 30000;
    const deadline = Date.now() + timeoutMs;
    const match = typeof url === 'string' ? globMatcher(url) : url instanceof RegExp ? (u: string) => url.test(u) : typeof url === 'function' ? (u: string) => !!url(new URL(u)) : () => false;
    for (;;) {
      const current = await this.url();
      if (match(current)) return;
      if (Date.now() >= deadline) throw new Error(`page.waitForURL: Timeout ${timeoutMs}ms exceeded.\nURL: ${current}`);
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  async setContent(html: string, opts?: { waitUntil?: 'load' | 'domcontentloaded' | 'networkidle' | 'commit'; timeout?: number }) {
    const params: any = { page: this.pageId, html, state: opts?.waitUntil ?? 'load' };
    if (opts?.timeout !== undefined) params.timeoutMs = opts.timeout;
    await this._rpc().call('page.setContent', params);
  }

  async waitForLoadState(stateName = 'load', opts?: any) {
    const params: any = { page: this.pageId, state: stateName };
    if (opts?.timeout !== undefined) params.timeoutMs = opts.timeout;
    await this._rpc().call('page.waitForLoadState', params);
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

  waitForRequest(predicate: any, options: any = {}): Promise<Request> {
    const pred = typeof predicate === 'function'
      ? predicate
      : predicate instanceof RegExp
        ? (r: Request) => predicate.test(r.url())
        : (r: Request) => r.url() === predicate;
    const timeoutMs = options?.timeout ?? Math.max(state.defaultTimeoutMs, 30000);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const i = this._waiters.findIndex((w) => w.resolve === resolve);
        if (i >= 0) this._waiters.splice(i, 1);
        reject(new Error('page.waitForRequest: timeout'));
      }, timeoutMs);
      this._waiters.push({ predicate: pred, resolve, reject, timer });
    });
  }

  waitForResponse(predicate: any, options: any = {}): Promise<Response> {
    const pred = typeof predicate === 'function'
      ? predicate
      : predicate instanceof RegExp
        ? (r: Response) => predicate.test(r.url())
        : (r: Response) => r.url() === predicate;
    this._ensureListen('response');
    const timeoutMs = options?.timeout ?? Math.max(state.defaultTimeoutMs, 30000);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.off('response', handler);
        reject(new Error('page.waitForResponse: timeout'));
      }, timeoutMs);
      const handler = (r: Response) => {
        let ok = false;
        try {
          ok = !!pred(r);
        } catch {}
        if (!ok) return;
        clearTimeout(timer);
        this.off('response', handler);
        resolve(r);
      };
      this.on('response', handler);
    });
  }

  async close() {
    if (this._closed) return;
    await this._rpc().call('page.close', { page: this.pageId });
    this._ended();
  }

  async setViewportSize(viewport: { width: number; height: number }) {
    await this._setViewport({ ...this._viewport, width: viewport.width, height: viewport.height });
  }

  async _setViewport(opts: any) {
    this._viewport = { ...this._viewport, ...opts };
    const v = this._viewport;
    const params: any = {
      page: this.pageId,
      width: v.width,
      height: v.height,
      deviceScaleFactor: v.deviceScaleFactor ?? 1,
      mobile: !!v.mobile,
    };
    if (v.screen?.width && v.screen?.height) {
      params.screenWidth = v.screen.width;
      params.screenHeight = v.screen.height;
    }
    await this._rpc().call('page.setViewport', params);
  }

  async _setUserAgent(userAgent: string) {
    await this._rpc().call('page.setUserAgent', { page: this.pageId, userAgent });
  }

  async _setTouch(enabled: boolean) {
    await this._rpc().call('page.setTouch', { page: this.pageId, enabled });
  }

  async _setColorScheme(scheme: string) {
    await this._rpc().call('page.setColorScheme', { page: this.pageId, scheme });
  }

  async _setReducedMotion(value: string) {
    await this._rpc().call('page.setReducedMotion', { page: this.pageId, value });
  }

  async _setJavaScriptEnabled(enabled: boolean) {
    await this._rpc().call('page.setJavaScriptEnabled', { page: this.pageId, enabled });
  }

  async _setOffline(offline: boolean) {
    await this._rpc().call('page.setOffline', { page: this.pageId, offline });
  }

  async setExtraHTTPHeaders(headers: Record<string, string>) {
    await this._rpc().call('page.setExtraHeaders', { page: this.pageId, headers });
  }

  async emulateMedia(options: any = {}) {
    if (options.colorScheme) await this._setColorScheme(options.colorScheme);
    if (options.reducedMotion) await this._setReducedMotion(options.reducedMotion);
  }

  async click(selector: string, opts?: any) { await this.locator(selector).click(opts); }
  async dblclick(selector: string, opts?: any) { await this.locator(selector).dblclick(opts); }
  async dragAndDrop(source: string, target: string, opts?: any) { await this.locator(source).dragTo(this.locator(target), opts); }
  async hover(selector: string, opts?: any) { await this.locator(selector).hover(opts); }
  async tap(selector: string, opts?: any) { await this.locator(selector).tap(opts); }
  async dispatchEvent(selector: string, type: string, eventInit?: any, opts?: any) {
    await this.locator(selector).dispatchEvent(type, eventInit, opts);
  }
  async innerHTML(selector: string, opts?: any) { return this.locator(selector).innerHTML(opts); }
  async isHidden(selector: string) { return this.locator(selector).isHidden(); }
  async isEnabled(selector: string, opts?: any) { return this.locator(selector).isEnabled(opts); }
  async isDisabled(selector: string, opts?: any) { return this.locator(selector).isDisabled(opts); }
  async isEditable(selector: string, opts?: any) { return this.locator(selector).isEditable(opts); }
  async fill(selector: string, value: string, opts?: any) { await this.locator(selector).fill(value, opts); }
  async check(selector: string, opts?: any) { await this.locator(selector).check(opts); }
  async setInputFiles(selector: string, files: InputFile | InputFile[], opts?: any) { await this.locator(selector).setInputFiles(files, opts); }
  async uncheck(selector: string, opts?: any) { await this.locator(selector).uncheck(opts); }
  async inputValue(selector: string, opts?: any) { return this.locator(selector).inputValue(opts); }
  async textContent(selector: string, opts?: any) { return this.locator(selector).textContent(opts); }
  async innerText(selector: string, opts?: any) { return this.locator(selector).innerText(opts); }
  async getAttribute(selector: string, name: string, opts?: any) { return this.locator(selector).getAttribute(name, opts); }
  async isVisible(selector: string, opts?: any) { return this.locator(selector).isVisible(opts); }
  async isChecked(selector: string, opts?: any) { return this.locator(selector).isChecked(opts); }
  async selectOption(selector: string, values: any, opts?: any) { return this.locator(selector).selectOption(values, opts); }
  async waitForSelector(selector: string, opts?: any) { await this.locator(selector).waitFor(opts); return this.locator(selector); }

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
  frameLocator(selector: string): FrameLocator { return this.locator(selector).contentFrame(); }
}

// Playwright reads `timeout: 0` as no limit; a day is longer than any test.
const NO_LIMIT_MS = 86_400_000;

function pointerParams(opts?: any): any {
  const params: any = {};
  for (const key of ['modifiers', 'button', 'clickCount', 'position', 'force', 'trial']) {
    if (opts?.[key] !== undefined) params[key] = opts[key];
  }
  if (opts?.delay !== undefined) params.delayMs = opts.delay;
  return params;
}

export class Locator {
  _page: Page;
  steps: any[];
  constructor(page: Page, steps: any[]) {
    this._page = page;
    this.steps = steps;
  }

  page(): Page { return this._page; }

  get _loc() {
    return { page: this._page.pageId, steps: this.steps };
  }

  private async _act(method: string, params: any = {}, opts?: any) {
    if (opts?.timeout !== undefined) params = { ...params, timeoutMs: opts.timeout === 0 ? NO_LIMIT_MS : opts.timeout };
    // Inside a test the limit follows the test's own, which `test.setTimeout` may have moved.
    const timeoutMs = params?.timeoutMs ?? (state.currentTest ? state.actionTimeoutMs : undefined);
    return this._page._rpc().call(`locator.${method}`, { locator: this._loc, ...params, timeoutMs });
  }

  locator(selector: string, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'css', selector }, ...(opts ? filterSteps(this, opts) : [])]);
  }
  getByRole(role: string, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, roleStep(role, opts)]);
  }
  getByText(text: any, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'text', text: userText(text, !!opts?.exact) }]);
  }
  getByLabel(text: any, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'label', text: userText(text, !!opts?.exact) }]);
  }
  getByPlaceholder(text: any, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'placeholder', text: userText(text, !!opts?.exact) }]);
  }
  getByTitle(text: any, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'title', text: userText(text, !!opts?.exact) }]);
  }
  getByAltText(text: any, opts?: any): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'alt', text: userText(text, !!opts?.exact) }]);
  }
  getByTestId(id: string): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'testId', id }]);
  }
  first(): Locator { return this.nth(0); }
  last(): Locator { return this.nth(-1); }
  nth(index: number): Locator { return new Locator(this._page, [...this.steps, { kind: 'nth', index }]); }
  filter(opts: any): Locator { return new Locator(this._page, [...this.steps, ...filterSteps(this, opts)]); }
  or(other: Locator): Locator {
    return new Locator(this._page, [{ kind: 'or', left: this.steps, right: other.steps }]);
  }

  and(other: Locator): Locator {
    return new Locator(this._page, [...this.steps, { kind: 'and', right: other.steps }]);
  }

  frameLocator(selector: string): FrameLocator { return this.locator(selector).contentFrame(); }
  contentFrame(): FrameLocator { return new FrameLocator(this); }

  async click(opts?: any) { await this._act('click', pointerParams(opts), opts); }
  async dblclick(opts?: any) { await this._act('click', { ...pointerParams(opts), clickCount: 2 }, opts); }
  async dragTo(target: Locator, opts: any = {}) {
    if (target._page !== this._page) throw new PeriscopeError('invalid', 'locator.dragTo: the target is on another page');
    const params: any = { target: target._loc };
    for (const key of ['sourcePosition', 'targetPosition', 'steps', 'force', 'trial']) if (opts[key] !== undefined) params[key] = opts[key];
    await this._act('dragTo', params, opts);
  }
  async hover(opts?: any) { await this._act('hover', pointerParams(opts), opts); }
  async tap(opts?: any) { await this._act('tap', pointerParams(opts), opts); }
  async blur(opts?: any) { await this._act('blur', {}, opts); }
  async selectText(opts?: any) { await this._act('selectText', {}, opts); }
  async dispatchEvent(type: string, eventInit?: any, opts?: any) {
    await this._act('dispatchEvent', { type, init: eventInit ?? null }, opts);
  }
  async innerHTML(opts?: any): Promise<string> { return (await this._act('innerHTML', {}, opts)).value ?? ''; }
  async isEnabled(opts?: any): Promise<boolean> { return !!(await this._act('isEnabled', {}, opts)).value; }
  async isDisabled(opts?: any): Promise<boolean> { return !!(await this._act('isDisabled', {}, opts)).value; }
  async isEditable(opts?: any): Promise<boolean> { return !!(await this._act('isEditable', {}, opts)).value; }
  async isHidden(): Promise<boolean> { return !(await this.isVisible()); }
  async fill(text: string, opts?: any) { await this._act('fill', { text }, opts); }
  async type(text: string, opts?: any) { await this._act('type', { text }, opts); }
  async press(key: string, opts?: any) { await this._act('press', { key }, opts); }
  async check(opts?: any) { await this._act('check', {}, opts); }
  async setInputFiles(files: InputFile | InputFile[], opts?: any) { await this._act('setInputFiles', { files: inputFiles(files) }, opts); }
  async uncheck(opts?: any) { await this._act('uncheck', {}, opts); }
  async setChecked(checked: boolean, opts?: any) { await this._act('setChecked', { checked }, opts); }
  async selectOption(values: any, opts?: any) {
    const list = Array.isArray(values) ? values : [values];
    const passed = list.map((v) => {
      if (v !== null && typeof v === 'object') {
        const out: any = {};
        if (v.value !== undefined) out.value = String(v.value);
        if (v.label !== undefined) out.label = String(v.label);
        if (v.index !== undefined) out.index = Number(v.index);
        return out;
      }
      return String(v);
    });
    const r = await this._act('selectOption', { values: passed }, opts);
    return r.values ?? [];
  }
  async textContent(opts?: any) {
    const r = await this._act('textContent', {}, opts);
    return r.value ?? null;
  }
  async innerText(opts?: any) {
    const r = await this._act('innerText', {}, opts);
    return r.value ?? '';
  }
  async getAttribute(name: string, opts?: any) {
    const r = await this._act('getAttribute', { name }, opts);
    return r.value ?? null;
  }
  async inputValue(opts?: any) {
    const r = await this._act('inputValue', {}, opts);
    return r.value ?? '';
  }
  async isVisible(_opts?: any) {
    const r = await this._act('isVisible');
    return !!r.value;
  }
  async isChecked(opts?: any) {
    const r = await this._act('isChecked', {}, opts);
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
  async allTextContents(): Promise<string[]> {
    const r = await this.evaluateAll((els: Element[]) => els.map((e) => e.textContent ?? ''));
    return (r ?? []).map(String);
  }
  async allInnerTexts(): Promise<string[]> {
    const r = await this.evaluateAll((els: Element[]) => els.map((e) => (e as HTMLElement).innerText ?? ''));
    return (r ?? []).map(String);
  }
  async evaluate(fn: any, arg?: any, opts?: any) {
    const params: any = { function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._act('evaluate', params, opts);
    return r.value;
  }
  async evaluateHandle(fn: any, arg?: any, opts?: any) {
    return valueHandle(await this.evaluate(fn, arg, opts));
  }
  async evaluateAll(fn: any, arg?: any) {
    const params: any = { function: String(fn) };
    if (arg !== undefined) params.arg = arg;
    const r = await this._act('evaluateAll', params);
    return r.value;
  }
  async boundingBox(opts?: any) {
    const r = await this._act('boundingBox', {}, opts);
    return r.value ?? null;
  }
  async scrollIntoViewIfNeeded(opts?: any) { await this._act('scrollIntoViewIfNeeded', {}, opts); }
  async focus(opts?: any) { await this._act('focus', {}, opts); }
  async waitFor(opts?: any) {
    const stateName = typeof opts === 'string' ? opts : opts?.state ?? 'visible';
    const params: any = { state: stateName };
    if (opts?.timeout !== undefined) params.timeoutMs = opts.timeout;
    await this._act('waitFor', params);
  }
  async screenshot(opts?: any) {
    const r = await this._act('screenshot', {}, opts);
    return Buffer.from(r.base64 ?? '', 'base64');
  }
}

// Names an iframe; what it makes is looked up inside that frame, afresh on every attempt.
export class FrameLocator {
  _owner: Locator;
  constructor(owner: Locator) { this._owner = owner; }

  private _in(inner: Locator): Locator {
    return new Locator(this._owner._page, [...this._owner.steps, { kind: 'frame' }, ...inner.steps]);
  }

  locator(selector: string | Locator, opts?: any): Locator {
    const inner = selector instanceof Locator ? (opts ? selector.filter(opts) : selector) : this._owner._page.locator(selector, opts);
    return this._in(inner);
  }
  getByRole(role: string, opts?: any): Locator { return this._in(this._owner._page.getByRole(role, opts)); }
  getByText(text: any, opts?: any): Locator { return this._in(this._owner._page.getByText(text, opts)); }
  getByLabel(text: any, opts?: any): Locator { return this._in(this._owner._page.getByLabel(text, opts)); }
  getByPlaceholder(text: any, opts?: any): Locator { return this._in(this._owner._page.getByPlaceholder(text, opts)); }
  getByTitle(text: any, opts?: any): Locator { return this._in(this._owner._page.getByTitle(text, opts)); }
  getByAltText(text: any, opts?: any): Locator { return this._in(this._owner._page.getByAltText(text, opts)); }
  getByTestId(id: string): Locator { return this._in(this._owner._page.getByTestId(id)); }
  frameLocator(selector: string): FrameLocator { return this.locator(selector).contentFrame(); }
  owner(): Locator { return this._owner; }
  first(): FrameLocator { return this._owner.first().contentFrame(); }
  last(): FrameLocator { return this._owner.last().contentFrame(); }
  nth(index: number): FrameLocator { return this._owner.nth(index).contentFrame(); }
}

// ---- expect ------------------------------------------------------------------------------------------------------

class AssertionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AssertionError';
  }
}

function show(v: any): string {
  if (isAsymmetric(v)) return v.description;
  if (typeof v === 'string') return JSON.stringify(v);
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}

const ASYMMETRIC = Symbol('periscope.asymmetric');

class AsymmetricMatcher {
  [ASYMMETRIC] = true;
  description: string;
  matches: (actual: any) => boolean;
  constructor(description: string, matches: (actual: any) => boolean) {
    this.description = description;
    this.matches = matches;
  }
}

function isAsymmetric(v: any): v is AsymmetricMatcher {
  return v !== null && typeof v === 'object' && v[ASYMMETRIC] === true;
}

function hasAsymmetric(v: any, seen = new Set<any>()): boolean {
  if (isAsymmetric(v)) return true;
  if (!v || typeof v !== 'object' || v instanceof RegExp || v instanceof Date || seen.has(v)) return false;
  seen.add(v);
  if (Array.isArray(v)) return v.some((e) => hasAsymmetric(e, seen));
  return Object.values(v).some((e) => hasAsymmetric(e, seen));
}

function deepEqual(actual: any, expected: any): boolean {
  if (isAsymmetric(expected)) return expected.matches(actual);
  if (Array.isArray(expected)) {
    if (!Array.isArray(actual) || actual.length !== expected.length) return false;
    return expected.every((e, i) => deepEqual(actual[i], e));
  }
  if (expected instanceof RegExp) {
    return actual instanceof RegExp && actual.source === expected.source && actual.flags === expected.flags;
  }
  if (expected instanceof Date) return actual instanceof Date && actual.getTime() === expected.getTime();
  if (expected && typeof expected === 'object') {
    if (!actual || typeof actual !== 'object' || Array.isArray(actual) !== Array.isArray(expected)) return false;
    const actualKeys = Object.keys(actual);
    const expectedKeys = Object.keys(expected);
    if (actualKeys.length !== expectedKeys.length) return false;
    return expectedKeys.every((k) => Object.prototype.hasOwnProperty.call(actual, k) && deepEqual(actual[k], expected[k]));
  }
  return Object.is(actual, expected);
}

function partialMatch(actual: any, expected: any): boolean {
  if (isAsymmetric(expected)) return expected.matches(actual);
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

/** What `actual` threw: by being called, or, after `rejects` and `resolves`, by being an error itself. */
function thrownBy(actual: any, settled: boolean): { value: any } | null {
  if (settled && actual instanceof Error) return { value: actual };
  if (typeof actual === 'function') {
    try {
      actual();
    } catch (value) {
      return { value };
    }
  } else if (!settled) {
    throw new AssertionError(`expect(received).toThrow: received value must be a function\nReceived: ${show(actual)}`);
  }
  return null;
}

function throwsAs(value: any, expected: any): boolean {
  const message = typeof value?.message === 'string' ? value.message : String(value);
  if (expected === undefined) return true;
  if (typeof expected === 'function') return value instanceof expected;
  if (typeof expected === 'string') return message.includes(expected);
  if (isAsymmetric(expected)) return expected.matches(value);
  if (expected instanceof RegExp) return new RegExp(expected.source, expected.flags.replace(/[gy]/g, '')).test(message);
  if (expected !== null && typeof expected === 'object') {
    const custom = value instanceof Error && expected instanceof Error && expected.constructor.name !== 'Error';
    return message === expected.message && isDeepStrictEqual(value?.cause, expected.cause) && (!custom || value instanceof expected.constructor);
  }
  throw new AssertionError(`toThrow: expected value must be a string or regular expression or class or error\nExpected: ${show(expected)}`);
}

function genericMatchers(actual: any, negated: boolean, settled = false) {
  const toThrow = (expected?: any) => {
    const thrown = thrownBy(actual, settled);
    const pass = thrown !== null && throwsAs(thrown.value, expected);
    const wanted = expected === undefined ? 'a thrown error' : typeof expected === 'function' ? expected.name : expected instanceof RegExp ? String(expected) : show(expected);
    assertValue(actual, negated, pass, `Expected to throw: ${wanted}\nReceived: ${thrown ? String(thrown.value?.message ?? thrown.value) : 'function did not throw'}`);
  };
  return {
    toThrow,
    toThrowError: toThrow,
    toBe(expected: any) {
      assertValue(actual, negated, Object.is(actual, expected), `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toEqual(expected: any) {
      const pass = hasAsymmetric(expected) ? deepEqual(actual, expected) : isDeepStrictEqual(actual, expected);
      assertValue(actual, negated, pass, `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toStrictEqual(expected: any) {
      const pass = hasAsymmetric(expected) ? deepEqual(actual, expected) : isDeepStrictEqual(actual, expected);
      assertValue(actual, negated, pass, `Expected: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toMatchObject(expected: any) {
      assertValue(actual, negated, partialMatch(actual, expected), `Expected object to match: ${show(expected)}\nReceived: ${show(actual)}`);
    },
    toContain(expected: any) {
      let pass = false;
      if (typeof actual === 'string') pass = actual.includes(String(expected));
      else if (Array.isArray(actual)) pass = actual.some((v) => {
        if (isAsymmetric(expected)) return expected.matches(v);
        if (hasAsymmetric(expected)) return deepEqual(v, expected);
        return isDeepStrictEqual(v, expected) || v === expected;
      });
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
    toBeNaN() {
      const pass = typeof actual === 'number' && Number.isNaN(actual);
      assertValue(actual, negated, pass, `Expected: NaN\nReceived: ${show(actual)}`);
    },
    toContainEqual(expected: any) {
      let pass = false;
      if (Array.isArray(actual)) {
        pass = actual.some((v) => (hasAsymmetric(expected) ? deepEqual(v, expected) : isDeepStrictEqual(v, expected) || Object.is(v, expected)));
      } else if (actual instanceof Set) {
        pass = [...actual].some((v) => (hasAsymmetric(expected) ? deepEqual(v, expected) : isDeepStrictEqual(v, expected) || Object.is(v, expected)));
      }
      assertValue(actual, negated, pass, `Expected: ${show(actual)}\nto contain equal: ${show(expected)}`);
    },
  };
}

function locatorExpect(locator: Locator, negated: boolean) {
  const call = async (method: string, params: any = {}, options?: any) => {
    if (options?.timeout !== undefined) params.timeoutMs = options.timeout;
    if (negated) params.not = true;
    try {
      await locator._page._rpc().call(`expect.${method}`, { locator: locator._loc, ...params });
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
    toBeAttached(options?: any) { return call('toBeAttached', {}, options); },
    toBeInViewport(options?: any) {
      const params: any = {};
      if (options?.ratio !== undefined) params.ratio = options.ratio;
      return call('toBeInViewport', params, options);
    },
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
    toHaveCSS(name: string, expected: any, options?: any) { return call('toHaveCSS', { name, expected: assertText(expected) }, options); },
    toHaveAccessibleName(expected: any, options?: any) { return call('toHaveAccessibleName', { expected: assertText(expected) }, options); },
    toBeEmpty(options?: any) { return call('toBeEmpty', {}, options); },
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

/** `expect(promise).resolves` and `.rejects`: every matcher, and `.not`, on what the promise ends with. */
function settledExpect(actual: any, negated: boolean, how: 'resolves' | 'rejects'): any {
  const settle = (prop: string) => (...args: any[]) => {
    const promise = typeof actual === 'function' ? actual() : actual;
    if (typeof promise?.then !== 'function') {
      throw new AssertionError(`expect(received).${how}: received value must be a promise or a function returning a promise\nReceived: ${show(actual)}`);
    }
    const check = (value: any) => {
      const matcher = makeExpect(value, negated, true)[prop];
      if (typeof matcher !== 'function') throw new AssertionError(`expect(...).${how}: there is no matcher "${prop}"`);
      return matcher(...args);
    };
    if (how === 'resolves') {
      return promise.then(check, (e: any) => {
        throw new AssertionError(`Received promise rejected instead of resolved\nRejected to value: ${show(e)}`);
      });
    }
    return promise.then((v: any) => {
      throw new AssertionError(`Received promise resolved instead of rejected\nResolved to value: ${show(v)}`);
    }, check);
  };
  return new Proxy({}, {
    get(_t, prop) {
      if (typeof prop !== 'string' || prop === 'then') return undefined;
      return prop === 'not' ? settledExpect(actual, !negated, how) : settle(prop);
    },
  });
}

function makeExpect(actual: any, negated: boolean, settled = false): any {
  const generic = genericMatchers(actual, negated, settled);
  let specific: any = {};
  if (actual instanceof Locator) specific = locatorExpect(actual, negated);
  else if (actual instanceof Page) specific = pageExpect(actual, negated);
  else if (typeof actual === 'function') {
    specific.toPass = async (options: any = {}) => {
      const timeout = options?.timeout ?? state.expectTimeoutMs;
      const intervals = options?.intervals ?? [100, 250, 500, 1000];
      const deadline = Date.now() + timeout;
      let lastError: any;
      let attempt = 0;
      for (;;) {
        try {
          await actual();
          if (negated) throw new AssertionError('Expected function not to pass');
          return;
        } catch (e) {
          if (negated) return;
          lastError = e;
          if (Date.now() >= deadline) throw lastError;
          const wait = intervals[Math.min(attempt, intervals.length - 1)];
          attempt++;
          await new Promise((r) => setTimeout(r, wait));
        }
      }
    };
  }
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
    get() { return makeExpect(actual, !negated, settled); },
  });
  for (const how of ['resolves', 'rejects'] as const) {
    Object.defineProperty(out, how, { get: () => settledExpect(actual, negated, how) });
  }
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
        const m: Record<string, (...args: any[]) => void> = genericMatchers(value, negated);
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

function asymmetric(description: string, matches: (actual: any) => boolean) {
  return new AsymmetricMatcher(description, matches);
}

expect.any = function (sample: any) {
  const name = typeof sample === 'function' ? sample.name || 'Object' : String(sample);
  let matches: (actual: any) => boolean;
  if (sample === String) matches = (a) => typeof a === 'string' || a instanceof String;
  else if (sample === Number) matches = (a) => typeof a === 'number' || a instanceof Number;
  else if (sample === Boolean) matches = (a) => typeof a === 'boolean' || a instanceof Boolean;
  else if (sample === BigInt) matches = (a) => typeof a === 'bigint';
  else if (sample === Symbol) matches = (a) => typeof a === 'symbol';
  else if (sample === Function) matches = (a) => typeof a === 'function';
  else if (sample === Object) matches = (a) => a !== null && typeof a === 'object';
  else if (sample === Array) matches = (a) => Array.isArray(a);
  else if (sample === Date) matches = (a) => a instanceof Date;
  else if (typeof sample === 'function') matches = (a) => a instanceof sample;
  else throw new TypeError(`expect.any expects a constructor, received ${show(sample)}`);
  return asymmetric(`Any<${name}>`, matches);
};

expect.anything = function () {
  return asymmetric('Anything', (a) => a !== null && a !== undefined);
};

expect.objectContaining = function (expected: any) {
  return asymmetric(`ObjectContaining ${show(expected)}`, (a) => a !== null && typeof a === 'object' && partialMatch(a, expected));
};

expect.arrayContaining = function (expected: any[]) {
  if (!Array.isArray(expected)) throw new TypeError('expect.arrayContaining expects an array');
  return asymmetric(`ArrayContaining ${show(expected)}`, (a) => Array.isArray(a) && expected.every((e) => a.some((v) => (isAsymmetric(e) ? e.matches(v) : hasAsymmetric(e) ? deepEqual(v, e) : isDeepStrictEqual(v, e)))));
};

expect.stringContaining = function (expected: string) {
  return asymmetric(`StringContaining ${show(expected)}`, (a) => typeof a === 'string' && a.includes(expected));
};

expect.stringMatching = function (expected: any) {
  const re = expected instanceof RegExp ? expected : new RegExp(String(expected));
  return asymmetric(`StringMatching ${re}`, (a) => typeof a === 'string' && re.test(a));
};

expect.closeTo = function (expected: number, numDigits = 2) {
  const tolerance = Math.pow(10, -numDigits) / 2;
  return asymmetric(`CloseTo ${expected} (${numDigits} digits)`, (a) => typeof a === 'number' && Math.abs(a - expected) <= tolerance);
};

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
  beforeAll: Function[];
  afterAll: Function[];
  beforeEach: Function[];
  afterEach: Function[];
  tests: TestDef[];
  only: boolean;
  /** From `test.setTimeout` or `test.describe.configure` at file or describe level; the innermost one counts. */
  timeout?: number;
  /** `test.fail()` calls made at file or describe level. */
  fails: ExpectedFailure[];
}

export interface ExpectedFailure {
  condition?: Function;
  description?: string;
}

export interface TestDef {
  id: string;
  file: string;
  index: number;
  title: string;
  titlePath: string[];
  fn: Function;
  suite: Suite;
  only: boolean;
  fails: ExpectedFailure[];
}

function rootSuite(): Suite {
  return { title: '', parent: null, config: {}, beforeAll: [], afterAll: [], beforeEach: [], afterEach: [], tests: [], only: false, fails: [] };
}

export const registry: {
  root: Suite;
  roots: Map<string, Suite>;
  currentSuite: Suite;
  currentFile: string;
  fileCounts: Map<string, number>;
  tests: TestDef[];
} = {
  root: rootSuite(),
  roots: new Map(),
  currentSuite: null as any,
  currentFile: '',
  fileCounts: new Map(),
  tests: [],
};
registry.currentSuite = registry.root;
registry.roots.set('', registry.root);

export function setCurrentFile(file: string) {
  registry.currentFile = file;
  // Every spec file gets its own root suite, so a top-level beforeAll/afterAll and a test.use belong to that
  // file alone even though one worker imports every spec up front.
  let root = registry.roots.get(file);
  if (!root) {
    root = rootSuite();
    registry.roots.set(file, root);
  }
  registry.root = root;
  registry.currentSuite = root;
}

export function resetRegistry() {
  registry.root = rootSuite();
  registry.roots = new Map([['', registry.root]]);
  registry.currentSuite = registry.root;
  registry.tests = [];
  registry.fileCounts.clear();
}

/** The `.only` marks above and on a test, outermost first. */
export function onlyMarks(test: TestDef): { id: string; title: string }[] {
  const marks: { id: string; title: string }[] = [];
  const titles = [test.file.replace(/^\.\//, '')];
  for (const s of suiteChain(test.suite)) {
    if (s.title) titles.push(s.title);
    if (!s.only) continue;
    if (!suiteIds.has(s)) suiteIds.set(s, `suite ${suiteIds.size}`);
    marks.push({ id: suiteIds.get(s)!, title: titles.join(' ') });
  }
  if (test.only) marks.push({ id: test.id, title: [...titles, test.title].join(' ') });
  return marks;
}
const suiteIds = new Map<Suite, string>();

export function expectedFailures(test: TestDef): ExpectedFailure[] {
  return [...suiteChain(test.suite).flatMap((s) => s.fails), ...test.fails];
}

export function suiteTimeout(test: TestDef): number | undefined {
  return suiteChain(test.suite).reduce((found: number | undefined, s) => s.timeout ?? found, undefined);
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
  const def: TestDef = { id: `${file}::${index}`, file, index, title, titlePath: titles, fn, suite, only: false, fails: [] };
  suite.tests.push(def);
  registry.tests.push(def);
  return def;
}

export const test: any = function (title: string, fn: Function) {
  return testFn(title, fn);
};

function describe(title: string, fn: Function, only = false) {
  const parent = registry.currentSuite;
  const suite: Suite = { ...rootSuite(), title, parent, only };
  registry.currentSuite = suite;
  try {
    fn();
  } finally {
    registry.currentSuite = parent;
  }
}
test.describe = (title: string, fn: Function) => describe(title, fn);
test.describe.skip = function (title: string, fn: Function) {
  const before = registry.tests.length;
  describe(title, fn);
  for (const t of registry.tests.slice(before)) t.titlePath.unshift('__skip__');
};
test.describe.only = (title: string, fn: Function) => describe(title, fn, true);
test.describe.configure = (options: any = {}) => {
  if (options.timeout !== undefined) registry.currentSuite.timeout = options.timeout;
};
test.use = function (opts: TestConfig) {
  Object.assign(registry.currentSuite.config, opts);
};
test.beforeEach = function (fn: Function) {
  registry.currentSuite.beforeEach.push(fn);
};
test.afterEach = function (fn: Function) {
  registry.currentSuite.afterEach.push(fn);
};
test.beforeAll = function (fn: Function) {
  registry.currentSuite.beforeAll.push(fn);
};
test.afterAll = function (fn: Function) {
  registry.currentSuite.afterAll.push(fn);
};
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
test.fail = function (...args: any[]) {
  if (typeof args[0] === 'string' && typeof args[1] === 'function') {
    testFn(args[0], args[1]).fails.push({});
    return;
  }
  const cur = currentTestOrNull();
  if (cur) {
    cur.info.fail(...args);
    return;
  }
  if (args.length >= 1 && !args[0]) return;
  registry.currentSuite.fails.push({
    condition: typeof args[0] === 'function' ? args[0] : undefined,
    description: args.length === 1 && typeof args[0] === 'string' ? args[0] : args[1],
  });
};
test.fail.only = function (title: string, fn: Function) {
  const def = testFn(title, fn);
  def.only = true;
  def.fails.push({});
};
test.only = function (title: string, fn: Function) {
  testFn(title, fn).only = true;
};
test.fixme = test.skip;
test.step = async function (_title: string, fn: Function) { return fn(); };
test.info = function () {
  const info = state.currentTest?.info;
  if (info) return info;
  return {
    annotations: [],
    attach: async () => {},
    timeout: state.defaultTimeoutMs,
    outputPath: (name = '') => resolve('test-results', String(name)),
  };
};
test.setTimeout = function (ms: number) {
  const cur = currentTestOrNull();
  if (cur) cur.info.setTimeout(ms);
  else registry.currentSuite.timeout = ms;
};
test.expect = expect;

export function effectiveBeforeAll(test: TestDef): Suite[] {
  return suiteChain(test.suite);
}

export function effectiveAfterAll(test: TestDef): Suite[] {
  return suiteChain(test.suite).reverse();
}

export function effectiveBeforeEach(test: TestDef): Function[] {
  return suiteChain(test.suite).flatMap((s) => s.beforeEach);
}

export function effectiveAfterEach(test: TestDef): Function[] {
  const chain = suiteChain(test.suite).reverse();
  return chain.flatMap((s) => s.afterEach);
}

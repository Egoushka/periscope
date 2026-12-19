// @periscope/test: the Playwright-compatible surface used by the specs, plus the library binding.

export { expect, test, Page, Locator, Request, Response, Route, Context, APIRequestContext, APIResponse } from './api.ts';
export { SkipSignal, PeriscopeError, state } from './state.ts';
import { Page, APIRequestContext } from './api.ts';
import { RpcClient } from './rpc.ts';
import { state } from './state.ts';

const DEFAULT_TIMEOUTS = { launchMs: 60000, navigationMs: 30000, actionMs: 30000, expectMs: 5000 };

class LibraryContext {
  rpc: RpcClient;
  contextId: string;
  _apiRequest?: APIRequestContext;
  constructor(rpc: RpcClient, contextId: string) {
    this.rpc = rpc;
    this.contextId = contextId;
  }
  get request(): APIRequestContext {
    if (!this._apiRequest) this._apiRequest = new APIRequestContext(this.rpc, { contextId: this.contextId });
    return this._apiRequest;
  }
  async newPage(): Promise<Page> {
    const r = await this.rpc.call('page.new', { context: this.contextId });
    return Page._create(this.rpc, r.page, this.contextId);
  }
  async cookies() {
    const r = await this.rpc.call('context.cookies', { context: this.contextId });
    return r.cookies ?? [];
  }
  async close() {
    await this.rpc.call('context.close', { context: this.contextId });
  }
}

class LibraryBrowser {
  rpc: RpcClient;
  constructor(rpc: RpcClient) {
    this.rpc = rpc;
  }
  async newContext() {
    const r = await this.rpc.call('context.new', {});
    return new LibraryContext(this.rpc, r.context);
  }
  async newPage(): Promise<Page> {
    const ctx = await this.newContext();
    return ctx.newPage();
  }
  async close() {
    try {
      await this.rpc.call('browser.close', {});
    } finally {
      await this.rpc.close();
    }
  }
}

export const request = {
  async newContext(options: any = {}): Promise<APIRequestContext> {
    let rpc = state.rpc;
    if (!rpc) {
      rpc = new RpcClient();
      state.rpc = rpc;
    }
    return new APIRequestContext(rpc, options);
  },
};

export const chromium = {
  async launch(options: any = {}) {
    const rpc = new RpcClient();
    const timeouts = { ...DEFAULT_TIMEOUTS, ...(options.timeouts ?? {}) };
    const params: any = { timeouts };
    if (options.testIdAttribute) params.testIdAttribute = options.testIdAttribute;
    if (options.bin) params.bin = options.bin;
    if (options.args) params.args = options.args;
    await rpc.call('browser.launch', params);
    state.rpc = rpc;
    state.testIdAttribute = options.testIdAttribute;
    return new LibraryBrowser(rpc);
  },
};

export function defineConfig<T>(config: T): T {
  return config;
}

export const devices = {
  'Desktop Chrome': { viewport: { width: 1280, height: 720 }, userAgent: undefined },
  'Pixel 5': { viewport: { width: 393, height: 851 } },
  'iPhone 12': { viewport: { width: 390, height: 844 } },
};

export default { chromium, request, expect: undefined, test: undefined };

// @periscope/test: the Playwright-compatible surface used by the specs, plus the library binding.

export { expect, Page, Locator, FrameLocator, Request, Response, Route, Context, Browser, APIRequestContext, APIResponse } from './api.ts';
export type { Context as BrowserContext } from './api.ts';
export { AxeBuilder } from './axe.ts';
export { Dialog, Download, FileChooser } from './events.ts';
export type { InputFile } from './events.ts';
export { Clock } from './clock.ts';
export { WebSocketRoute } from './sockets.ts';
export type { WebSocketServerSide } from './sockets.ts';
export { SkipSignal, PeriscopeError, state } from './state.ts';
import { existsSync, readdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { Browser, APIRequestContext, test as untyped } from './api.ts';
import { RpcClient } from './rpc.ts';
import { state } from './state.ts';
import type { TestApi } from './types.ts';

export type { TestConfig } from './api.ts';
export type { Fixtures, TestApi } from './types.ts';

export const test: TestApi = untyped;

// The same Chromium the Rust driver would start: CHROMIUM_BIN, the Playwright cache, then PATH.
// Configs that check `existsSync(chromium.executablePath())` to pick a channel keep working.
function executablePath(): string {
  if (process.env.CHROMIUM_BIN) return process.env.CHROMIUM_BIN;
  const roots: string[] = [];
  const pw = process.env.PLAYWRIGHT_BROWSERS_PATH;
  if (pw && pw !== '0') roots.push(pw);
  roots.push(join(homedir(), '.cache/ms-playwright'), join(homedir(), 'Library/Caches/ms-playwright'));
  const shell = [
    'chrome-headless-shell-linux64/chrome-headless-shell',
    'chrome-headless-shell-linux/chrome-headless-shell',
    'chrome-linux/headless_shell',
    'chrome-headless-shell-mac-arm64/chrome-headless-shell',
    'chrome-headless-shell-mac-x64/chrome-headless-shell',
  ];
  const full = [
    'chrome-linux64/chrome',
    'chrome-linux/chrome',
    'chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing',
    'chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing',
    'chrome-mac/Chromium.app/Contents/MacOS/Chromium',
  ];
  for (const [prefix, layout] of [['chromium_headless_shell-', shell], ['chromium-', full]] as const) {
    for (const root of roots) {
      let revisions: Array<[number, string]> = [];
      try {
        for (const name of readdirSync(root)) {
          if (!name.startsWith(prefix)) continue;
          const rev = Number(name.slice(prefix.length));
          if (Number.isFinite(rev)) revisions.push([rev, join(root, name)]);
        }
      } catch {}
      revisions.sort((a, b) => b[0] - a[0]);
      for (const [, dir] of revisions) for (const rel of layout) {
        const candidate = join(dir, rel);
        if (existsSync(candidate)) return candidate;
      }
    }
  }
  for (const dir of (process.env.PATH ?? '').split(':').filter(Boolean)) {
    for (const name of ['chrome-headless-shell', 'headless_shell', 'chromium', 'chromium-browser', 'google-chrome-stable', 'google-chrome', 'chrome']) {
      const candidate = join(dir, name);
      if (existsSync(candidate)) return candidate;
    }
  }
  return '';
}

const DEFAULT_TIMEOUTS = { launchMs: 60000, navigationMs: 30000, actionMs: 30000, expectMs: 5000 };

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
  executablePath,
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
    return new Browser(rpc);
  },
};

export function defineConfig<T>(config: T): T {
  return config;
}

export const devices = {
  'Desktop Chrome': {
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.6 Safari/537.36',
    viewport: { width: 1280, height: 720 },
    screen: { width: 1920, height: 1080 },
    deviceScaleFactor: 1,
    isMobile: false,
    hasTouch: false,
    defaultBrowserType: 'chromium',
  },
  'Pixel 5': {
    userAgent: 'Mozilla/5.0 (Linux; Android 11; Pixel 5) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.6 Mobile Safari/537.36',
    viewport: { width: 393, height: 727 },
    screen: { width: 393, height: 851 },
    deviceScaleFactor: 2.75,
    isMobile: true,
    hasTouch: true,
    defaultBrowserType: 'chromium',
  },
  'Pixel 7': {
    userAgent: 'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.6 Mobile Safari/537.36',
    viewport: { width: 412, height: 839 },
    screen: { width: 412, height: 915 },
    deviceScaleFactor: 2.625,
    isMobile: true,
    hasTouch: true,
    defaultBrowserType: 'chromium',
  },
  'iPhone 12': {
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 14_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Mobile/15E148 Safari/604.1',
    viewport: { width: 390, height: 664 },
    screen: { width: 390, height: 844 },
    deviceScaleFactor: 3,
    isMobile: true,
    hasTouch: true,
    defaultBrowserType: 'webkit',
  },
};

export default { chromium, request, expect: undefined, test: undefined };

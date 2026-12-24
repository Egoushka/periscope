// What `test` looks like to a spec. The values live in api.ts; index.ts joins the two.

import type { APIRequestContext, Browser, Context, Page, TestConfig } from './api.ts';

export interface Fixtures {
  page: Page;
  context: Context;
  browser: Browser;
  request: APIRequestContext;
  browserName: 'chromium';
  baseURL: string | undefined;
}

export type TestBody = (fixtures: Fixtures, testInfo: any) => unknown;
export type HookBody = (fixtures: Fixtures, testInfo: any) => unknown;

interface Describe {
  (title: string, body: () => void): void;
}

export interface TestApi {
  (title: string, body: TestBody): void;
  only(title: string, body: TestBody): void;
  describe: Describe & { skip: Describe; only: Describe; configure(options?: any): void };
  use(options: TestConfig): void;
  beforeEach(body: HookBody): void;
  afterEach(body: HookBody): void;
  beforeAll(body: HookBody): void;
  afterAll(body: HookBody): void;
  skip(condition?: unknown, description?: string): void;
  skip(title: string, body: TestBody): void;
  fixme(condition?: unknown, description?: string): void;
  fixme(title: string, body: TestBody): void;
  slow(condition?: unknown): void;
  fail: {
    (title: string, body: TestBody): void;
    (condition: (fixtures: Fixtures) => unknown, description?: string): void;
    (condition?: unknown, description?: string): void;
    only(title: string, body: TestBody): void;
  };
  step<T>(title: string, body: () => T | Promise<T>): Promise<T>;
  info(): any;
  setTimeout(ms: number): void;
  expect: typeof import('./api.ts').expect;
}

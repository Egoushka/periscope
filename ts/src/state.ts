// Shared runtime state: the worker sets it, Page/Locator/Expect read it.

export interface RunningTest {
  id: string;
  title: string;
  slow: boolean;
  onSlow?: () => void;
  info?: any;
}

export const state: {
  rpc: any;
  currentTest: RunningTest | null;
  baseURL: string | undefined;
  defaultTimeoutMs: number;
  expectTimeoutMs: number;
  actionTimeoutMs: number;
  testIdAttribute: string | undefined;
  /** The running test's config and `test.use` options, for every context it opens. Unset outside the runner. */
  contextDefaults?: any;
  traceSink?: (event: any) => void;
} = {
  rpc: null,
  currentTest: null,
  baseURL: undefined,
  defaultTimeoutMs: 30000,
  expectTimeoutMs: 5000,
  actionTimeoutMs: 30000,
  testIdAttribute: undefined,
};

export function requireRpc(): any {
  if (!state.rpc) throw new Error('periscope-test: no runner connection');
  return state.rpc;
}

export class PeriscopeError extends Error {
  kind: string;
  constructor(kind: string, message: string) {
    super(message);
    this.name = 'PeriscopeError';
    this.kind = kind;
  }
}

export class SkipSignal extends Error {
  constructor(message = '') {
    super(message || 'skipped');
    this.name = 'SkipSignal';
  }
}

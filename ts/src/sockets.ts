// WebSocket routing: what `page.routeWebSocket` hands to a handler.

import type { Page } from './api.ts';

type Message = string | Buffer;

function shape(message: string | Uint8Array): any {
  if (typeof message === 'string') return { text: message };
  return { base64: Buffer.from(message.buffer, message.byteOffset, message.byteLength).toString('base64') };
}

function read(m: any): Message {
  return m.base64 === undefined ? m.text : Buffer.from(m.base64, 'base64');
}

/** Says whether a WebSocket URL is the one a route is for. */
export function socketMatcher(pattern: any, baseURL: string | undefined, glob: (pattern: string) => (url: string) => boolean): (url: string) => boolean {
  if (pattern instanceof RegExp) return (url) => new RegExp(pattern.source, pattern.flags.replace(/[gy]/g, '')).test(url);
  if (typeof pattern === 'function') return (url) => !!pattern(new URL(url));
  let whole = String(pattern);
  if (!whole.startsWith('*')) {
    try {
      whole = new URL(whole, baseURL).href.replace(/^http/, 'ws');
    } catch {
      // a pattern that is no URL is matched as it is written
    }
  }
  return glob(whole);
}

/** The server's side of a routed socket. */
export interface WebSocketServerSide {
  url(): string;
  protocols(): string[];
  send(message: string | Uint8Array): void;
  onMessage(handler: (message: Message) => unknown): void;
  onClose(handler: (code: number | undefined, reason: string | undefined) => unknown): void;
  close(options?: { code?: number; reason?: string }): Promise<void>;
  connectToServer(): never;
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

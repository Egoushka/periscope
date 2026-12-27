// What WebSocket routing needs apart from the page: URL matching, message shapes and the server side's surface.

export type Message = string | Buffer;

export function shape(message: string | Uint8Array): any {
  if (typeof message === 'string') return { text: message };
  return { base64: Buffer.from(message.buffer, message.byteOffset, message.byteLength).toString('base64') };
}

export function read(m: any): Message {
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

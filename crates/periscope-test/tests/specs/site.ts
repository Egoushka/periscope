import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';

export type Site = { url: string; other: string; server: Server; close(): void };

/** A local site. `other` is the same server under another host name, so a page there is cross-origin. */
export async function serve(answer: Record<string, string> | ((req: IncomingMessage, res: ServerResponse) => void)): Promise<Site> {
  const server = createServer((req, res) => {
    if (typeof answer === 'function') return answer(req, res);
    const body = answer[req.url!.split('?')[0]];
    res.writeHead(body === undefined ? 404 : 200, { 'content-type': 'text/html' });
    res.end(body ?? '');
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    other: `http://localhost:${port}`,
    server,
    close() { server.closeAllConnections(); server.close(); },
  };
}

/** The message a call fails with. */
export async function failure(call: Promise<unknown>): Promise<string> {
  try {
    await call;
  } catch (e: any) {
    return e.message;
  }
  return 'it did not fail';
}

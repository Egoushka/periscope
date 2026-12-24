import { createHash } from 'node:crypto';
import type { IncomingMessage, Server } from 'node:http';
import type { Socket } from 'node:net';

/** Answers every WebSocket on `server`: a frame comes back as it was, `close me` closes with 4001. */
export function echo(server: Server) {
  const urls: string[] = [];
  server.on('upgrade', (req: IncomingMessage, socket: Socket) => {
    urls.push(req.url!);
    const accept = createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
    const protocol = req.headers['sec-websocket-protocol']?.split(',')[0];
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n${protocol ? `Sec-WebSocket-Protocol: ${protocol}\r\n` : ''}\r\n`);
    let rest = Buffer.alloc(0);
    let closing = false;
    socket.on('error', () => {});
    socket.on('data', (chunk) => {
      rest = Buffer.concat([rest, chunk]);
      while (rest.length >= 6) {
        const size = rest[1] & 127;
        if (size > 125) throw new Error('the echo server takes short frames only');
        if (rest.length < 6 + size) return;
        const data = Buffer.from(rest.subarray(6, 6 + size).map((b, i) => b ^ rest[2 + (i % 4)]));
        const opcode = rest[0] & 15;
        rest = rest.subarray(6 + size);
        const send = (op: number, body: Buffer) => socket.write(Buffer.concat([Buffer.from([128 | op, body.length]), body]));
        if (opcode === 8) {
          if (!closing) send(8, data);
          socket.end();
        } else if (data.toString() === 'close me') {
          closing = true;
          send(8, Buffer.concat([Buffer.from([4001 >> 8, 4001 & 255]), Buffer.from('asked')]));
        } else send(opcode, data);
      }
    });
  });
  return urls;
}

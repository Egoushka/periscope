// Waiting for what a page or context hands out through events, and the files an input takes.

import { resolve } from 'node:path';
import { PeriscopeError, state } from './state.ts';

/** A file for an input: a path on this machine, or its content. */
export type InputFile = string | { name: string; mimeType: string; buffer: Uint8Array };

/** The `files` of a call to the runner. */
export function inputFiles(files: InputFile | InputFile[]): any[] {
  return (Array.isArray(files) ? files : [files]).map((file: any) => {
    if (typeof file === 'string') return { path: resolve(file) };
    if (typeof file?.name === 'string' && typeof file.mimeType === 'string' && file.buffer instanceof Uint8Array) {
      const { buffer } = file;
      return { name: file.name, mimeType: file.mimeType, base64: Buffer.from(buffer.buffer, buffer.byteOffset, buffer.byteLength).toString('base64') };
    }
    throw new PeriscopeError('invalid', 'setInputFiles: each file is a path or { name, mimeType, buffer } with a Buffer');
  });
}

interface Source {
  on(event: string, handler: Function): void;
  off(event: string, handler: Function): void;
}

/** The first `event` of `source` that passes the predicate. `closed` ends the wait when what it waits on goes away. */
export function waitForEvent(source: Source, name: string, event: string, options: any, closed?: [Source, string]): Promise<any> {
  const predicate = typeof options === 'function' ? options : options?.predicate;
  const timeoutMs = (typeof options === 'function' ? undefined : options?.timeout) ?? Math.max(state.defaultTimeoutMs, 30000);
  return new Promise((done, fail) => {
    let timer: any;
    const finish = (settle: Function, value: any) => {
      clearTimeout(timer);
      source.off(event, seen);
      if (closed) closed[0].off('close', gone);
      settle(value);
    };
    const seen = async (value: any) => {
      try {
        if (!predicate || (await predicate(value))) finish(done, value);
      } catch (e) {
        finish(fail, e);
      }
    };
    const gone = () => finish(fail, new PeriscopeError('closed', `${name}: the ${closed![1]} was closed while waiting for "${event}"`));
    if (timeoutMs > 0) {
      const late = () => finish(fail, new PeriscopeError('timeout', `${name}: Timeout ${timeoutMs}ms exceeded while waiting for event "${event}"`));
      timer = setTimeout(late, timeoutMs);
    }
    source.on(event, seen);
    if (closed && event !== 'close') closed[0].on('close', gone);
  });
}

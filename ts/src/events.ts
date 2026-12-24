// What a page or context hands out through events: waiting for one, and the Download and FileChooser objects.

import { createReadStream } from 'node:fs';
import { copyFile, mkdir, rm } from 'node:fs/promises';
import { basename, dirname, resolve } from 'node:path';
import type { Page } from './api.ts';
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

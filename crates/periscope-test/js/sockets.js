// Stands in for `WebSocket` in a page whose sockets are routed. Each socket tells the runner what happens to it and
// does what the runner answers: pass through, connect to the real server, open, deliver, close.
(() => {
  if (globalThis.__periscopeSockets) return;
  const report = globalThis.__periscopeWsSend;
  const Native = globalThis.WebSocket;
  if (!report || !Native) return;
  const live = new Map();
  let count = 0;
  const tell = (socket, type, more) => report(JSON.stringify({ socket, type, ...more }));

  const encode = (data) => {
    if (typeof data === 'string') return { text: data };
    const bytes = new Uint8Array(data);
    let s = '';
    for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return { base64: btoa(s) };
  };
  const decode = (m) => (m.base64 === undefined ? m.text : Uint8Array.from(atob(m.base64), (c) => c.charCodeAt(0)).buffer);
  const isBuffer = (v) => /^\[object (Shared)?ArrayBuffer\]$/.test(Object.prototype.toString.call(v));

  class WebSocket extends EventTarget {
    #id = String(++count);
    #protocols;
    #real = null;
    /** Sent before the real connection opened. */
    #early = [];
    #through = false;
    #state = 0;
    #protocol = '';
    #extensions = '';
    #url;
    #on = {};
    /** Set while a Blob is read, so what is sent after it stays after it. */
    #reading = null;
    binaryType = 'blob';

    constructor(url, protocols) {
      super();
      let u;
      try {
        u = new URL(url, document.baseURI);
      } catch {
        throw new DOMException(`Failed to construct 'WebSocket': The URL '${url}' is invalid.`, 'SyntaxError');
      }
      u.protocol = { 'http:': 'ws:', 'https:': 'wss:' }[u.protocol] ?? u.protocol;
      if (!/^wss?:$/.test(u.protocol)) throw new DOMException(`Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${u.protocol.slice(0, -1)}' is not allowed.`, 'SyntaxError');
      this.#url = u.href;
      this.#protocols = protocols === undefined ? [] : [protocols].flat().map(String);
      live.set(this.#id, (m) => this.#obey(m));
      tell(this.#id, 'created', { url: this.#url, protocols: this.#protocols });
    }

    get url() { return this.#url; }
    get readyState() { return this.#state; }
    get protocol() { return this.#protocol; }
    get extensions() { return this.#extensions; }
    get bufferedAmount() { return this.#through && this.#real ? this.#real.bufferedAmount : 0; }

    static {
      for (const [i, name] of ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED'].entries()) {
        for (const o of [this, this.prototype]) Object.defineProperty(o, name, { value: i, enumerable: true });
      }
      for (const type of ['open', 'message', 'error', 'close']) {
        Object.defineProperty(this.prototype, `on${type}`, {
          configurable: true,
          enumerable: true,
          get() { return this.#on[type] ?? null; },
          set(handler) {
            if (this.#on[type]) this.removeEventListener(type, this.#on[type]);
            this.#on[type] = typeof handler === 'function' ? handler : null;
            if (this.#on[type]) this.addEventListener(type, this.#on[type]);
          },
        });
      }
    }

    send(data) {
      if (this.#state === 0) throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
      if (this.#state !== 1) return;
      if (this.#through) return this.#real?.send(data);
      if (data instanceof Blob || this.#reading) {
        const kept = ArrayBuffer.isView(data) || isBuffer(data) ? this.#message(data) : null;
        const sent = (this.#reading ?? Promise.resolve())
          .then(async () => tell(this.#id, 'pageMessage', kept ?? this.#message(data instanceof Blob ? await data.arrayBuffer() : data)))
          .finally(() => { if (this.#reading === sent) this.#reading = null; });
        this.#reading = sent;
        return;
      }
      tell(this.#id, 'pageMessage', this.#message(data));
    }

    #message(data) {
      if (ArrayBuffer.isView(data)) return encode(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      return encode(isBuffer(data) ? data : String(data));
    }

    close(code, reason) {
      if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) {
        throw new DOMException(`Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`, 'InvalidAccessError');
      }
      if (this.#state >= 2) return;
      this.#state = 2;
      if (this.#through) return this.#closeReal(code, reason);
      const last = () => tell(this.#id, 'pageClose', { code, reason });
      if (this.#reading) this.#reading.then(last, last);
      else last();
    }

    #obey(m) {
      if (m.type === 'passthrough') {
        this.#through = true;
        this.#connect();
      } else if (m.type === 'connect') this.#connect();
      else if (m.type === 'open') { if (!this.#real) this.#open(); }
      else if (m.type === 'toPage') this.#deliver(decode(m));
      else if (m.type === 'toServer') {
        if (this.#real?.readyState === 0) this.#early.push(decode(m));
        else if (this.#real?.readyState === 1) this.#real.send(decode(m));
      } else if (m.type === 'closePage') this.#ended(m.code, m.reason, true);
      else if (m.type === 'closeServer') this.#closeReal(m.code, m.reason);
    }

    #open() {
      if (this.#state !== 0) return;
      this.#extensions = this.#real?.extensions ?? '';
      this.#protocol = this.#real ? this.#real.protocol : this.#protocols[0] ?? '';
      this.#state = 1;
      this.dispatchEvent(new Event('open'));
    }

    #deliver(data) {
      this.#open();
      if (this.#state !== 1) return;
      const shown = typeof data === 'string' || this.binaryType === 'arraybuffer' ? data : new Blob([data]);
      this.dispatchEvent(new MessageEvent('message', { data: shown, origin: new URL(this.#url).origin }));
    }

    #connect() {
      const real = new Native(this.#url, this.#protocols);
      this.#real = real;
      real.binaryType = 'arraybuffer';
      real.onopen = () => {
        for (const data of this.#early.splice(0)) real.send(data);
        this.#open();
      };
      real.onmessage = (e) => {
        if (this.#through) this.#deliver(e.data);
        else tell(this.#id, 'serverMessage', encode(e.data));
      };
      real.onerror = () => this.dispatchEvent(new Event('error'));
      real.onclose = (e) => {
        this.#real = null;
        if (this.#through) this.#ended(e.code, e.reason, e.wasClean);
        else tell(this.#id, 'serverClose', { code: e.code, reason: e.reason });
      };
    }

    #closeReal(code, reason) {
      if (!this.#real) return tell(this.#id, 'serverClose', { code, reason });
      if (code === undefined || code === 1000 || (code >= 3000 && code <= 4999)) this.#real.close(code, reason);
      else this.#real.close();
    }

    #ended(code, reason, wasClean) {
      if (this.#state === 3) return;
      const asked = this.#state === 2;
      this.#state = 3;
      this.dispatchEvent(new CloseEvent('close', { code: code ?? 1005, reason: reason ?? '', wasClean }));
      // The page already said so when it asked for the close itself.
      if (!this.#through && !asked) tell(this.#id, 'pageClose', { code, reason });
    }
  }

  globalThis.WebSocket = WebSocket;
  Object.defineProperty(globalThis, '__periscopeSockets', {
    value: (messages) => {
      for (const m of messages) live.get(m.socket)?.(m);
    },
  });
})();

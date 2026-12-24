// The clock of `page.clock`: stands in for a page's dates and timers. An expression that yields the clock of the
// window it runs in, made on first use, or null in a frame the page may not reach.
//
// Time is `time` (what a date says) and `ticks` (what timers run on). Both follow the real clock unless paused.
(function make(w) {
  'use strict';
  const NAME = '__periscopeClock';
  const LONGEST = 2 ** 31 - 1;
  const FIRST_ID = 1e12;
  try { void w.top.document; } catch { return null; }
  if (w[NAME]) return w[NAME];

  const native = {};
  for (const name of ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'requestAnimationFrame', 'cancelAnimationFrame', 'requestIdleCallback', 'cancelIdleCallback']) native[name] = w[name].bind(w);
  const NativeDate = w.Date;
  const { MessageChannel, performance } = w;
  const realDate = NativeDate.now;
  const realTicks = performance.now.bind(performance);

  let document = w.document;
  let time = realDate();
  let ticks = 0;
  let fixed = false;
  let origin = null;
  /** The real time `ticks` was last brought up to; null while paused. */
  let followed = null;
  let timers = new Map();
  let lastId = FIRST_ID;
  let inCallback = false;
  let wake = null;
  let busy = null;
  let steps = [];
  let lastStep = 0;
  let channel, tasks;

  const connect = () => {
    channel = new MessageChannel();
    tasks = [];
    channel.port1.onmessage = () => tasks.shift()();
  };
  connect();
  const task = () => new Promise((done) => { tasks.push(done); channel.port2.postMessage(null); });

  const advance = (to) => {
    if (to <= ticks) return;
    if (!fixed) time += to - ticks;
    ticks = to;
  };
  const sync = () => {
    if (followed === null) return;
    const real = Math.ceil(realTicks());
    advance(ticks + real - followed);
    followed = real;
  };
  const setTime = (to, isFixed) => {
    time = to;
    fixed = isFixed;
    if (origin === null) origin = to;
  };
  const start = (at) => {
    if (origin === null) ticks = 0;
    setTime(at, false);
  };

  const first = (before = Infinity) => {
    let found = null;
    for (const t of timers.values()) if (t.at <= before && (!found || t.at < found.at || (t.at === found.at && t.id < found.id))) found = t;
    return found;
  };
  const runTo = async (to, onError) => {
    to = Math.ceil(to);
    for (let t; (t = first(to));) {
      advance(t.at);
      if (t.every) t.at += t.delay || 1;
      else timers.delete(t.id);
      inCallback = true;
      try {
        if (typeof t.run === 'function') t.run.apply(w, t.kind === 'frame' ? [ticks] : t.args);
        else w.eval(String(t.run));
      } catch (e) {
        onError(e);
      }
      // What the callback left to promises happens before the next timer.
      await task();
      inCallback = false;
    }
    advance(to);
  };
  const stopWaking = () => {
    if (wake !== null) native.clearTimeout(wake);
    wake = null;
  };
  const schedule = () => {
    if (busy || followed === null) return;
    stopWaking();
    const next = first();
    if (!next) return;
    sync();
    wake = native.setTimeout(() => {
      wake = null;
      sync();
      busy = runTo(ticks, (e) => w.reportError(e)).finally(() => { busy = null; schedule(); });
    }, Math.min(LONGEST, Math.max(0, next.at - ticks)));
  };
  const pause = async () => {
    followed = null;
    stopWaking();
    await busy;
  };
  const resume = () => {
    followed = Math.ceil(realTicks());
    schedule();
  };

  /** A popup's first page takes over the window of the empty document before it, and no init script runs for it: the
   * clock stays, that document's timers do not. */
  const adopt = () => {
    if (w.document === document) return;
    document = w.document;
    timers = new Map();
    stopWaking();
    busy = null;
    inCallback = false;
    connect();
  };
  /** Before any use: a new document starts where the steps taken before it leave the clock. */
  const settle = () => {
    adopt();
    if (!steps.length) return;
    let last = null;
    let going = followed !== null;
    for (const [type, at, value] of steps) {
      if (going && last !== null) advance(ticks + at - last);
      last = at;
      if (type === 'install') start(value);
      else if (type === 'setFixedTime') setTime(value, true);
      else if (type === 'setSystemTime') setTime(value, false);
      else if (type === 'fastForward' || type === 'runFor') advance(ticks + value);
      else if (type === 'pauseAt') { going = false; setTime(value, false); }
      else if (type === 'resume') going = true;
    }
    steps = [];
    if (going) {
      advance(ticks + realDate() - last);
      resume();
    } else {
      followed = null;
      stopWaking();
    }
  };
  const now = () => { settle(); sync(); return time; };

  const run = async (to) => {
    let failed = null;
    await runTo(to, (e) => { failed ??= { e }; });
    if (failed) throw failed.e;
  };
  const jump = (to) => {
    if (to < ticks) throw new Error('Cannot fast-forward to the past');
    for (const t of timers.values()) t.at = Math.max(t.at, to);
    return run(to);
  };
  const whilePaused = async (what) => {
    const going = followed !== null;
    sync();
    await pause();
    try {
      await what();
    } finally {
      if (going) resume();
    }
  };
  const acts = {
    install: start,
    setFixedTime: (at) => setTime(at, true),
    setSystemTime: (at) => setTime(at, false),
    runFor: (ms) => {
      if (ms < 0) throw new TypeError('Negative ticks are not supported');
      return whilePaused(() => run(ticks + ms));
    },
    fastForward: (ms) => whilePaused(() => jump(ticks + Math.trunc(ms))),
    pauseAt: async (at) => { sync(); await pause(); await jump(ticks + at - time); },
    resume,
  };

  const add = (kind, run, delay, args = [], every = false) => {
    settle();
    sync();
    delay = +delay;
    if (!Number.isFinite(delay) || delay < 0) delay = 0;
    if (delay > LONGEST) delay = 1;
    const id = ++lastId;
    timers.set(id, { kind, run, delay, args, every, id, at: ticks + (delay || (inCallback ? 1 : 0)) });
    schedule();
    return id;
  };
  const remove = (kind, clear) => (id) => {
    if (timers.get(Number(id))?.kind === kind) timers.delete(Number(id));
    else if (!(id > FIRST_ID)) clear(id);
  };
  const callback = (name, f) => {
    if (typeof f !== 'function') throw new TypeError(`Failed to execute '${name}' on 'Window': parameter 1 is not of type 'Function'.`);
    return f;
  };

  const define = (on, name, value) => Object.defineProperty(on, name, { configurable: true, enumerable: Object.getOwnPropertyDescriptor(on, name)?.enumerable ?? true, writable: true, value });
  const fakes = {
    setTimeout: (f, ms, ...args) => add('timer', f, ms, args),
    setInterval: (f, ms, ...args) => add('timer', f, ms, args, true),
    clearTimeout: remove('timer', native.clearTimeout),
    clearInterval: remove('timer', native.clearInterval),
    requestAnimationFrame: (f) => { callback('requestAnimationFrame', f); settle(); sync(); return add('frame', f, 16 - (ticks % 16)); },
    cancelAnimationFrame: remove('frame', native.cancelAnimationFrame),
    requestIdleCallback: (f, options) => {
      callback('requestIdleCallback', f);
      const quiet = timers.size ? 50 : 0;
      return add('idle', f, options?.timeout ? Math.min(options.timeout, quiet) : quiet, [{ didTimeout: false, timeRemaining: () => 0 }]);
    },
    cancelIdleCallback: remove('idle', native.cancelIdleCallback),
  };
  for (const name in fakes) define(w, name, fakes[name]);

  function Date(...args) {
    if (!new.target) return new NativeDate(now()).toString();
    return Reflect.construct(NativeDate, args.length ? args : [now()], new.target);
  }
  Object.defineProperties(Date, Object.getOwnPropertyDescriptors(NativeDate));
  define(Date, 'now', now);
  define(NativeDate.prototype, 'constructor', Date);
  define(w, 'Date', Date);

  const formats = w.Intl.DateTimeFormat.prototype;
  const format = Object.getOwnPropertyDescriptor(formats, 'format');
  Object.defineProperty(formats, 'format', { ...format, get() {
    const f = format.get.call(this);
    return (date) => f(date === undefined ? now() : date);
  } });
  const { formatToParts } = formats;
  define(formats, 'formatToParts', function (date) { return formatToParts.call(this, date === undefined ? now() : date); });

  if (w.Temporal) {
    const { Now, Instant } = w.Temporal;
    const instant = () => Instant.fromEpochMilliseconds(now());
    const zoned = (zone = Now.timeZoneId()) => instant().toZonedDateTimeISO(zone);
    define(Now, 'instant', instant);
    define(Now, 'zonedDateTimeISO', zoned);
    define(Now, 'plainDateTimeISO', (zone) => zoned(zone).toPlainDateTime());
    define(Now, 'plainDateISO', (zone) => zoned(zone).toPlainDate());
    define(Now, 'plainTimeISO', (zone) => zoned(zone).toPlainTime());
  }

  const passed = () => { settle(); sync(); return ticks; };
  define(performance, 'now', passed);
  Object.defineProperty(performance, 'timeOrigin', { configurable: true, get: () => { settle(); return origin ?? 0; } });
  const stamps = new WeakMap();
  Object.defineProperty(w.Event.prototype, 'timeStamp', { configurable: true, enumerable: true, get() {
    if (!stamps.has(this)) stamps.set(this, passed());
    return stamps.get(this);
  } });
  const { AbortController, DOMException } = w;
  define(w.AbortSignal, 'timeout', (ms) => {
    const c = new AbortController();
    add('timer', () => c.abort(new DOMException('signal timed out', 'TimeoutError')), ms);
    return c.signal;
  });

  const windows = (from, found = []) => {
    try { void from.document; } catch { return found; }
    found.push(from);
    for (let i = 0; i < from.length; i++) windows(from[i], found);
    return found;
  };
  /** Settles when a window lost the document it had: nothing in there runs to its end any more. */
  const left = (win) => {
    const had = win.document;
    let timer;
    const gone = new Promise((done) => {
      const look = () => {
        try { if (!win.closed && win.document === had) { timer = native.setTimeout(look, 50); return; } } catch {}
        done();
      };
      look();
    });
    return { gone, stop: () => native.clearTimeout(timer) };
  };

  const clock = {
    native,
    /** Steps taken before this document, as `[number, type, real time, value]`. A step counts once. */
    note(list) {
      for (const [number, ...step] of list) {
        if (number <= lastStep) continue;
        lastStep = number;
        steps.push(step);
      }
    },
    async act(number, type, value) {
      settle();
      if (number <= lastStep) return;
      lastStep = number;
      await acts[type](value);
    },
    /** One step in this window and every frame it can reach. */
    async step(number, type, value) {
      const ends = await Promise.allSettled(windows(w).map(async (win) => {
        const { gone, stop } = left(win);
        try { await Promise.race([make(win).act(number, type, value), gone]); } finally { stop(); }
      }));
      const failed = ends.find((e) => e.status === 'rejected');
      if (failed) throw failed.reason;
    },
  };
  Object.defineProperty(w, NAME, { value: clock });
  resume();
  return clock;
})(window)

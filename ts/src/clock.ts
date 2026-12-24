// `page.clock` and `context.clock`.

export type ClockStep = { type: string; at: number; value?: number };

/** Milliseconds, or a string such as `08`, `01:00` and `02:34:10`. */
export type Ticks = number | string;

export function parseTicks(ticks: Ticks): number {
  if (typeof ticks === 'number') {
    if (!Number.isFinite(ticks)) throw new Error(`Invalid ticks: ${ticks}`);
    return ticks;
  }
  if (!ticks) return 0;
  if (!/^(\d\d:){0,2}\d\d?$/.test(ticks)) throw new Error(`Clock only understands numbers, 'mm:ss' and 'hh:mm:ss'`);
  let seconds = 0;
  for (const part of ticks.split(':').map(Number)) {
    if (part >= 60) throw new Error(`Invalid time ${ticks}`);
    seconds = seconds * 60 + part;
  }
  return seconds * 1000;
}

export function parseTime(time: number | string | Date): number {
  const ms = typeof time === 'number' ? time : new Date(time).getTime();
  if (!Number.isFinite(ms)) throw new Error(`Invalid date: ${time}`);
  return ms;
}

export class Clock {
  _step: (step: ClockStep) => Promise<void>;
  constructor(step: (step: ClockStep) => Promise<void>) {
    this._step = step;
  }
  /** Takes over dates and timers. Time goes on from `time`, or from the present. */
  async install(options: { time?: number | string | Date } = {}) {
    const at = Date.now();
    await this._step({ type: 'install', at, value: options.time === undefined ? at : parseTime(options.time) });
  }
  /** Dates say `time` from now on; timers go on. */
  async setFixedTime(time: number | string | Date) {
    await this._step({ type: 'setFixedTime', at: Date.now(), value: parseTime(time) });
  }
  /** Dates go on from `time`; no timer fires for it. */
  async setSystemTime(time: number | string | Date) {
    await this._step({ type: 'setSystemTime', at: Date.now(), value: parseTime(time) });
  }
  /** Lets time pass, firing every timer due in it as often as it is due. */
  async runFor(ticks: Ticks) {
    const value = parseTicks(ticks);
    if (value < 0) throw new TypeError('Negative ticks are not supported');
    await this._step({ type: 'runFor', at: Date.now(), value });
  }
  /** Jumps ahead: a timer due in between fires once. */
  async fastForward(ticks: Ticks) {
    const value = parseTicks(ticks);
    if (value < 0) throw new Error('Cannot fast-forward to the past');
    await this._step({ type: 'fastForward', at: Date.now(), value });
  }
  /** Jumps ahead to `time` and stops there. */
  async pauseAt(time: number | string | Date) {
    await this._step({ type: 'pauseAt', at: Date.now(), value: parseTime(time) });
  }
  async resume() {
    await this._step({ type: 'resume', at: Date.now() });
  }
}

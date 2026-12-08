import { Component, ElementRef, OnDestroy, effect, inject, input, viewChild } from '@angular/core';
import { ApiService, InputMessage } from './api';

/** Light-tier viewer: draws CDP screencast jpegs on a canvas and, while the human drives, forwards input. */
@Component({
  selector: 'app-screencast',
  template: `<canvas #cv tabindex="0" (pointerdown)="click($event)" (wheel)="scroll($event)" (keydown)="key($event)"></canvas>`,
  styles: `canvas { max-width: 100%; background: #000; outline: none; display: block; }`,
})
export class Screencast implements OnDestroy {
  private readonly api = inject(ApiService);
  readonly sessionId = input.required<string>();
  readonly interactive = input(false);
  private readonly canvas = viewChild.required<ElementRef<HTMLCanvasElement>>('cv');
  private frames?: WebSocket;
  private inputs?: WebSocket;

  constructor() {
    effect(() => {
      const id = this.sessionId();
      this.frames?.close();
      const ws = new WebSocket(this.api.screencastUrl(id));
      ws.binaryType = 'blob';
      ws.onmessage = async (ev) => {
        const bmp = await createImageBitmap(ev.data as Blob);
        const cv = this.canvas().nativeElement;
        cv.width = bmp.width;
        cv.height = bmp.height;
        cv.getContext('2d')?.drawImage(bmp, 0, 0);
      };
      this.frames = ws;
    });
    effect(() => {
      this.inputs?.close();
      this.inputs = this.interactive() ? new WebSocket(this.api.inputUrl(this.sessionId())) : undefined;
    });
  }

  ngOnDestroy() {
    this.frames?.close();
    this.inputs?.close();
  }

  private send(m: InputMessage) {
    if (this.inputs?.readyState === WebSocket.OPEN) this.inputs.send(JSON.stringify(m));
  }
  private point(ev: MouseEvent) {
    const cv = this.canvas().nativeElement;
    const r = cv.getBoundingClientRect();
    return { x: Math.round(((ev.clientX - r.left) * cv.width) / r.width), y: Math.round(((ev.clientY - r.top) * cv.height) / r.height) };
  }
  click(ev: PointerEvent) {
    this.canvas().nativeElement.focus();
    this.send({ type: 'click', ...this.point(ev) });
  }
  scroll(ev: WheelEvent) {
    if (!this.interactive()) return;
    ev.preventDefault();
    this.send({ type: 'scroll', ...this.point(ev), dy: Math.round(ev.deltaY) });
  }
  key(ev: KeyboardEvent) {
    if (!this.interactive()) return;
    ev.preventDefault();
    if (ev.key.length === 1 && !ev.ctrlKey && !ev.metaKey) this.send({ type: 'text', text: ev.key });
    else this.send({ type: 'key', key: ev.key });
  }
}

import { Component, ElementRef, OnDestroy, effect, inject, input, output, viewChild } from '@angular/core';
import { ApiService, InputMessage, LiveEvent } from './api';

/** Live viewer: one /live socket. Binary frames are drawn on a canvas, text frames are events; input goes out only while the human drives. */
@Component({
  selector: 'app-screencast',
  template: `
    <div class="scope">
      <canvas #cv tabindex="0" role="application" aria-label="Live browser view. The page text is in the Page text section. Press Escape to leave the view." (pointerdown)="click($event)" (wheel)="scroll($event)" (keydown)="key($event)"></canvas>
    </div>
  `,
  // The frame fills the window from its top-left corner and is never drawn larger than its own pixels. Any housing left over (a window taller or narrower than the frame) falls below it, never above or beside.
  styles: `
    :host { display: block; container-type: size; overflow: hidden; }
    canvas { display: block; width: min(100cqw, 100cqh * var(--ar, 1.6), calc(var(--fw, 1280) * 1px)); height: auto; aspect-ratio: var(--ar, 1.6); background: var(--stage); }
  `,
})
export class Screencast implements OnDestroy {
  private readonly api = inject(ApiService);
  readonly sessionId = input.required<string>();
  readonly interactive = input(false);
  readonly live = output<LiveEvent>();
  private readonly canvas = viewChild.required<ElementRef<HTMLCanvasElement>>('cv');
  private socket?: WebSocket;

  constructor() {
    effect(() => {
      const id = this.sessionId();
      this.socket?.close();
      const ws = new WebSocket(this.api.liveUrl(id));
      ws.binaryType = 'blob';
      ws.onmessage = (ev) => this.receive(ev.data);
      this.socket = ws;
    });
  }

  ngOnDestroy() {
    this.socket?.close();
  }

  private async receive(data: unknown) {
    if (typeof data === 'string') {
      try {
        this.live.emit(JSON.parse(data) as LiveEvent);
      } catch {
        // ignore malformed event
      }
      return;
    }
    const bmp = await createImageBitmap(data as Blob);
    const cv = this.canvas().nativeElement;
    cv.width = bmp.width;
    cv.height = bmp.height;
    cv.style.setProperty('--ar', String(bmp.width / bmp.height));
    cv.style.setProperty('--fw', String(bmp.width));
    cv.getContext('2d')?.drawImage(bmp, 0, 0);
    bmp.close();
  }

  private send(m: InputMessage) {
    if (this.interactive() && this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(m));
  }
  /** Maps a pointer position on the scaled canvas to frame pixels. */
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
    // Escape hands the keyboard back to the page, so focus never gets trapped in the view.
    if (ev.key === 'Escape') {
      this.canvas().nativeElement.blur();
      return;
    }
    ev.preventDefault();
    if (ev.key.length === 1 && !ev.ctrlKey && !ev.metaKey) this.send({ type: 'text', text: ev.key });
    else this.send({ type: 'key', key: ev.key });
  }
}

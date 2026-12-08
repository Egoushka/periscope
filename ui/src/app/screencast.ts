import { Component, ElementRef, OnDestroy, effect, inject, input, output, viewChild } from '@angular/core';
import { ApiService, InputMessage, LiveEvent } from './api';

/** Live viewer: one /live socket. Binary frames are drawn on a canvas, text frames are events; input goes out only while the human drives. */
@Component({
  selector: 'app-screencast',
  template: `<canvas #cv tabindex="0" role="application" aria-label="Live browser view. The page text is in the Page text section. Press Escape to leave the view." (pointerdown)="click($event)" (wheel)="scroll($event)" (keydown)="key($event)"></canvas>`,
  // The host is the size container: the frame is drawn as large as the viewport allows at its own aspect ratio, so the remote page gets the whole area.
  styles: `
    :host { display: grid; place-items: center; container-type: size; }
    canvas { display: block; width: min(100cqw, 100cqh * var(--ar, 1.6)); height: auto; aspect-ratio: var(--ar, 1.6); background: var(--stage); }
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

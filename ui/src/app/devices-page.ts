import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, Injector, afterNextRender, inject, linkedSignal, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { BehaviorSubject, EMPTY, catchError, forkJoin, switchMap, tap } from 'rxjs';
import { ApiService, Device, PairingRequest, poll } from './api';

@Component({
  selector: 'app-devices-page',
  template: `
    <header class="top">
      <h1>Devices</h1>
      <p class="intro">A paired Mac can watch your sessions, take over and hand back. Nothing else.</p>
    </header>

    <p role="status" aria-live="polite" class="note">{{ note() }}</p>
    @if (refused()) { <p class="error" role="alert">{{ refused() }}</p> }

    <div class="cols">
    <div class="main">
    @if (state(); as s) {
      @if (rows().length) {
        <section class="waiting" aria-labelledby="waiting-h">
          <h2 id="waiting-h">{{ rows().length > 1 ? 'More than one Mac is asking to pair' : 'A Mac is asking to pair' }}</h2>
          <p class="warn">Accept only if the Mac is in front of you and shows the same code.</p>
          @if (rows().length > 1) { <p class="warn">Only one of these can be yours. If no code matches your Mac, accept none.</p> }
          <ul>
            @for (p of rows(); track p.id) {
              <li [attr.data-pairing]="p.id">
                <div class="what">
                  <span class="name">{{ p.name }}</span>
                  <span class="asked">asked {{ ago(p.askedAt) }}{{ p.gone ? ', no longer waiting' : '' }}</span>
                  <span class="code">{{ grouped(p.code) }}</span>
                </div>
                <button type="button" class="primary" (click)="accept(p)" [disabled]="busy() || p.gone" [attr.aria-label]="'Accept ' + p.name + ', code ' + grouped(p.code)">Accept</button>
              </li>
            }
          </ul>
        </section>
      }

      <section aria-labelledby="list-h">
        <h2 id="list-h">Your Macs</h2>
        @if (s.devices.length) {
          <div class="scroll">
            <table aria-labelledby="list-h">
              <thead>
                <tr><th scope="col">Mac</th><th scope="col">Last used</th><th scope="col">Paired</th><th scope="col" class="end"><span class="sr-only">Actions</span></th></tr>
              </thead>
              <tbody>
                @for (d of s.devices; track d.id) {
                  <tr [attr.data-device]="d.id">
                    <th scope="row">
                      <span class="name">{{ d.name }}</span>
                      @if (d.removalUnsaved) { <span class="unsaved">Signed out, but not saved: remove it again</span> }
                    </th>
                    <td data-label="Last used">@if (d.lastUsed) { <time [attr.datetime]="d.lastUsed" [attr.title]="stamp(d.lastUsed)">{{ ago(d.lastUsed) }}</time> } @else { Never used }</td>
                    <td data-label="Paired"><time [attr.datetime]="d.pairedAt" [attr.title]="stamp(d.pairedAt)">{{ ago(d.pairedAt) }}</time></td>
                    <td class="end">
                      @if (confirming() !== d.id) {
                        <button type="button" class="key rm" (click)="ask(d.id)" [attr.aria-label]="'Remove ' + d.name">Remove</button>
                      }
                    </td>
                  </tr>
                  @if (confirming() === d.id) {
                    <tr class="verify">
                      <td colspan="4">
                        <div class="verify-in">
                          <p id="confirm-text">Remove "{{ d.name }}"? It is signed out at once and must be paired again.</p>
                          <button type="button" class="key sure" (click)="remove(d)" aria-describedby="confirm-text">Yes, remove "{{ d.name }}"</button>
                          <button type="button" class="key" (click)="cancel(d.id)">Cancel</button>
                        </div>
                      </td>
                    </tr>
                  }
                }
              </tbody>
            </table>
          </div>
        } @else {
          <p class="empty">No Mac is paired.</p>
        }
      </section>
    } @else if (!refused()) {
      <p class="muted">Loading...</p>
    }
    </div>

    <section class="pair" aria-labelledby="pair-h">
      <h2 id="pair-h">Pair a Mac</h2>
      <ol>
        <li>Open Periscope on the Mac</li>
        <li>Enter <strong class="address">{{ address }}</strong></li>
        <li>Choose "Pair this Mac"</li>
      </ol>
      <div class="copy">
        <button type="button" class="key" (click)="copyAddress()">Copy address</button>
        <span role="status" aria-live="polite" class="note">{{ copyNote() }}</span>
      </div>
    </section>
    </div>
  `,
  styles: `
    /* The global rule caps this page at 960 px; two columns need the full page width. */
    :host { display: block; max-width: none; padding-bottom: var(--s-6); }
    .top { margin-bottom: var(--s-5); }
    .intro { margin: 0; color: var(--text-2); font-size: var(--fs-15); line-height: 24px; }
    .cols { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 280px); gap: var(--s-6) 48px; align-items: start; margin-top: var(--s-5); }
    .main { min-width: 0; display: grid; gap: var(--s-6); }
    h2 { margin: 0 0 var(--s-3); font-size: var(--fs-17); line-height: 28px; font-weight: 600; }
    .note { margin: 0; font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }
    .note:empty { display: none; }
    .muted, .empty { margin: 0; color: var(--text-2); }

    /* Amber: this waits for the person, as a session that needs them does. */
    .waiting { padding: var(--s-5); border: 1px solid var(--warn-line); border-radius: var(--radius); background: var(--surface); box-shadow: var(--card-shadow); }
    .waiting h2 { color: var(--warn-ink); }
    /* Help, not a second card: it never competes with a request that waits. */
    .pair { padding-left: var(--s-5); border-left: 1px solid var(--line); color: var(--text-2); }
    .pair h2 { font-size: var(--fs-15); }
    .pair ol { margin: 0 0 var(--s-4); padding-left: var(--s-5); font-size: var(--fs-13); line-height: 20px; }
    .pair li { display: list-item; padding: 0 0 var(--s-3); border: 0; }
    .address { overflow-wrap: anywhere; font-weight: 600; color: var(--text); }
    .copy { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-3); }
    .warn { margin: 0 0 var(--s-2); font-size: var(--fs-15); line-height: 24px; }
    ul { list-style: none; margin: 0; padding: 0; }
    li { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-3) var(--s-5); padding-block: var(--s-3); border-top: 1px solid var(--line); }
    li:first-child { border-top: 0; }
    .what { flex: 0 1 480px; min-width: 0; display: grid; gap: var(--s-1); overflow-wrap: anywhere; }
    .name { font-size: var(--fs-15); line-height: 20px; font-weight: 600; color: var(--text); }
    .asked { font-size: var(--fs-13); line-height: 20px; color: var(--text-2); }
    .unsaved { display: block; font-size: var(--fs-13); line-height: 20px; color: var(--danger); }
    .code { font-size: var(--fs-28); line-height: 36px; color: var(--text); font-weight: 600; letter-spacing: 0.08em; font-variant-numeric: tabular-nums; white-space: nowrap; }

    .scroll { overflow-x: auto; padding: 2px; margin: -2px; }
    table { width: 100%; border-collapse: collapse; }
    thead th { height: 40px; box-sizing: border-box; padding: 0 var(--s-4); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 500; color: var(--text-2); border-bottom: 1px solid var(--line-strong); white-space: nowrap; }
    tbody th, tbody td { height: 64px; box-sizing: border-box; padding: 0 var(--s-4); border-bottom: 1px solid var(--line); text-align: left; vertical-align: middle; font-weight: 400; font-size: var(--fs-13); line-height: 20px; white-space: nowrap; }
    tbody th { white-space: normal; overflow-wrap: break-word; }
    table th:first-child, table td:first-child { padding-left: 0; }
    table th:last-child, table td:last-child { padding-right: 0; }
    table th.end, table td.end { text-align: right; }

    /* Accept is the pale neutral cap, as "Create token" is; teal stays for "the person is in control". */
    button.primary { min-height: 44px; padding-inline: var(--s-5); background: oklch(0.93 0.006 250); border-color: oklch(0.97 0.004 250); color: var(--bg); box-shadow: var(--key-edge); font-weight: 600; }
    button.primary:hover:not(:disabled) { background: oklch(0.99 0.002 250); }
    button.primary:active:not(:disabled) { box-shadow: var(--key-pressed); }
    button.primary:disabled { background: var(--surface-2); border-color: var(--line); color: var(--text-2); box-shadow: none; }
    button.key { min-height: 36px; padding: var(--s-1) var(--s-3); border-color: var(--line); background: var(--key-n-face); box-shadow: var(--key-n-edge); color: var(--text); font-size: var(--fs-13); line-height: 20px; font-weight: 500; }
    button.key:hover:not(:disabled) { background: var(--key-n-hover); border-color: var(--line-strong); }
    button.rm { background: transparent; box-shadow: none; color: var(--text-2); }
    button.sure { color: var(--danger); }

    tbody .verify td { height: auto; padding: 0; background: var(--surface); white-space: normal; }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3) var(--s-4); }
    .verify-in p { flex: 1 1 320px; margin: 0; font-size: var(--fs-15); line-height: 24px; }

    /* A narrow screen stacks each row, so a name breaks between words and never letter by letter. */
    @media (max-width: 900px) {
      .cols { grid-template-columns: minmax(0, 1fr); }
      .pair { padding: var(--s-4) 0 0; border-left: 0; border-top: 1px solid var(--line); }
    }

    @media (max-width: 560px) {
      thead { display: none; }
      table, tbody, tbody tr, tbody th, tbody td { display: block; }
      tbody tr { padding-block: var(--s-3); border-bottom: 1px solid var(--line); }
      tbody th, tbody td, table td.end { height: auto; width: auto; padding: 0; border-bottom: 0; text-align: left; white-space: normal; }
      tbody td[data-label]::before { content: attr(data-label) ': '; color: var(--text-2); }
      table td.end { margin-top: var(--s-2); }
      tbody tr.verify { padding: 0; }
      .verify-in { padding-inline: var(--s-3); }
    }
  `,
})
export class DevicesPage {
  private readonly api = inject(ApiService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly reload = new BehaviorSubject<void>(undefined);
  protected readonly address = location.origin;
  protected readonly copyNote = signal('');
  protected readonly note = signal('');
  protected readonly refused = signal('');
  protected readonly busy = signal(false);
  protected readonly confirming = signal('');
  /** Asked for again every few seconds: a Mac's request should appear while the person looks. */
  protected readonly state = toSignal(
    this.reload.pipe(
      switchMap(() =>
        poll(() =>
          forkJoin({ waiting: this.api.pairings(), devices: this.api.devices() }).pipe(
            tap(() => this.refused.set('')),
            catchError((e: unknown) => {
              this.refused.set(e instanceof HttpErrorResponse && e.status === 403 ? 'Devices are managed from a browser sign-in. Sign in again here.' : 'Could not load your devices.');
              return EMPTY;
            }),
          ),
        ),
      ),
    ),
  );

  /**
   * What waits, in the order first seen. A request that leaves keeps its place, so the row under the pointer never
   * turns into another Mac's while one is being compared.
   */
  protected readonly rows = linkedSignal<PairingRequest[], (PairingRequest & { gone: boolean })[]>({
    source: () => this.state()?.waiting ?? [],
    computation: (waiting, before) => {
      if (!waiting.length) return [];
      const seen = before?.value ?? [];
      const left = seen.map((r) => ({ ...r, gone: !waiting.some((w) => w.id === r.id) }));
      return [...left, ...waiting.filter((w) => !seen.some((r) => r.id === w.id)).map((w) => ({ ...w, gone: false }))];
    },
  });

  async copyAddress() {
    try {
      await navigator.clipboard.writeText(this.address);
      this.copyNote.set('Address copied.');
    } catch {
      this.copyNote.set('Copy was blocked. Select the address and copy it by hand.');
    }
  }

  protected grouped(code: string) {
    return `${code.slice(0, 5)} ${code.slice(5)}`;
  }

  protected ago(iso: string) {
    const min = Math.max(0, Math.round((Date.now() - new Date(iso).getTime()) / 60000));
    if (min < 1) return 'just now';
    if (min < 60) return `${min} min ago`;
    const hours = Math.round(min / 60);
    if (hours < 24) return `${hours} h ago`;
    const days = Math.round(hours / 24);
    return days === 1 ? 'yesterday' : `${days} days ago`;
  }

  protected stamp(iso: string) {
    return new Intl.DateTimeFormat('en-GB', { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(iso));
  }

  accept(p: PairingRequest) {
    this.busy.set(true);
    const settle = (message: string) => {
      this.busy.set(false);
      this.note.set(message);
      this.reload.next();
    };
    this.api.acceptPairing(p.id).subscribe({
      next: () => settle(`${p.name} can sign in now.`),
      error: () => settle(`Could not accept ${p.name}. Its code may have run out; pair again on the Mac.`),
    });
  }

  ask(id: string) {
    this.confirming.set(id);
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>('.verify button')?.focus(), { injector: this.injector });
  }

  cancel(id: string) {
    this.confirming.set('');
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>(`[data-device="${id}"] button`)?.focus(), { injector: this.injector });
  }

  remove(d: Device) {
    const settle = (message: string) => {
      this.confirming.set('');
      this.note.set(message);
      this.reload.next();
    };
    this.api.removeDevice(d.id).subscribe({
      next: () => settle(`${d.name} removed.`),
      error: () => settle(`Could not remove ${d.name}. It may already be gone; if it is still listed, remove it again.`),
    });
  }
}

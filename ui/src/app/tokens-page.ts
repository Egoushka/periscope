import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, Injector, OnDestroy, afterNextRender, inject, signal, viewChild } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { BehaviorSubject, EMPTY, catchError, switchMap } from 'rxjs';
import { toSignal } from '@angular/core/rxjs-interop';
import { ApiService, NewToken } from './api';

@Component({
  selector: 'app-tokens-page',
  imports: [FormsModule],
  template: `
    <h1>Agent tokens</h1>
    <p class="lead">These tokens let an agent read your sessions, not act in them.</p>

    @if (created(); as t) {
      <section class="block secret" aria-labelledby="secret-h">
        <h2 id="secret-h">New token: {{ t.name }}</h2>
        <p><strong>Copy it now.</strong> It will not be shown again.</p>
        <div class="row">
          <input class="mono" type="text" readonly aria-label="Token secret" [value]="t.token" (focus)="$any($event.target).select()" />
          <button type="button" (click)="copy(t.token)">Copy token</button>
        </div>
        <p role="status" class="muted">{{ copyNote() }}</p>
        <button type="button" class="primary" (click)="dismiss()">I have copied it</button>
      </section>
    }

    <div class="tokens-layout">
    <section class="block" aria-labelledby="new-h">
      <h2 id="new-h">Create a token</h2>
      <p class="muted">One token per agent. Name it for the agent that will hold it, so you know which one to revoke.</p>
      <form class="form" (ngSubmit)="create()" novalidate>
        <label for="tname">Name</label>
        <input id="tname" #nameInput name="name" [(ngModel)]="name" required maxlength="64" autocomplete="off" placeholder="e.g. claude-desktop"
          aria-describedby="tname-help tname-error" [attr.aria-invalid]="error() ? 'true' : null" />
        <p id="tname-help" class="muted">Letters, digits, dot, dash and underscore, up to 64.</p>
        <p id="tname-error" class="error" role="alert">{{ error() }}</p>
        <button type="submit" class="primary" [disabled]="busy()">Create token</button>
      </form>
    </section>

    <section class="block" aria-labelledby="list-h">
      <h2 id="list-h">Your tokens</h2>
      <p role="status" class="muted">{{ note() }}</p>
      @if (tokens(); as list) {
        <ul class="list">
          @for (t of list; track t.name) {
            <li class="item">
              <div class="who-line">
                <strong>{{ t.name }}</strong>
                <span class="muted"><span class="dot" [class.on]="!!t.lastUsed"></span>{{ t.lastUsed ? 'Used ' + ago(t.lastUsed) : 'Never used' }} - created {{ ago(t.created) }}</span>
              </div>
              @if (confirming() === t.name) {
                <div class="confirm">
                  <span id="confirm-text">Revoke "{{ t.name }}"? Any agent using it loses access.</span>
                  <button type="button" #confirmBtn class="danger" (click)="revoke(t.name)" aria-describedby="confirm-text">Yes, revoke "{{ t.name }}"</button>
                  <button type="button" (click)="confirming.set('')">Cancel</button>
                </div>
              } @else {
                <button type="button" class="danger quiet" (click)="ask(t.name)" [attr.aria-label]="'Revoke ' + t.name">Revoke</button>
              }
            </li>
          } @empty {
            <li class="muted">No tokens yet. Create one to give an agent read access.</li>
          }
        </ul>
      } @else if (loadFailed()) {
        <p class="error">Could not load your tokens.</p>
      } @else {
        <p class="muted">Loading...</p>
      }
    </section>
    </div>

    <section class="block" aria-labelledby="connect-h">
      <h2 id="connect-h">Connect an agent</h2>
      <p class="muted">Point the agent's MCP client at this address and send the token as a bearer header. The token is shown once, when you create it.</p>
      <dl class="facts connect">
        <dt>Endpoint</dt><dd class="mono">{{ endpoint }}</dd>
        <dt>Header</dt><dd class="mono">Authorization: Bearer &lt;token&gt;</dd>
      </dl>
    </section>
  `,
})
export class TokensPage implements OnDestroy {
  protected readonly endpoint = `${location.origin}/mcp`;
  private readonly api = inject(ApiService);
  private readonly injector = inject(Injector);
  private readonly reload = new BehaviorSubject<void>(undefined);
  protected readonly loadFailed = signal(false);
  protected readonly tokens = toSignal(
    this.reload.pipe(
      switchMap(() => {
        this.loadFailed.set(false);
        return this.api.tokens().pipe(
          catchError(() => {
            this.loadFailed.set(true);
            return EMPTY;
          }),
        );
      }),
    ),
  );
  private readonly nameInput = viewChild<ElementRef<HTMLInputElement>>('nameInput');
  private readonly confirmBtn = viewChild<ElementRef<HTMLButtonElement>>('confirmBtn');
  protected name = '';
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly note = signal('');
  protected readonly copyNote = signal('');
  protected readonly confirming = signal('');
  /** Held only while this screen is open; the server never returns it again. */
  protected readonly created = signal<NewToken | null>(null);

  ngOnDestroy() {
    this.created.set(null);
  }

  /** Relative age for a token timestamp; a bare date would hide how stale a token is. */
  protected ago(iso: string) {
    const min = Math.round((new Date(iso).getTime() - Date.now()) / 60000);
    const fmt = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
    for (const [unit, size] of [['day', 1440], ['hour', 60]] as const) {
      if (Math.abs(min) >= size) return fmt.format(Math.round(min / size), unit);
    }
    return fmt.format(min, 'minute');
  }

  create() {
    const name = this.name.trim();
    this.error.set('');
    if (!name) {
      this.error.set('Give the token a name first.');
      return;
    }
    this.busy.set(true);
    this.copyNote.set('');
    this.api.createToken(name).subscribe({
      next: (t) => {
        this.created.set(t);
        this.name = '';
        this.busy.set(false);
        this.reload.next();
      },
      error: (e: unknown) => {
        this.busy.set(false);
        this.error.set(this.createError(e));
      },
    });
  }

  private createError(e: unknown) {
    const status = e instanceof HttpErrorResponse ? e.status : 0;
    if (status === 409) return 'You already have a token with that name. Pick another name.';
    if (status === 400) return 'That name is not allowed. Use letters, digits, dot, dash and underscore, up to 64.';
    if (status === 403) return 'Tokens are managed from a browser sign-in. Sign in again here.';
    return 'Could not create the token. Try again.';
  }

  async copy(secret: string) {
    try {
      await navigator.clipboard.writeText(secret);
      this.copyNote.set('Copied to the clipboard.');
    } catch {
      this.copyNote.set('Copy was blocked. Select the token text and copy it by hand.');
    }
  }

  dismiss() {
    this.created.set(null);
    this.copyNote.set('');
    afterNextRender(() => this.nameInput()?.nativeElement.focus(), { injector: this.injector });
  }

  ask(name: string) {
    this.confirming.set(name);
    afterNextRender(() => this.confirmBtn()?.nativeElement.focus(), { injector: this.injector });
  }

  revoke(name: string) {
    this.api.revokeToken(name).subscribe({
      next: () => {
        this.confirming.set('');
        this.note.set(`Token "${name}" revoked.`);
        this.reload.next();
        afterNextRender(() => this.nameInput()?.nativeElement.focus(), { injector: this.injector });
      },
      error: () => {
        this.confirming.set('');
        this.note.set(`Could not revoke "${name}". It may already be gone.`);
        this.reload.next();
      },
    });
  }
}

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
    <p class="intro">A token lets an agent open and drive your sessions (click, type, navigate), but it never sees what you type while you take over.</p>

    @if (created(); as t) {
      <section class="fresh" aria-labelledby="secret-h">
        <h2 id="secret-h">Token created: {{ t.name }}</h2>
        <p>Copy it now. It is shown once and cannot be recovered.</p>
        <div class="secret-row">
          <input class="secret-val" type="text" readonly aria-label="Token secret" [value]="t.token" (focus)="$any($event.target).select()" />
          <button type="button" class="btn go" (click)="copy(t.token, 'secret')">Copy token</button>
        </div>
        <div class="fresh-foot">
          <p role="status" aria-live="polite" class="note">{{ copyNote() }}</p>
          <button type="button" class="btn" (click)="dismiss()">I have copied it</button>
        </div>
      </section>
    }

    <section class="panel" aria-labelledby="list-h">
      <div class="panel-head"><h2 id="list-h">Your tokens</h2></div>
      <form class="create" (ngSubmit)="create()" novalidate>
        <label for="tname">Name a new token</label>
        <div class="create-row">
          <input id="tname" #nameInput name="name" [(ngModel)]="name" required maxlength="64" autocomplete="off" placeholder="e.g. claude-desktop"
            aria-describedby="tname-help tname-error" [attr.aria-invalid]="error() ? 'true' : null" />
          <button type="submit" class="btn go" [disabled]="busy()">Create token</button>
        </div>
        <p id="tname-help" class="muted">One token per agent, named for it, so you know which to revoke. Letters, digits, dot, dash and underscore, up to 64.</p>
        <p id="tname-error" class="error" role="alert">{{ error() }}</p>
      </form>
      <p role="status" aria-live="polite" class="note">{{ note() }}</p>
      @if (tokens(); as list) {
        @if (list.length) {
          <table aria-labelledby="list-h">
            <thead>
              <tr><th scope="col">Token</th><th scope="col">Last used</th><th scope="col">Created</th><th scope="col" class="end">Actions</th></tr>
            </thead>
            <tbody>
              @for (t of list; track t.name) {
                <tr [attr.data-token]="t.name" [class.picked]="confirming() === t.name">
                  <th scope="row"><span class="name">{{ t.name }}</span></th>
                  <td class="use"><span [class.on]="!!t.lastUsed"><i aria-hidden="true"></i>{{ t.lastUsed ? ago(t.lastUsed) : 'Never' }}</span></td>
                  <td class="use">{{ ago(t.created) }}</td>
                  <td class="end">
                    @if (confirming() !== t.name) {
                      <button type="button" class="rm" (click)="ask(t.name)" [attr.aria-label]="'Revoke ' + t.name">Revoke</button>
                    }
                  </td>
                </tr>
                @if (confirming() === t.name) {
                  <tr class="verify">
                    <td colspan="4">
                      <div class="verify-in">
                        <p id="confirm-text">Revoke "{{ t.name }}"? Any agent using it loses access at once.</p>
                        <button type="button" #confirmBtn class="btn hot" (click)="revoke(t.name)" aria-describedby="confirm-text">Yes, revoke "{{ t.name }}"</button>
                        <button type="button" class="btn" (click)="cancel(t.name)">Cancel</button>
                      </div>
                    </td>
                  </tr>
                }
              }
            </tbody>
          </table>
        } @else {
          <p class="empty">No tokens yet. Name one above to give an agent access to your sessions.</p>
        }
      } @else if (loadFailed()) {
        <p class="error empty">Could not load your tokens.</p>
      } @else {
        <p class="muted empty">Loading...</p>
      }
    </section>

    <section class="panel connect" aria-labelledby="connect-h">
      <div class="connect-text">
        <h2 id="connect-h">Connect an agent</h2>
        <ol>
          <li>Create a token above and copy it.</li>
          <li>Paste this config into the agent's MCP client.</li>
          <li>Replace <code>&lt;your token&gt;</code> with the token.</li>
        </ol>
      </div>
      <div class="code">
        <div class="code-head">
          <span id="cfg-label">MCP client config (JSON)</span>
          <span role="status" aria-live="polite" class="note">{{ configNote() }}</span>
          <button type="button" class="btn" (click)="copy(config, 'config')">Copy config</button>
        </div>
        <pre tabindex="0" aria-labelledby="cfg-label"><code>{{ config }}</code></pre>
      </div>
    </section>
  `,
  styles: `
    :host { display: block; padding-bottom: var(--s-6); }
    .intro { max-width: 64ch; margin: 0 0 var(--s-5); color: var(--text-2); font-size: var(--fs-17); line-height: 28px; text-wrap: pretty; }
    .note { margin: 0; font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }

    .btn { display: inline-flex; align-items: center; padding-inline: var(--s-4); background: var(--surface-2); box-shadow: inset 0 -2px 0 oklch(0 0 0 / 0.25); }
    .btn:active:not(:disabled) { box-shadow: inset 0 2px 3px oklch(0 0 0 / 0.35); }
    .btn.go { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; box-shadow: inset 0 -2px 0 oklch(0.6 0.11 195); }
    .btn.hot { background: color-mix(in oklch, var(--danger) 22%, var(--surface)); border-color: var(--danger); font-weight: 600; box-shadow: inset 0 -2px 0 color-mix(in oklch, var(--danger) 55%, black); }

    .fresh { margin: 0 0 var(--s-5); padding: var(--s-4) var(--s-5); border: 1px solid var(--accent); border-radius: var(--radius); background: var(--accent-tint); }
    .secret-row { display: flex; gap: var(--s-2); }
    .secret-val { flex: 1; min-width: 0; font-family: var(--font-mono); font-size: var(--fs-13); background: var(--bg); }
    .fresh-foot { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--s-3); margin-top: var(--s-3); }

    .panel { margin: 0 0 var(--s-5); background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); overflow: clip; }
    .panel-head { display: flex; align-items: center; gap: var(--s-2); padding: var(--s-4) var(--s-5) var(--s-3); }
    .panel-head h2, .connect h2, .fresh p { margin: 0; }

    .create { display: grid; gap: var(--s-1); padding: var(--s-3) var(--s-5) var(--s-4); background: var(--surface-2); border-block: 1px solid var(--line); }
    .create .error:empty, .note:empty { display: none; }
    .create label { font-size: var(--fs-13); line-height: 20px; font-weight: 600; }
    .create-row { display: flex; gap: var(--s-2); }
    .create-row input { flex: 0 1 360px; width: auto; min-width: 0; background: var(--bg); }
    .create p, .panel > .note { margin: 0; }

    table { width: 100%; border-collapse: collapse; }
    thead th { padding: var(--s-3) var(--s-3) var(--s-2); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 500; color: var(--text-2); }
    th:first-child { padding-left: var(--s-5); width: 46%; }
    tbody th, tbody td { padding: var(--s-3); border-top: 1px solid var(--line); text-align: left; vertical-align: middle; }
    tbody th { font-weight: 600; }
    td:last-child { padding-right: var(--s-5); }
    .name { overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-15); line-height: 24px; font-weight: 500; color: var(--text); }
    .use { white-space: nowrap; color: var(--text-2); }
    .use span { display: inline-flex; align-items: center; gap: var(--s-2); }
    .use i { width: 8px; height: 8px; box-sizing: border-box; border: 1.5px solid var(--text-2); border-radius: 50%; }
    .on i { background: var(--ok); border-color: var(--ok); }
    table th.end, table td.end { text-align: right; white-space: nowrap; width: 1%; }
    tbody tr:not(.verify):hover { background: var(--surface-2); }

    .rm { min-height: 32px; padding: var(--s-1) var(--s-3); border: 1px solid transparent; border-radius: var(--radius-sm); background: transparent; color: var(--text-2); font-size: var(--fs-13); font-weight: 500; }
    tr:hover .rm, .rm:focus-visible { color: var(--danger); border-color: var(--line-strong); background: var(--surface); }
    .rm:hover { background: color-mix(in oklch, var(--danger) 16%, var(--surface)); border-color: var(--danger); }
    .verify td { padding: 0; border-top: 0; background: color-mix(in oklch, var(--danger) 12%, var(--surface)); border-left: 3px solid var(--danger); }
    .verify-in p { flex: 1 1 280px; margin: 0; }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3) var(--s-5) var(--s-3) calc(var(--s-5) - 3px); }
    .empty { margin: 0; padding: var(--s-5); color: var(--text-2); }

    .connect { display: grid; grid-template-columns: minmax(0, 280px) minmax(0, 1fr); gap: var(--s-5); padding: var(--s-5); align-items: start; }
    .connect ol { margin: var(--s-3) 0 0; padding-left: var(--s-5); color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }
    .code { min-width: 0; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--bg); overflow: clip; }
    .code-head { display: flex; align-items: center; gap: var(--s-3); padding: var(--s-2) var(--s-2) var(--s-2) var(--s-4); border-bottom: 1px solid var(--line); background: var(--surface-2); font-size: var(--fs-13); font-weight: 500; }
    .code-head span:first-child { flex: 1; color: var(--text-2); }
    pre { margin: 0; padding: var(--s-4); overflow-x: auto; font-family: var(--font-mono); font-size: var(--fs-13); line-height: 20px; }
    pre code { font: inherit; color: var(--text); }
    @media (max-width: 820px) { .connect { grid-template-columns: 1fr; } .create-row, .secret-row { flex-wrap: wrap; } }
  `,
})
export class TokensPage implements OnDestroy {
  protected readonly endpoint = `${location.origin}/mcp`;
  private readonly api = inject(ApiService);
  private readonly injector = inject(Injector);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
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
  protected readonly configNote = signal('');
  /** Placeholder only: the real secret is shown once, in its own panel. */
  protected readonly config = JSON.stringify(
    { mcpServers: { periscope: { type: 'http', url: this.endpoint, headers: { Authorization: 'Bearer <your token>' } } } },
    null,
    2,
  );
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

  async copy(text: string, what: 'secret' | 'config') {
    const note = what === 'secret' ? this.copyNote : this.configNote;
    try {
      await navigator.clipboard.writeText(text);
      note.set(what === 'secret' ? 'Token copied to the clipboard.' : 'Config copied to the clipboard.');
    } catch {
      note.set('Copy was blocked. Select the text and copy it by hand.');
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

  cancel(name: string) {
    this.confirming.set('');
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>(`[data-token="${name}"] .rm`)?.focus(), { injector: this.injector });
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

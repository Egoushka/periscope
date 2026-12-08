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
    <div class="col">
      <h1>Agent tokens</h1>
      <p class="intro">A token lets an agent open and drive your sessions (click, type, navigate), but it never sees what you type while you take over.</p>

      @if (created(); as t) {
        <section class="fresh" aria-labelledby="secret-h">
          <h2 id="secret-h">Token created: {{ t.name }}</h2>
          <p>Copy it now. It is shown once and cannot be recovered.</p>
          <div class="row">
            <input class="secret-val" type="text" readonly aria-label="Token secret" [value]="t.token" (focus)="$any($event.target).select()" />
            <button type="button" class="primary" (click)="copy(t.token, 'secret')">Copy token</button>
          </div>
          <div class="fresh-foot">
            <p role="status" aria-live="polite" class="note">{{ copyNote() }}</p>
            <button type="button" (click)="dismiss()">I have copied it</button>
          </div>
        </section>
      }

      <section class="sec first" aria-labelledby="list-h">
        <h2 id="list-h">Your tokens</h2>
        <p role="status" aria-live="polite" class="note">{{ note() }}</p>
        @if (tokens(); as list) {
          @if (list.length) {
            <div class="scroll">
              <table aria-labelledby="list-h">
                <thead>
                  <tr><th scope="col">Token</th><th scope="col">Last used</th><th scope="col">Created</th><th scope="col" class="end">Actions</th></tr>
                </thead>
                <tbody>
                  @for (t of list; track t.name) {
                    <tr [attr.data-token]="t.name">
                      <th scope="row">
                        <span class="who">
                          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="15" r="4"/><path d="m11 12 8-8M16 7l3 3"/></svg>
                          <span class="name">{{ t.name }}</span>
                        </span>
                      </th>
                      <td class="use"><span class="st" [class.on]="!!t.lastUsed"><i aria-hidden="true"></i>{{ t.lastUsed ? ago(t.lastUsed) : 'Never' }}</span></td>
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
                            <button type="button" #confirmBtn class="danger" (click)="revoke(t.name)" aria-describedby="confirm-text">Yes, revoke "{{ t.name }}"</button>
                            <button type="button" (click)="cancel(t.name)">Cancel</button>
                          </div>
                        </td>
                      </tr>
                    }
                  }
                </tbody>
              </table>
            </div>
          } @else {
            <p class="empty">No tokens yet. Name one below to give an agent access to your sessions.</p>
          }
        } @else if (loadFailed()) {
          <p class="error">Could not load your tokens.</p>
        } @else {
          <p class="muted">Loading...</p>
        }

        <form class="create" (ngSubmit)="create()" novalidate>
          <label for="tname">Name a new token</label>
          <div class="row">
            <input id="tname" #nameInput name="name" [(ngModel)]="name" required maxlength="64" autocomplete="off" placeholder="e.g. claude-desktop"
              aria-describedby="tname-help tname-error" [attr.aria-invalid]="error() ? 'true' : null" />
            <button type="submit" class="primary" [disabled]="busy()">Create token</button>
          </div>
          <p id="tname-help" class="help">One token per agent, named for it, so you know which to revoke. Letters, digits, dot, dash and underscore, up to 64.</p>
          <p id="tname-error" class="error" role="alert">{{ error() }}</p>
        </form>
      </section>

      <section class="sec" aria-labelledby="connect-h">
        <h2 id="connect-h">Connect an agent</h2>
        <ol>
          <li>Create a token and copy it.</li>
          <li>Paste this config into the agent's MCP client.</li>
          <li>Replace <code>&lt;your token&gt;</code> with the token.</li>
        </ol>
        <div class="code">
          <div class="code-head">
            <span id="cfg-label">MCP client config (JSON)</span>
            <span role="status" aria-live="polite" class="note">{{ configNote() }}</span>
            <button type="button" (click)="copy(config, 'config')">Copy config</button>
          </div>
          <pre tabindex="0" aria-labelledby="cfg-label"><code>{{ config }}</code></pre>
        </div>
      </section>
    </div>
  `,
  styles: `
    :host { display: grid; grid-template-columns: minmax(0, 800px); justify-content: center; padding-bottom: var(--s-6); }
    .col { min-width: 0; }
    .intro { margin: 0 0 var(--s-5); color: var(--text-2); font-size: var(--fs-15); line-height: 24px; text-wrap: pretty; }
    .note { margin: 0; font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }
    .note:empty, .error:empty { display: none; }
    .muted, .empty { margin: 0; color: var(--text-2); }
    .empty { padding-block: var(--s-3); }
    .row { display: flex; gap: var(--s-2); align-items: center; }
    .row input { flex: 1 1 auto; min-width: 0; background: var(--bg); }

    .sec { padding-top: var(--s-5); margin-top: var(--s-5); border-top: 1px solid var(--line); }
    .sec.first { margin-top: 0; padding-top: 0; border-top: 0; }
    .sec h2 { margin: 0 0 var(--s-2); }

    .fresh { margin: 0 0 var(--s-5); padding: var(--s-4); border-radius: var(--radius); background: var(--surface); }
    .fresh h2, .fresh p { margin: 0 0 var(--s-2); }
    .secret-val { font-family: var(--font-mono); font-size: var(--fs-13); }
    .fresh-foot { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--s-3); margin-top: var(--s-3); }
    .fresh-foot p { margin: 0; }

    .scroll { overflow-x: auto; padding: 2px; margin: -2px; }
    table { width: 100%; border-collapse: collapse; }
    thead th { padding: 0 var(--s-3) var(--s-2); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 500; color: var(--text-2); border-bottom: 1px solid var(--line); }
    tbody th, tbody td { height: 56px; box-sizing: border-box; padding: 0 var(--s-3); border-bottom: 1px solid var(--line); text-align: left; vertical-align: middle; white-space: nowrap; }
    table th:first-child, table td:first-child { padding-left: 0; }
    table th:last-child, table td:last-child { padding-right: 0; }
    tbody th { font-weight: 500; }
    table th.end, table td.end { text-align: right; width: 1%; }
    .who { display: inline-flex; align-items: center; gap: var(--s-2); }
    .who svg { flex: none; color: var(--text-2); }
    .name { font-family: var(--font-mono); font-size: var(--fs-15); line-height: 24px; color: var(--text); }
    .use { color: var(--text-2); font-size: var(--fs-13); }
    .st { display: inline-flex; align-items: center; gap: var(--s-2); }
    .st i { width: 8px; height: 8px; box-sizing: border-box; border: 1.5px solid var(--text-2); border-radius: 50%; }
    .st.on i { background: var(--ok); border-color: var(--ok); }

    .rm, .verify button { min-height: 32px; padding: var(--s-1) var(--s-3); border-color: var(--line); font-size: var(--fs-13); }
    .rm:hover:not(:disabled), .verify button:hover:not(:disabled) { border-color: var(--line-strong); }
    .rm:hover:not(:disabled), .rm:focus-visible { color: var(--danger); border-color: var(--danger); }
    .verify button.danger { border-color: var(--danger); }
    tbody .verify td { height: auto; padding: 0; background: var(--surface); }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3) var(--s-4); white-space: normal; }
    .verify-in p { flex: 1 1 320px; margin: 0; }

    .create { display: grid; gap: var(--s-1); margin-top: var(--s-5); }
    .create label { font-size: var(--fs-13); line-height: 20px; font-weight: 600; }
    .create .row input { flex: 0 1 360px; }
    .create p { margin: 0; }
    .help { color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }

    ol { margin: 0 0 var(--s-4); padding-left: var(--s-5); color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }
    .code { border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--recess); }
    .code-head { display: flex; align-items: center; gap: var(--s-3); padding: var(--s-2) var(--s-2) var(--s-2) var(--s-4); border-bottom: 1px solid var(--line); font-size: var(--fs-13); font-weight: 500; }
    .code-head > span:first-child { flex: 1; color: var(--text-2); }
    .code-head button { min-height: 32px; padding: var(--s-1) var(--s-3); border-color: var(--line); font-size: var(--fs-13); }
    pre { margin: 0; padding: var(--s-4); overflow-x: auto; font-family: var(--font-mono); font-size: var(--fs-13); line-height: 20px; }
    pre code { font: inherit; color: var(--text); }
    @media (max-width: 640px) { .row { flex-wrap: wrap; } }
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

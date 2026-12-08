import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, Injector, OnDestroy, afterNextRender, inject, signal, viewChild } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { BehaviorSubject, EMPTY, catchError, switchMap } from 'rxjs';
import { toSignal } from '@angular/core/rxjs-interop';
import { ApiService, NewToken, TokenInfo } from './api';

@Component({
  selector: 'app-tokens-page',
  imports: [FormsModule],
  template: `
    <header class="top">
      <h1>Agent tokens</h1>
      <p class="intro">A token lets an agent open and drive your sessions. It never sees what you type while you take over.</p>
    </header>

    <div class="cols">
      <div class="main">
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

        <form class="create" (ngSubmit)="create()" novalidate>
          <label for="tname">Name the agent this token is for</label>
          <div class="row">
            <input id="tname" #nameInput name="name" [(ngModel)]="name" required maxlength="64" autocomplete="off" placeholder="claude-desktop"
              aria-describedby="tname-help tname-error" [attr.aria-invalid]="error() ? 'true' : null" />
            <button type="submit" class="primary" [disabled]="busy()">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="15" r="4"/><path d="m11 12 8-8M16 7l3 3"/></svg>
              Create token
            </button>
          </div>
          <p id="tname-error" class="error" role="alert">{{ error() }}</p>
          <p id="tname-help" class="help">One token per agent, so you know which to revoke. Letters, digits, dot, dash and underscore, up to 64.</p>
        </form>

        <section class="list" aria-labelledby="list-h">
          <div class="sec-head">
            <h2 id="list-h">Your tokens</h2>
            @if (tokens(); as list) {
              @if (list.length) { <p class="tally">{{ summary(list) }}</p> }
            }
          </div>
          <p role="status" aria-live="polite" class="note">{{ note() }}</p>
          @if (tokens(); as list) {
            @if (list.length) {
              <div class="scroll">
                <table aria-labelledby="list-h">
                  <thead>
                    <tr><th scope="col">Token</th><th scope="col">Last used</th><th scope="col">Created</th><th scope="col" class="end"><span class="sr-only">Actions</span></th></tr>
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
                        <td>
                          <span class="st" [class.on]="!!t.lastUsed"><i aria-hidden="true"></i>
                            @if (t.lastUsed) { <time [attr.datetime]="t.lastUsed" [attr.title]="stamp(t.lastUsed)">{{ ago(t.lastUsed) }}</time> } @else { Never used }
                          </span>
                        </td>
                        <td><time [attr.datetime]="t.created" [attr.title]="stamp(t.created)">{{ ago(t.created) }}</time></td>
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
              <p class="empty">No tokens yet. Name one above to give an agent access to your sessions.</p>
            }
          } @else if (loadFailed()) {
            <p class="error">Could not load your tokens.</p>
          } @else {
            <p class="muted">Loading...</p>
          }
        </section>
      </div>

      <section class="connect" aria-labelledby="connect-h">
        <h2 id="connect-h">Connect an agent</h2>
        <ol>
          <li>Create a token and copy it.</li>
          <li>Paste this config into the agent's MCP client.</li>
          <li>Put the token in place of "&lt;your token&gt;".</li>
        </ol>
        <div class="code">
          <div class="code-head">
            <span id="cfg-label">MCP client config</span>
            <span role="status" aria-live="polite" class="note">{{ configNote() }}</span>
            <button type="button" (click)="copy(config, 'config')">Copy config</button>
          </div>
          <pre tabindex="0" aria-labelledby="cfg-label"><code>{{ config }}</code></pre>
        </div>
      </section>
    </div>
  `,
  styles: `
    /* The global rule caps this page at 960 px; two columns need the full page width. */
    :host { display: block; max-width: none; padding-bottom: var(--s-6); }
    .top { margin-bottom: var(--s-6); }
    .intro { margin: 0; color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }
    .cols { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 448px); gap: var(--s-6) 48px; align-items: start; }
    .main { min-width: 0; display: grid; gap: var(--s-6); }
    h2 { margin: 0; font-size: var(--fs-13); line-height: 20px; font-weight: 600; color: var(--text-2); }
    .note { margin: 0; font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }
    .note:empty, .error:empty { display: none; }
    .muted, .empty { margin: 0; color: var(--text-2); }
    .empty { padding-block: var(--s-3); }
    .row { display: flex; gap: var(--s-2); align-items: center; margin: 0; }
    .row input { flex: 1 1 auto; min-width: 0; background: var(--recess); box-shadow: var(--recess-edge); }

    /* The primary key here is a pale neutral cap: teal is kept for "the person is in control". */
    button.primary { min-height: 44px; background: oklch(0.93 0.006 250); border-color: oklch(0.97 0.004 250); color: var(--bg); box-shadow: var(--key-edge); }
    button.primary:hover:not(:disabled) { background: oklch(0.99 0.002 250); }
    button.primary:active:not(:disabled) { box-shadow: var(--key-pressed); }
    button.primary:disabled { background: var(--surface-2); border-color: var(--line); color: var(--text-2); box-shadow: none; }

    .create, .fresh { padding: var(--s-5); border: 1px solid var(--line); border-radius: var(--radius); background: var(--surface); box-shadow: var(--card-shadow); }
    .create { display: grid; gap: var(--s-3); }
    .create label { font-family: var(--font-display); font-size: var(--fs-20); line-height: 28px; font-weight: 600; letter-spacing: -0.01em; }
    .create input { flex: 0 1 280px; min-height: 44px; }
    .create p { margin: 0; }
    .help { color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }

    .fresh { border-color: var(--line-strong); }
    .fresh h2 { margin-bottom: var(--s-1); font-size: var(--fs-17); line-height: 28px; color: var(--text); }
    .fresh p { margin: 0 0 var(--s-3); color: var(--text-2); }
    .secret-val { min-height: 44px; font-family: var(--font-mono); font-size: var(--fs-13); }
    .fresh-foot { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--s-3); margin-top: var(--s-3); }
    .fresh-foot p { margin: 0; }

    .sec-head { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: var(--s-1) var(--s-4); margin-bottom: var(--s-3); }
    .tally { margin: 0; font-size: var(--fs-13); line-height: 20px; color: var(--text-2); }
    .scroll { overflow-x: auto; padding: 2px; margin: -2px; }
    table { width: 100%; border-collapse: collapse; }
    thead th { padding: var(--s-2) var(--s-3); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 600; color: var(--text-2); background: var(--surface); border-block: 1px solid var(--line); }
    tbody th, tbody td { height: 56px; box-sizing: border-box; padding: var(--s-2) var(--s-3); border-bottom: 1px solid var(--line); text-align: left; vertical-align: middle; font-size: var(--fs-15); line-height: 24px; color: var(--text); }
    tbody th { font-weight: 600; overflow-wrap: anywhere; }
    /* Narrow columns shrink to their content so the name gets the rest and does not wrap early. */
    thead th:not(:first-child), tbody td { width: 1%; white-space: nowrap; }
    table th.end, table td.end { text-align: right; }
    .who { display: inline-flex; align-items: center; gap: var(--s-2); }
    .who svg { flex: none; color: var(--text-2); }
    .name { font-size: var(--fs-15); line-height: 24px; color: var(--text); }
    .st { display: inline-flex; align-items: center; gap: var(--s-2); color: var(--text-2); }
    .st.on { color: var(--text); }
    .st i { width: 8px; height: 8px; box-sizing: border-box; border: 1.5px solid var(--text-2); border-radius: 50%; }
    .st.on i { background: var(--ok); border-color: var(--ok); }

    .rm, .verify button { min-height: 32px; padding: var(--s-1) var(--s-3); border-color: var(--line); font-size: var(--fs-13); }
    .rm:hover:not(:disabled), .verify button:hover:not(:disabled) { border-color: var(--line-strong); }
    .rm:hover:not(:disabled), .rm:focus-visible { color: var(--danger); border-color: var(--danger); }
    .verify button.danger { border-color: var(--danger); }
    tbody .verify td { height: auto; padding: 0; background: var(--surface); }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3); white-space: normal; }
    .verify-in p { flex: 1 1 320px; margin: 0; }

    .connect { min-width: 0; }
    .connect h2 { margin-bottom: var(--s-3); }
    ol { margin: 0 0 var(--s-4); padding-left: var(--s-5); font-size: var(--fs-15); line-height: 24px; color: var(--text); }
    ol li::marker { color: var(--text-2); }
    .code { border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--recess); box-shadow: var(--recess-edge); }
    .code-head { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-1) var(--s-3); padding: var(--s-2) var(--s-2) var(--s-2) var(--s-4); border-bottom: 1px solid var(--line); font-size: var(--fs-13); line-height: 20px; font-weight: 500; }
    .code-head > span:first-child { flex: 1; color: var(--text-2); }
    .code-head button { min-height: 32px; padding: var(--s-1) var(--s-3); border-color: var(--line); font-size: var(--fs-13); }
    pre { margin: 0; padding: var(--s-4); overflow-x: auto; font-family: var(--font-mono); font-size: var(--fs-13); line-height: 20px; }
    pre code { font: inherit; color: var(--text); }
    @media (max-width: 960px) { .cols { grid-template-columns: minmax(0, 1fr); } }
    @media (max-width: 640px) { .row { flex-wrap: wrap; } .create input { flex-basis: 100%; } }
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

  protected summary(list: TokenInfo[]) {
    const idle = list.filter((t) => !t.lastUsed).length;
    const total = `${list.length} ${list.length === 1 ? 'token' : 'tokens'}`;
    return idle ? `${total}, ${idle} never used` : total;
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

import { Component, ElementRef, Injector, afterNextRender, computed, inject, signal } from '@angular/core';
import { ApiService, PersonCounts } from './api';
import { Auth } from './auth';

type Kind = 'disable' | 'enable' | 'revoke';

@Component({
  selector: 'app-people-page',
  
  template: `
    <h1>People</h1>
    <p class="intro">Who uses this Periscope. Counts only: nothing from anyone's sessions is shown here.</p>
    <p class="source">People are added by the sign-in proxy in front of Periscope, not here.</p>
    @if (failed()) {
      <p class="error" role="alert">This view is for admins signed in from a browser.</p>
    } @else if (rows(); as list) {
      <p class="note" role="status" aria-live="polite">{{ note() }}</p>
      <table aria-label="People: state, sessions, tokens and actions">
        <thead>
          <tr><th scope="col">Person</th><th scope="col">State</th><th scope="col" class="num">Sessions</th><th scope="col" class="num">Tokens</th><th scope="col" class="end">Actions</th></tr>
        </thead>
        <tbody>
          @for (p of list; track p.person) {
            <tr [attr.data-person]="p.person" [class.off]="p.disabled">
              <th scope="row">
                <span class="name">{{ p.person }}</span>
                @if (p.person === me()) { <span class="tag">You</span> } @else if (p.person === 'owner') { <span class="tag">Built-in</span> }
              </th>
              <td><span class="st" [class.off]="p.disabled"><i aria-hidden="true"></i>{{ p.disabled ? 'Disabled' : 'Active' }}</span></td>
              <td class="num" [class.zero]="!p.sessions">{{ p.sessions }}</td>
              <td class="num" [class.zero]="!p.tokens">{{ p.tokens }}</td>
              <td class="end">
                @if (actionable(p)) {
                  @if (confirming()?.person !== p.person) {
                    <div class="ops">
                      @if (p.tokens) { <button type="button" class="btn" (click)="ask(p.person, 'revoke')" [attr.aria-label]="'Revoke tokens for ' + p.person">Revoke tokens</button> }
                      <button type="button" class="btn" [class.hot]="!p.disabled" [class.go]="p.disabled" (click)="ask(p.person, p.disabled ? 'enable' : 'disable')" [attr.aria-label]="(p.disabled ? 'Enable ' : 'Disable ') + p.person">{{ p.disabled ? 'Enable' : 'Disable' }}</button>
                    </div>
                  }
                } @else {
                  <span class="why">{{ why(p) }}</span>
                }
              </td>
            </tr>
            @if (confirming(); as c) {
              @if (c.person === p.person) {
                <tr class="verify">
                  <td colspan="5">
                    <div class="verify-in">
                      <p [id]="'confirm-' + p.person">{{ question(c) }}</p>
                      <button type="button" class="btn" [class.hot]="c.kind !== 'enable'" [class.go]="c.kind === 'enable'" (click)="run(c)" [attr.aria-describedby]="'confirm-' + p.person">{{ yes(c) }}</button>
                      <button type="button" class="btn" (click)="cancel(p.person)">Cancel</button>
                    </div>
                  </td>
                </tr>
              }
            }
          } @empty {
            <tr><td colspan="5" class="empty">Nobody yet.</td></tr>
          }
        </tbody>
      </table>
    } @else {
      <p class="muted">Loading...</p>
    }
  `,
  styles: `
    :host { display: block; padding-bottom: var(--s-6); }
    .intro { max-width: 64ch; margin: 0 0 var(--s-1); color: var(--text-2); font-size: var(--fs-17); line-height: 28px; }
    .source { margin: 0 0 var(--s-5); color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }
    .note { margin: 0 0 var(--s-2); font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }
    .note:empty { display: none; }
    .muted { color: var(--text-2); }

    table { width: max-content; min-width: min(100%, 640px); max-width: 100%; border-collapse: separate; border-spacing: 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); overflow: clip; }
    thead th { padding: var(--s-3) var(--s-4) var(--s-2); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 500; color: var(--text-2); background: var(--surface-2); border-bottom: 1px solid var(--line); }
    tbody th, tbody td { padding: var(--s-3) var(--s-4); border-top: 1px solid var(--line); text-align: left; vertical-align: middle; }
    tbody tr:first-child th, tbody tr:first-child td { border-top: 0; }
    tbody th { font-weight: 600; white-space: nowrap; }
    table th.num, table td.num { text-align: right; font-variant-numeric: tabular-nums; }
    td.num { font-weight: 600; }
    td.num.zero { color: var(--text-2); font-weight: 400; }
    table th.end, table td.end { text-align: right; }
    td.end { white-space: nowrap; }
    tbody tr:not(.verify):hover { background: var(--surface-2); }
    tr.off .name { color: var(--text-2); }

    .name { font-size: var(--fs-15); }
    .tag { margin-left: var(--s-2); padding: 2px var(--s-2); border: 1px solid var(--line-strong); border-radius: var(--radius-sm); color: var(--text-2); font-size: var(--fs-12); line-height: 16px; font-weight: 500; }
    .st { display: inline-flex; align-items: center; gap: var(--s-2); color: var(--text); font-size: var(--fs-13); }
    .st i { width: 8px; height: 8px; box-sizing: border-box; border-radius: 50%; background: var(--ok); }
    .st.off { color: var(--danger); font-weight: 600; }
    .st.off i { background: transparent; border: 2px solid var(--danger); }
    .why { color: var(--text-2); font-size: var(--fs-13); }

    .ops { display: flex; gap: var(--s-2); justify-content: flex-end; }
    .btn { display: inline-flex; align-items: center; justify-content: center; min-height: 32px; padding: var(--s-1) var(--s-3); border: 1px solid var(--line-strong); border-radius: var(--radius-sm); background: var(--surface-2); color: var(--text); font-size: var(--fs-13); font-weight: 500; box-shadow: inset 0 -2px 0 oklch(0 0 0 / 0.25); }
    .btn:hover:not(:disabled) { background: var(--line); }
    .btn:active:not(:disabled) { transform: translateY(1px); box-shadow: inset 0 2px 3px oklch(0 0 0 / 0.35); }
    .btn.go { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; box-shadow: inset 0 -2px 0 oklch(0.6 0.11 195); }
    .btn.go:hover:not(:disabled) { background: var(--accent-hover); }
    .btn.go:active:not(:disabled) { box-shadow: inset 0 2px 3px oklch(0.4 0.08 195); }
    .btn.hot { background: color-mix(in oklch, var(--danger) 18%, var(--surface)); border-color: var(--danger); font-weight: 600; box-shadow: inset 0 -2px 0 color-mix(in oklch, var(--danger) 55%, black); }
    .btn.hot:hover:not(:disabled) { background: color-mix(in oklch, var(--danger) 30%, var(--surface)); }
    .btn.hot:active:not(:disabled) { box-shadow: inset 0 2px 3px color-mix(in oklch, var(--danger) 45%, black); }

    .verify td { padding: 0; border-top: 0; background: color-mix(in oklch, var(--danger) 12%, var(--surface)); border-left: 3px solid var(--danger); }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3) var(--s-4) var(--s-3) calc(var(--s-4) - 3px); }
    .verify-in p { flex: 1 1 280px; margin: 0; }
    .empty { color: var(--text-2); }
  `,
})
export class PeoplePage {
  private readonly api = inject(ApiService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly auth = inject(Auth);
  protected readonly me = computed(() => this.auth.me()?.person);
  protected readonly rows = signal<PersonCounts[] | null>(null);
  protected readonly failed = signal(false);
  protected readonly note = signal('');
  protected readonly confirming = signal<{ person: string; kind: Kind } | null>(null);
  protected readonly offCount = computed(() => (this.rows() ?? []).filter((p) => p.disabled).length);

  constructor() {
    this.load();
  }

  private load() {
    this.api.people().subscribe({
      next: (r) => this.rows.set(r),
      error: () => this.failed.set(true),
    });
  }

  protected total(rows: PersonCounts[], key: 'sessions' | 'tokens') {
    return rows.reduce((n, r) => n + r[key], 0);
  }
  /** The server answers 409 for the built-in owner and for yourself, so those rows offer nothing. */
  protected actionable(p: PersonCounts) {
    return p.person !== 'owner' && p.person !== this.me();
  }
  protected why(p: PersonCounts) {
    return p.person === 'owner' ? 'Built-in account, always active' : 'You cannot disable your own account';
  }
  protected question(c: { person: string; kind: Kind }) {
    switch (c.kind) {
      case 'disable': return `Disable "${c.person}"? They cannot sign in and their agent tokens are refused.`;
      case 'enable': return `Enable "${c.person}"? They can sign in again; revoked tokens stay revoked.`;
      case 'revoke': return `Revoke all of ${c.person}'s agent tokens? Their agents lose access at once.`;
    }
  }
  protected yes(c: { person: string; kind: Kind }) {
    return c.kind === 'revoke' ? `Yes, revoke tokens for "${c.person}"` : `Yes, ${c.kind} "${c.person}"`;
  }

  cancel(person: string) {
    this.confirming.set(null);
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>(`[data-person="${person}"] button`)?.focus(), { injector: this.injector });
  }

  ask(person: string, kind: Kind) {
    this.confirming.set({ person, kind });
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>('.verify button')?.focus(), { injector: this.injector });
  }

  run(c: { person: string; kind: Kind }) {
    const call = c.kind === 'disable' ? this.api.disablePerson(c.person) : c.kind === 'enable' ? this.api.enablePerson(c.person) : this.api.revokePersonTokens(c.person);
    const done = c.kind === 'disable' ? 'disabled' : c.kind === 'enable' ? 'enabled' : 'had all agent tokens revoked';
    const settle = (message: string) => {
      this.confirming.set(null);
      this.note.set(message);
      this.load();
      afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>(`[data-person="${c.person}"] button`)?.focus(), { injector: this.injector });
    };
    call.subscribe({
      next: () => settle(`${c.person} ${done}.`),
      error: () => settle(`Could not change ${c.person}: the server refused. Reload and check their row.`),
    });
  }
}

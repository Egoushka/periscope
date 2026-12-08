import { Component, ElementRef, Injector, afterNextRender, computed, inject, signal } from '@angular/core';
import { ApiService, PersonCounts } from './api';
import { Auth } from './auth';

type Kind = 'disable' | 'enable' | 'revoke';

@Component({
  selector: 'app-people-page',
  
  template: `
    <div class="head">
      <h1>People</h1>
      <p class="intro">Everyone who can sign in to this Periscope.</p>
    </div>
    @if (failed()) {
      <p class="error" role="alert">This view is for admins signed in from a browser.</p>
    } @else if (rows(); as list) {
      <div class="main">
      <dl class="totals" aria-label="Totals for this Periscope">
        <div><dt>People</dt><dd>{{ list.length }}</dd></div>
        <div><dt>Can sign in</dt><dd>{{ list.length - offCount() }}</dd></div>
        <div><dt>Disabled</dt><dd [class.zero]="!offCount()">{{ offCount() }}</dd></div>
        <div><dt>Open sessions</dt><dd [class.zero]="!total(list, 'sessions')">{{ total(list, 'sessions') }}</dd></div>
        <div><dt>Agent tokens</dt><dd [class.zero]="!total(list, 'tokens')">{{ total(list, 'tokens') }}</dd></div>
      </dl>
          <p class="note" role="status" aria-live="polite">{{ note() }}</p>
          <div class="scroll">
            <table aria-label="People: sign-in state, open sessions, agent tokens and actions">
              <thead>
                <tr><th scope="col">Person</th><th scope="col">Sign-in</th><th scope="col" class="num">Open sessions</th><th scope="col" class="num">Agent tokens</th><th scope="col" class="end"><span class="sr-only">Actions</span></th></tr>
              </thead>
              <tbody>
                @for (p of list; track p.person) {
                  <tr [attr.data-person]="p.person" [class.off]="p.disabled">
                    <th scope="row">
                      <span class="who">
                        <span class="face" aria-hidden="true">{{ p.person.charAt(0) }}</span>
                        <span class="name">{{ p.person }}</span>
                        @if (p.person === me()) { <span class="tag" aria-hidden="true">you</span> }
                        @if (p.person === 'owner') { <span class="tag" aria-hidden="true">built-in</span> }
                        @if (!actionable(p)) { <span class="sr-only">{{ why(p) }}</span> }
                      </span>
                    </th>
                    <td><span class="st"><i aria-hidden="true"></i>{{ p.disabled ? 'Disabled' : 'Can sign in' }}</span></td>
                    <td class="num" [class.zero]="!p.sessions">{{ p.sessions }}</td>
                    <td class="num" [class.zero]="!p.tokens">{{ p.tokens }}</td>
                    <td class="end">
                      @if (actionable(p) && confirming()?.person !== p.person) {
                        <div class="ops">
                          @if (p.tokens) { <button type="button" (click)="ask(p.person, 'revoke')" [attr.aria-label]="'Revoke tokens for ' + p.person">Revoke tokens</button> }
                          <button type="button" (click)="ask(p.person, p.disabled ? 'enable' : 'disable')" [attr.aria-label]="(p.disabled ? 'Enable ' : 'Disable ') + p.person">{{ p.disabled ? 'Enable' : 'Disable' }}</button>
                        </div>
                      }
                    </td>
                  </tr>
                  @if (confirming(); as c) {
                    @if (c.person === p.person) {
                      <tr class="verify">
                        <td colspan="5">
                          <div class="verify-in">
                            <p [id]="'confirm-' + p.person">{{ question(c) }}</p>
                            <button type="button" [class.sure]="c.kind !== 'enable'" (click)="run(c)" [attr.aria-describedby]="'confirm-' + p.person">{{ yes(c) }}</button>
                            <button type="button" (click)="cancel(p.person)">Cancel</button>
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
          </div>
          <p class="source">New people arrive through the sign-in proxy in front of Periscope. Disabling someone refuses their sign-in and their agent tokens.</p>
      </div>
    } @else {
      <p class="muted">Loading...</p>
    }
  `,
  styles: `
    :host { display: block; padding-bottom: var(--s-6); }
    .head { margin-bottom: var(--s-5); }
    .intro { margin: 0; color: var(--text-2); font-size: var(--fs-15); line-height: 24px; }
    .muted { color: var(--text-2); }

    /* Totals run the full width above the table, so the page reads edge to edge without a narrow column. */
    .main { min-width: 0; }
    .totals { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); margin: 0 0 var(--s-5); border-radius: var(--radius); background: var(--surface); border: 1px solid var(--line); box-shadow: var(--card-shadow); }
    .totals div { display: grid; gap: var(--s-1); padding: var(--s-4) var(--s-5); border-left: 1px solid var(--line); }
    .totals div:first-child { border-left: 0; }
    dt { font-size: var(--fs-13); line-height: 20px; color: var(--text-2); }
    dd { margin: 0; font-size: var(--fs-20); line-height: 28px; font-weight: 600; font-variant-numeric: tabular-nums; }
    dd.zero { color: var(--text-2); font-weight: 400; }
    .note { margin: 0 0 var(--s-3); font-size: var(--fs-13); line-height: 20px; color: var(--ok); font-weight: 500; }
    .note:empty { display: none; }

    .scroll { overflow-x: auto; padding: 2px; margin: -2px; }
    table { width: 100%; border-collapse: collapse; }
    thead th { height: 40px; box-sizing: border-box; padding: 0 var(--s-4); text-align: left; font-size: var(--fs-13); line-height: 20px; font-weight: 500; color: var(--text-2); border-bottom: 1px solid var(--line-strong); white-space: nowrap; }
    thead th:first-child { width: auto; }
    tbody th, tbody td { height: 64px; box-sizing: border-box; padding: 0 var(--s-4); border-bottom: 1px solid var(--line); text-align: left; vertical-align: middle; white-space: nowrap; }
    table th:first-child, table td:first-child { padding-left: 0; }
    table th:last-child, table td:last-child { padding-right: 0; }
    tbody th { font-weight: 500; }
    table th.num, table td.num { text-align: right; font-variant-numeric: tabular-nums; width: 112px; }
    td.num { font-size: var(--fs-15); font-weight: 600; }
    td.num.zero { color: var(--text-2); font-weight: 400; }
    table th.end, table td.end { text-align: right; width: 232px; }

    .who { display: inline-flex; align-items: center; gap: var(--s-3); line-height: 20px; }
    .face { flex: none; display: grid; place-items: center; width: 32px; height: 32px; box-sizing: border-box; border-radius: 50%; background: var(--surface-2); border: 1px solid var(--line); color: var(--text); font-size: var(--fs-13); line-height: 20px; font-weight: 600; text-transform: uppercase; }
    .name { font-size: var(--fs-15); line-height: 20px; font-weight: 600; color: var(--text); }
    tr.off .name, tr.off .face { color: var(--text-2); }
    .tag { padding: 0 var(--s-2); border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--surface); color: var(--text-2); font-size: var(--fs-12); line-height: 20px; font-weight: 500; }
    .st { display: inline-flex; align-items: center; gap: var(--s-2); color: var(--text); font-size: var(--fs-13); line-height: 20px; }
    .st i { width: 8px; height: 8px; box-sizing: border-box; border-radius: 50%; background: var(--ok); }
    tr.off .st { color: var(--text-2); }
    tr.off .st i { background: transparent; border: 1.5px solid var(--text-2); }

    /* One neutral key for every row action. The danger shows on approach and in the confirm step, never as a fill. */
    .ops { display: flex; gap: var(--s-2); justify-content: flex-end; }
    .ops button, .verify button { min-height: 32px; padding: var(--s-1) var(--s-3); border-color: var(--line); background: var(--key-n-face); box-shadow: var(--key-n-edge); color: var(--text); font-size: var(--fs-13); line-height: 20px; font-weight: 500; }
    .ops button:hover:not(:disabled), .verify button:hover:not(:disabled) { background: var(--key-n-hover); border-color: var(--line-strong); }
    .verify button.sure { color: var(--danger); }

    tbody .verify td { height: auto; padding: 0; background: var(--surface); }
    .verify-in { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2) var(--s-3); padding: var(--s-3) var(--s-4); white-space: normal; }
    .verify-in p { flex: 1 1 320px; margin: 0; font-size: var(--fs-15); line-height: 24px; }
    .empty { color: var(--text-2); }

    .source { margin: var(--s-4) 0 0; color: var(--text-2); font-size: var(--fs-13); line-height: 20px; }

    @media (max-width: 720px) {
      .totals { grid-template-columns: repeat(2, minmax(0, 1fr)); }
      .totals div { border-left: 0; border-bottom: 1px solid var(--line); }
    }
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

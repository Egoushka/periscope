import { Component, ElementRef, Injector, afterNextRender, computed, inject, signal } from '@angular/core';
import { NgTemplateOutlet } from '@angular/common';
import { RouterLink } from '@angular/router';
import { ApiService, PersonCounts } from './api';
import { Auth } from './auth';

type Kind = 'disable' | 'enable' | 'revoke';

@Component({
  selector: 'app-people-page',
  imports: [RouterLink, NgTemplateOutlet],
  template: `
    <h1>People</h1>
    <p class="lead">Who uses this Periscope, and what they can still do. Counts only: nothing from anyone's sessions is shown here.</p>
    @if (failed()) {
      <p class="error" role="alert">This view is for admins signed in from a browser.</p>
    } @else if (rows(); as list) {
      <p class="summary">
        <strong>{{ list.length }}</strong> {{ list.length === 1 ? 'person' : 'people' }}:
        <strong>{{ list.length - offCount() }}</strong> can sign in, <strong>{{ offCount() }}</strong> disabled
      </p>
      <p class="note muted" role="status" aria-live="polite">{{ note() }}</p>
      <table class="block" aria-label="People: sessions, tokens and actions">
        <thead><tr><th scope="col">Person</th><th scope="col" class="num">Sessions</th><th scope="col" class="num">Tokens</th><th scope="col" class="num">Actions</th></tr></thead>
        <tbody>
          @for (p of list; track p.person) {
            <tr [attr.data-person]="p.person" [class.off]="p.disabled">
              <th scope="row">
                <span class="who-cell">
                  <span class="avatar lg" aria-hidden="true">{{ p.person.charAt(0).toUpperCase() }}</span>
                  {{ p.person }}
                  @if (p.disabled) { <span class="state">Disabled</span> }
                  @if (p.person === me()) { <span class="state">You</span> }
                </span>
              </th>
              <td class="num" [class.zero]="!p.sessions">{{ p.sessions }}</td>
              <td class="num" [class.zero]="!p.tokens">{{ p.tokens }}</td>
              <td class="acts">
                @if (confirming(); as c) {
                  @if (c.person === p.person) {
                    <div class="confirm">
                      <span [id]="'confirm-' + p.person">{{ question(c) }}</span>
                      <button type="button" [class.danger]="c.kind !== 'enable'" (click)="run(c)" [attr.aria-describedby]="'confirm-' + p.person">{{ yes(c) }}</button>
                      <button type="button" (click)="confirming.set(null)">Cancel</button>
                    </div>
                  } @else if (actionable(p)) { <ng-container [ngTemplateOutlet]="buttons" [ngTemplateOutletContext]="{ $implicit: p }" /> }
                } @else if (actionable(p)) { <ng-container [ngTemplateOutlet]="buttons" [ngTemplateOutletContext]="{ $implicit: p }" /> }
              </td>
            </tr>
          } @empty {
            <tr><td colspan="4" class="muted">Nobody yet.</td></tr>
          }
        </tbody>
      </table>
      <ng-template #buttons let-p>
        <div class="acts-row">
          <button type="button" (click)="ask(p.person, p.disabled ? 'enable' : 'disable')" [attr.aria-label]="(p.disabled ? 'Enable ' : 'Disable ') + p.person">{{ p.disabled ? 'Enable' : 'Disable' }}</button>
          @if (p.tokens) { <button type="button" class="danger" (click)="ask(p.person, 'revoke')" [attr.aria-label]="'Revoke tokens for ' + p.person">Revoke tokens</button> }
        </div>
      </ng-template>
      <section class="block howto" aria-labelledby="how-h">
        <div>
          <h2 id="how-h">Adding people</h2>
          <p class="muted">People are added at your sign-in proxy and show up here once they open a session or create a token; the names in PERISCOPE_ADMINS are admins.</p>
        </div>
        <a routerLink="/tokens">Manage your own tokens</a>
      </section>
    } @else {
      <p class="muted">Loading...</p>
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

  ask(person: string, kind: Kind) {
    this.confirming.set({ person, kind });
    afterNextRender(() => this.host.nativeElement.querySelector<HTMLElement>('.confirm button')?.focus(), { injector: this.injector });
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

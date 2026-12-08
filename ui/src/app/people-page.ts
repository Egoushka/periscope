import { Component, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { catchError, map, of } from 'rxjs';
import { ApiService, PersonCounts } from './api';

type Load = { rows: PersonCounts[] } | { failed: true };

@Component({
  selector: 'app-people-page',
  template: `
    <h1>People</h1>
    <p class="lead">Counts only: how many sessions and tokens each person has. Nothing from their sessions is shown here.</p>
    @if (load(); as l) {
      @if ('rows' in l) {
        <table class="block" aria-label="Sessions and tokens per person">
          <thead><tr><th scope="col">Person</th><th scope="col" class="num">Sessions</th><th scope="col" class="num">Tokens</th></tr></thead>
          <tbody>
            @for (p of l.rows; track p.person) {
              <tr><th scope="row">{{ p.person }}</th><td class="num" [class.zero]="!p.sessions">{{ p.sessions }}</td><td class="num" [class.zero]="!p.tokens">{{ p.tokens }}</td></tr>
            } @empty {
              <tr><td colspan="3" class="muted">Nobody yet.</td></tr>
            }
          </tbody>
        </table>
      } @else {
        <p class="error" role="alert">This view is for admins signed in from a browser.</p>
      }
    } @else {
      <p class="muted">Loading...</p>
    }
  `,
})
export class PeoplePage {
  private readonly api = inject(ApiService);
  protected readonly load = toSignal(
    this.api.people().pipe(
      map((rows): Load => ({ rows })),
      catchError(() => of<Load>({ failed: true })),
    ),
  );
}

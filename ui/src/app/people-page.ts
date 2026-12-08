import { Component, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { RouterLink } from '@angular/router';
import { catchError, map, of } from 'rxjs';
import { ApiService, PersonCounts } from './api';

type Load = { rows: PersonCounts[] } | { failed: true };

@Component({
  selector: 'app-people-page',
  imports: [RouterLink],
  template: `
    <h1>People</h1>
    <p class="lead">Who uses this Periscope, and how much. Counts only: nothing from anyone's sessions is shown here.</p>
    @if (load(); as l) {
      @if ('rows' in l) {
        <div class="stats">
          <p class="block"><span class="stat-n">{{ l.rows.length }}</span><span class="muted">People</span></p>
          <p class="block"><span class="stat-n">{{ total(l.rows, 'sessions') }}</span><span class="muted">Sessions</span></p>
          <p class="block"><span class="stat-n">{{ total(l.rows, 'tokens') }}</span><span class="muted">Agent tokens</span></p>
        </div>
        <table class="block" aria-label="Sessions and tokens per person">
          <thead><tr><th scope="col">Person</th><th scope="col">Sessions vs busiest</th><th scope="col" class="num">Sessions</th><th scope="col" class="num">Tokens</th></tr></thead>
          <tbody>
            @for (p of l.rows; track p.person) {
              <tr>
                <th scope="row"><span class="who-cell"><span class="avatar lg" aria-hidden="true">{{ p.person.charAt(0).toUpperCase() }}</span>{{ p.person }}</span></th>
                <td><span class="meter" aria-hidden="true"><i [style.width.%]="share(l.rows, p.sessions)"></i></span></td>
                <td class="num" [class.zero]="!p.sessions">{{ p.sessions }}</td>
                <td class="num" [class.zero]="!p.tokens">{{ p.tokens }}</td>
              </tr>
            } @empty {
              <tr><td colspan="4" class="muted">Nobody yet.</td></tr>
            }
          </tbody>
        </table>
        <section class="block howto" aria-labelledby="how-h">
          <div>
            <h2 id="how-h">Adding people</h2>
            <p class="muted">People are added at your sign-in proxy and show up here once they open a session or create a token; the names in PERISCOPE_ADMINS are admins.</p>
          </div>
          <a routerLink="/tokens">Manage your own tokens</a>
        </section>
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
  protected total(rows: PersonCounts[], key: 'sessions' | 'tokens') {
    return rows.reduce((n, r) => n + r[key], 0);
  }
  protected share(rows: PersonCounts[], n: number) {
    const max = Math.max(...rows.map((r) => r.sessions), 1);
    return (n / max) * 100;
  }
  protected readonly load = toSignal(
    this.api.people().pipe(
      map((rows): Load => ({ rows })),
      catchError(() => of<Load>({ failed: true })),
    ),
  );
}

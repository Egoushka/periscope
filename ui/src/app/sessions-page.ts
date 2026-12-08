import { Component, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { RouterLink } from '@angular/router';
import { map, timer } from "rxjs";
import { ApiService, POLL_MS, poll } from './api';

@Component({
  selector: 'app-sessions-page',
  imports: [RouterLink],
  template: `
    <h1>Sessions</h1>
    @if (sessions(); as list) {
      @if (list.length === 0) {
        <p class="muted">No sessions yet. <a routerLink="/sessions/new">Start one</a>.</p>
      }
      <div class="grid">
        @for (s of list; track s.id) {
          <a class="block card" [class.needs-you]="s.state === 'needs-you'" [routerLink]="['/sessions', s.id]">
            <img [src]="api.screenshotUrl(s.id, tick() ?? 0)" alt="" loading="lazy" />
            <div class="meta">
              <span class="state" [attr.data-state]="s.state">{{ s.state }}</span>
              <span>{{ s.engine }}</span>
              <span>{{ s.profile ?? 'no profile' }}</span>
              <span>driver: {{ s.driver }}</span>
            </div>
            <div class="muted">{{ s.purpose }}</div>
          </a>
        }
      </div>
    } @else {
      <p class="muted">Loading...</p>
    }
  `,
})
export class SessionsPage {
  protected readonly api = inject(ApiService);
  protected readonly sessions = toSignal(poll(() => this.api.sessions().pipe(map((l) => l.filter((s) => s.state !== 'closed')))));
  protected readonly tick = toSignal(timer(0, POLL_MS * 2));
}

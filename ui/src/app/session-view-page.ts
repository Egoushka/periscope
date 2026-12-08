import { Component, computed, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { timer } from 'rxjs';
import { ApiService, LiveEvent, POLL_MS, Session, poll } from './api';
import { Screencast } from './screencast';

@Component({
  selector: 'app-session-view-page',
  imports: [FormsModule, RouterLink, Screencast],
  template: `
    <a routerLink="/">&larr; Sessions</a>
    @if (view(); as s) {
      <div class="view">
        <div class="stage block">
          @switch (s.viewer) {
            @case ('screencast') {
              <app-screencast [sessionId]="s.id" [interactive]="s.state === 'human' || s.state === 'needs-you'" (live)="onLive($event)" />
            }
            @default {
              <img class="readonly" [src]="api.screenshotUrl(s.id, tick() ?? 0)" alt="Last page screenshot" />
              <p class="muted">Read-only session: no live view{{ s.url ? ' (' + s.url + ')' : '' }}.</p>
            }
          }
          @if (s.state === 'agent') {
            <div class="overlay">The agent is driving. Take over to use the browser.</div>
          }
        </div>
        <aside class="side">
          <section class="block">
            <h2>{{ s.engine }} <small class="muted">{{ s.tier }}</small>@if (s.escalatedFrom) { <small class="muted"> (escalated from {{ s.escalatedFrom }})</small> } <span class="state" [attr.data-state]="s.state">{{ s.state }}</span></h2>
            <p><strong>Purpose:</strong> {{ s.purpose }}</p>
            @if (s.url) { <p class="muted">{{ s.url }}</p> }
            <p class="muted">Context cost: {{ s.contextCostMb }} MB</p>
            @if (s.handoffReason) { <p class="needs-you"><strong>Needs you:</strong> {{ s.handoffReason }}</p> }
            <div class="row">
              <button (click)="takeover(s.id)" [disabled]="s.state !== 'agent'">Take over</button>
              <button (click)="handback(s.id)" [disabled]="s.state === 'agent' || s.state === 'starting'">Hand back</button>
            </div>
          </section>
          @if (s.driver === 'human' || s.state === 'human') {
            <section class="block">
              <h2>Save profile</h2>
              <input [(ngModel)]="profileName" placeholder="Profile name" aria-label="Profile name" />
              <button (click)="save(s.id)" [disabled]="!profileName.trim()">Save profile</button>
            </section>
          }
          <section class="block">
            <h2>Actions</h2>
            @for (a of actions() ?? []; track $index) {
              <div class="action">
                <span class="muted">{{ a.at }}</span> {{ a.actor }}: <strong>{{ a.tool }}</strong> {{ a.summary }}
                <em>{{ a.outcome }}</em>
              </div>
            } @empty {
              <p class="muted">Nothing yet.</p>
            }
          </section>
          <button class="danger" (click)="close(s.id)">Close session</button>
        </aside>
      </div>
    } @else {
      <p class="muted">Loading...</p>
    }
    @if (error()) { <p class="error">{{ error() }}</p> }
  `,
})
export class SessionViewPage {
  protected readonly api = inject(ApiService);
  private readonly router = inject(Router);
  private readonly id = inject(ActivatedRoute).snapshot.paramMap.get('id')!;
  private readonly polled = toSignal(poll(() => this.api.session(this.id)));
  private readonly live = signal<Partial<Session>>({});
  /** Polled session with the newest live socket events laid over it. */
  protected readonly view = computed(() => {
    const s = this.polled();
    return s ? { ...s, ...this.live() } : undefined;
  });
  protected readonly actions = toSignal(poll(() => this.api.actions(this.id)));
  protected readonly tick = toSignal(timer(0, POLL_MS * 2));
  protected readonly error = signal('');
  protected profileName = '';

  protected onLive(ev: LiveEvent) {
    const { type, ...rest } = ev;
    this.live.update((l) => ({ ...l, ...rest }));
  }

  takeover(id: string) {
    this.api.takeover(id).subscribe({ error: () => this.error.set('Take over failed.') });
  }
  handback(id: string) {
    this.api.handback(id).subscribe({ error: () => this.error.set('Hand back failed.') });
  }
  save(id: string) {
    this.api.deleteSession(id, this.profileName.trim()).subscribe({
      next: () => this.router.navigate(['/profiles']),
      error: () => this.error.set('Saving the profile failed.'),
    });
  }
  close(id: string) {
    this.api.deleteSession(id).subscribe({
      next: () => this.router.navigate(['/']),
      error: () => this.error.set('Closing failed.'),
    });
  }
}

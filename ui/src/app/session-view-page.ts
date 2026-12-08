import { DatePipe } from '@angular/common';
import { Component, computed, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { catchError, of, timer } from 'rxjs';
import { ApiService, LiveEvent, POLL_MS, Session, poll } from './api';
import { Screencast } from './screencast';

@Component({
  selector: 'app-session-view-page',
  imports: [FormsModule, RouterLink, Screencast, DatePipe],
  template: `
    <a class="back" routerLink="/">&larr; Sessions</a>
    @if (view(); as s) {
      <h1>{{ s.purpose }}</h1>
      <div class="view">
        <div class="main-col">
          <div class="stage block" [class.mine]="s.state === 'human' || s.state === 'needs-you'">
            <div class="stage-head">
              <span class="who-drives" role="status">{{ driverLabel(s.state, s.driver) }}</span>
              <span class="url">{{ s.url || 'No page open' }}</span>
              @if (s.state === 'human' || s.state === 'needs-you') {
                <button type="button" class="primary" (click)="handback(s.id)">Hand back to the agent</button>
              } @else {
                <button type="button" class="primary" (click)="takeover(s.id)" [disabled]="s.state !== 'agent'">
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/></svg>
                  Take over
                </button>
              }
            </div>
            <div class="stage-body">
              <i class="corner tl"></i><i class="corner tr"></i><i class="corner bl"></i><i class="corner br"></i>
              @switch (s.viewer) {
                @case ('screencast') {
                  <app-screencast [sessionId]="s.id" [interactive]="s.state === 'human' || s.state === 'needs-you'" (live)="onLive($event)" />
                }
                @default {
                  <img class="readonly" [src]="api.screenshotUrl(s.id, tick() ?? 0)" alt="Last page screenshot" />
                  <p class="muted">Read-only session: no live view.</p>
                }
              }
              @if (s.state === 'agent') {
                <div class="overlay">Take over to use the browser.</div>
              }
            </div>
          </div>
          <section class="block text-twin">
            <h2 id="twin-h">Page text</h2>
            @if (page(); as pg) {
              <p class="muted">{{ pg.title || 'Untitled page' }}</p>
              <div class="twin" role="region" aria-labelledby="twin-h" tabindex="0">{{ pg.text }}</div>
            } @else {
              <p class="muted">The page text is not available right now.</p>
            }
          </section>
        </div>
        <aside class="side">
          <section class="block" aria-labelledby="status-h">
            <h2 id="status-h">Session <span class="state" [attr.data-state]="s.state">{{ stateLabel(s.state) }}</span></h2>
            @if (s.handoffReason) { <p class="callout" role="status"><strong>Why the agent stopped</strong>{{ s.handoffReason }}</p> }
            <dl class="facts">
              <dt>Browser</dt><dd>{{ s.engine }}</dd>
              <dt>Tier</dt><dd>{{ s.tier }}{{ s.escalatedFrom ? ' (from ' + s.escalatedFrom + ')' : '' }}</dd>
              <dt>Context</dt><dd>{{ s.contextCostMb }} MB</dd>
            </dl>
            <div class="end"><button type="button" class="danger" (click)="close(s.id)">Close session</button></div>
          </section>
          @if (s.driver === 'human' || s.state === 'human') {
            <section class="block">
              <h2>Save profile</h2>
              <div class="row">
                <input [(ngModel)]="profileName" placeholder="Profile name" aria-label="Profile name" />
                <button type="button" (click)="save(s.id)" [disabled]="!profileName.trim()">Save profile</button>
              </div>
            </section>
          }
          <section class="block">
            <h2>Actions</h2>
            @for (a of actions() ?? []; track $index) {
              <div class="action">
                <span class="tool">{{ a.tool }}</span> {{ a.summary }}
                <span class="muted">{{ a.at | date: 'mediumTime' }} - {{ a.actor }} - <span class="out">{{ a.outcome }}</span></span>
              </div>
            } @empty {
              <p class="muted">Nothing yet.</p>
            }
          </section>
        </aside>
      </div>
    } @else {
      <p class="muted">Loading...</p>
    }
    <p class="error" role="alert">{{ error() }}</p>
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
  /** The text twin of the picture; a failed poll leaves the last text out rather than breaking the view. */
  protected readonly page = toSignal(poll(() => this.api.snapshot(this.id).pipe(catchError(() => of(null))), POLL_MS * 2));
  protected readonly tick = toSignal(timer(0, POLL_MS * 2));
  protected readonly error = signal('');
  protected profileName = '';

  protected stateLabel(state: string) {
    return state === 'needs-you' ? 'Needs you' : state.charAt(0).toUpperCase() + state.slice(1);
  }
  protected driverLabel(state: string, driver: string) {
    if (state === 'closed') return 'Session closed';
    if (state === 'starting') return 'Starting';
    return state === 'human' || state === 'needs-you' || driver === 'human' ? 'You are in control' : 'The agent is driving';
  }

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

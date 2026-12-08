import { DatePipe } from '@angular/common';
import { Component, DestroyRef, computed, effect, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, Router } from '@angular/router';
import { catchError, of, timer } from 'rxjs';
import { ShellCrumb } from './app';
import { ApiService, LiveEvent, POLL_MS, Session, poll } from './api';
import { Screencast } from './screencast';

@Component({
  selector: 'app-session-view-page',
  imports: [FormsModule, Screencast, DatePipe],
  template: `
    @if (view(); as s) {
      <h1 class="sr-only">{{ s.purpose }}</h1>
      @let mine = s.state === 'human' || s.state === 'needs-you';
      <div class="session" [class.collapsed]="collapsed()">
        <div class="stage" [class.mine]="mine">
          <div class="addr">
            <span class="url" [attr.title]="s.url">{{ s.url || 'No page open' }}</span>
            <button type="button" class="icon-btn" (click)="toggleSide()" [attr.aria-expanded]="!collapsed()" aria-controls="side" [attr.aria-label]="collapsed() ? 'Show side panel' : 'Hide side panel'">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>@if (collapsed()) { <path d="m10 9-3 3 3 3"/> } @else { <path d="m7 9 3 3-3 3"/> }</svg>
            </button>
          </div>
          <div class="viewport">
            @switch (s.viewer) {
              @case ('screencast') {
                <app-screencast [sessionId]="s.id" [interactive]="mine" (live)="onLive($event)" />
              }
              @default {
                <img class="readonly" [src]="api.screenshotUrl(s.id, tick() ?? 0)" alt="Last page screenshot" />
                <p class="viewport-note">Read-only session: no live view.</p>
              }
            }
            @if (s.state === 'agent') {
              <div class="overlay">Take over to use the browser.</div>
            }
          </div>
          <div class="deck">
            <span class="who-drives" role="status">{{ driverLabel(s.state, s.driver) }}</span>
            @if (collapsed() && s.handoffReason) { <span class="deck-reason">{{ s.handoffReason }}</span> }
            @if (mine) {
              <button type="button" class="primary" (click)="handback(s.id)">Hand back to the agent</button>
            } @else {
              <button type="button" class="primary" (click)="takeover(s.id)" [disabled]="s.state !== 'agent'">Take over</button>
            }
          </div>
          <p class="error" role="alert">{{ error() }}</p>
        </div>
        <aside class="side" id="side" aria-label="Session details" [hidden]="collapsed()">
          <section class="brief" [class.alert]="!!s.handoffReason" aria-labelledby="brief-h">
            <p class="eyebrow" id="brief-h">{{ s.handoffReason ? 'Why the agent stopped' : stateLabel(s.state) }}</p>
            @if (s.handoffReason) { <p class="reason" role="status">{{ s.handoffReason }}</p> }
            <p class="todo">{{ todo(s.state) }}</p>
          </section>
          @if (s.driver === 'human' || s.state === 'human') {
            <section class="part" aria-labelledby="save-h">
              <h2 id="save-h">Save profile</h2>
              <div class="row">
                <input [(ngModel)]="profileName" placeholder="Profile name" aria-label="Profile name" />
                <button type="button" (click)="save(s.id)" [disabled]="!profileName.trim()">Save</button>
              </div>
            </section>
          }
          <section class="part log" aria-labelledby="log-h">
            <h2 id="log-h">Actions</h2>
            <ol class="actions">
              @for (a of actions() ?? []; track $index) {
                <li class="action">
                  <span class="tool">{{ a.tool }}</span> {{ a.summary }}
                  <span class="muted">{{ a.at | date: 'mediumTime' }} - {{ a.actor }} - <span class="out">{{ a.outcome }}</span></span>
                </li>
              } @empty {
                <li class="muted">Nothing yet.</li>
              }
            </ol>
          </section>
          <details class="part twin-box">
            <summary id="twin-h">Page text</summary>
            @if (page(); as pg) {
              <p class="muted">{{ pg.title || 'Untitled page' }}</p>
              <div class="twin" role="region" aria-labelledby="twin-h" tabindex="0">{{ pg.text }}</div>
            } @else {
              <p class="muted">The page text is not available right now.</p>
            }
          </details>
          <footer class="foot">
            <dl class="tech">
              <dt>Browser</dt><dd>{{ s.engine }}</dd>
              <dt>Tier</dt><dd>{{ s.tier }}{{ s.escalatedFrom ? ' (from ' + s.escalatedFrom + ')' : '' }}</dd>
              <dt>Context</dt><dd>{{ s.contextCostMb }} MB</dd>
            </dl>
            @if (confirmClose()) {
              <div class="confirm" role="group" aria-label="Confirm closing">
                <span>Close this session? The browser is discarded.</span>
                <button type="button" class="danger" (click)="close(s.id)">Close session</button>
                <button type="button" class="quiet" (click)="confirmClose.set(false)">Keep it</button>
              </div>
            } @else {
              <button type="button" class="danger quiet" (click)="confirmClose.set(true)">Close session</button>
            }
          </footer>
        </aside>
      </div>
    } @else {
      <p class="muted pad">Loading...</p>
    }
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
  protected readonly collapsed = signal(localStorage.getItem('periscope.side') === 'collapsed');
  protected readonly confirmClose = signal(false);
  private readonly crumb = inject(ShellCrumb);

  constructor() {
    effect(() => {
      const s = this.view();
      this.crumb.current.set(s ? { title: s.purpose, state: s.state, label: this.stateLabel(s.state) } : null);
    });
    inject(DestroyRef).onDestroy(() => this.crumb.current.set(null));
  }

  protected toggleSide() {
    this.collapsed.update((c) => !c);
    localStorage.setItem('periscope.side', this.collapsed() ? 'collapsed' : 'open');
  }
  protected todo(state: string) {
    switch (state) {
      case 'human':
      case 'needs-you': return 'Click into the page and type. Press Escape to leave the view, then hand back when you are done.';
      case 'agent': return 'The agent is working. Take over to use the browser yourself.';
      case 'closed': return 'This session is closed.';
      default: return 'The browser is starting.';
    }
  }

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

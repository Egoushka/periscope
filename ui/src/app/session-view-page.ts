import { DatePipe } from '@angular/common';
import { Component, computed, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, Router } from '@angular/router';
import { catchError, of, timer } from 'rxjs';
import { ApiService, LiveEvent, POLL_MS, Session, poll } from './api';
import { Screencast } from './screencast';

@Component({
  selector: 'app-session-view-page',
  imports: [FormsModule, Screencast, DatePipe],
  template: `
    @if (view(); as s) {
      @let mine = s.state === 'human' || s.state === 'needs-you';
      <div class="session" [class.collapsed]="collapsed()">
        <div class="stage" [class.mine]="mine">
          <header class="title-row">
            <h1 [attr.title]="s.purpose">{{ s.purpose }}</h1>
            <span class="state" [attr.data-state]="s.state">{{ stateLabel(s.state) }}</span>
          </header>
          <div class="addr">
            <div class="plate">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18"/></svg>
              <span class="url" [attr.title]="s.url">{{ s.url || 'No page open' }}</span>
            </div>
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
            <p class="error" role="alert">{{ error() }}</p>
          </div>
          <div class="deck">
            <span class="drive" role="status">{{ driverLabel(s.state, s.driver) }}</span><span class="deck-hint">{{ todo(s.state) }}</span>
            @if (collapsed() && s.handoffReason) { <span class="deck-reason">{{ s.handoffReason }}</span> }
            @if (mine) {
              <button type="button" class="primary" (click)="handback(s.id)">Hand back to the agent</button>
            } @else {
              <button type="button" class="primary" (click)="takeover(s.id)" [disabled]="s.state !== 'agent'">Take over</button>
            }
          </div>
        </div>
        <aside class="side" id="side" aria-label="Session details" [hidden]="collapsed()">
          <div class="side-body">
          <section class="brief" [class.alert]="!!s.handoffReason" aria-labelledby="brief-h">
            <span class="tile" aria-hidden="true"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 12V6.5a1.5 1.5 0 0 1 3 0V11M11 11V4.5a1.5 1.5 0 0 1 3 0V11M14 11V6.5a1.5 1.5 0 0 1 3 0V14c0 4-2.5 7-6 7-2.5 0-4-1.5-5-3l-2.5-4a1.5 1.5 0 0 1 2.4-1.7L8 14"/></svg></span>
            <p class="eyebrow" id="brief-h">{{ s.handoffReason ? 'Why the agent stopped' : stateLabel(s.state) }}</p>
            @if (s.handoffReason) { <p class="reason" role="status">{{ noBreak(s.handoffReason) }}</p> }
            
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
            <div class="log-head"><h2 id="log-h">Actions</h2><span class="count">{{ (actions() ?? []).length }}</span></div>
            <div class="actions-fit"><ol class="actions">
              @for (a of newest(); track $index) {
                <li class="action" [class.human]="a.actor === 'human'" [class.refused]="a.outcome !== 'ok'">
                  <span class="mark">
                    <span class="sr-only">{{ a.actor === 'human' ? 'You' : 'Agent' }}</span>
                    @switch (a.tool) {
                        @case ('navigate') { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="m15.5 8.5-2 5-5 2 2-5z"/></svg> }
                        @case ('click') { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 3l14 7-6 2-2 6z"/></svg> }
                        @case ('type') { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="7" width="18" height="10" rx="2"/><path d="M8 14h8M7 11h.01M11 11h.01M15 11h.01"/></svg> }
                        @case ('handoff') { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 7h11l-3-3M17 17H6l3 3"/></svg> }
                        @case ('takeover') { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 12V6.5a1.5 1.5 0 0 1 3 0V11M11 11V4.5a1.5 1.5 0 0 1 3 0V11M14 11V6.5a1.5 1.5 0 0 1 3 0V14c0 4-2.5 7-6 7-2.5 0-4-1.5-5-3l-2.5-4a1.5 1.5 0 0 1 2.4-1.7L8 14"/></svg> }
                        @default { <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"/></svg> }
                      }
                  </span>
                  <span class="what">
                    <span class="sum">{{ a.summary }}</span>
                    <span class="meta-line">
                    <span class="tool">
                      {{ a.tool }}
                    </span>
                      @if (a.outcome !== 'ok') { <span class="out">{{ a.outcome === 'refused' ? 'Refused: the agent may not do this.' : a.outcome }}</span> } @else { <span class="sr-only">, ok</span> }
                    </span>
                  </span>
                  <time [attr.datetime]="a.at" [attr.title]="a.at | date: 'mediumTime'">{{ ago(a.at) }}<span class="sr-only"> ago</span></time>
                </li>
              } @empty {
                <li class="muted">Nothing yet.</li>
              }
            </ol></div>
          </section>
          <details class="part twin-box">
            <summary id="twin-h"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m9 6 6 6-6 6"/></svg> Page text</summary>
            @if (page(); as pg) {
              <p class="muted">{{ pg.title || 'Untitled page' }}</p>
              <div class="twin" role="region" aria-labelledby="twin-h" tabindex="0">{{ pg.text }}</div>
            } @else {
              <p class="muted">The page text is not available right now.</p>
            }
          </details>
          </div>
          <footer class="foot">
            <p class="tech"><span class="sr-only">Browser </span>{{ s.engine }} <span aria-hidden="true">·</span><span class="sr-only">, tier </span> {{ s.tier }} <span aria-hidden="true">·</span><span class="sr-only">, context </span> {{ s.contextCostMb }} MB</p>
            @if (confirmClose()) {
              <div class="confirm" role="group" aria-label="Confirm closing">
                <span>Close this session? The browser is discarded.</span>
                <button type="button" class="danger" (click)="close(s.id)">Close session</button>
                <button type="button" class="quiet" (click)="confirmClose.set(false)">Keep it</button>
              </div>
            } @else {
              <button type="button" class="danger" (click)="confirmClose.set(true)">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/></svg>
                Close session
              </button>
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
  /** The list the person reads: newest first, since the latest events are the ones that matter. */
  protected readonly newest = computed(() => [...(this.actions() ?? [])].reverse());
  /** The text twin of the picture; a failed poll leaves the last text out rather than breaking the view. */
  protected readonly page = toSignal(poll(() => this.api.snapshot(this.id).pipe(catchError(() => of(null))), POLL_MS * 2));
  protected readonly tick = toSignal(timer(0, POLL_MS * 2));
  protected readonly error = signal('');
  protected profileName = '';
  protected readonly collapsed = signal(localStorage.getItem('periscope.side') === 'collapsed');
  protected readonly confirmClose = signal(false);

  protected toggleSide() {
    this.collapsed.update((c) => !c);
    localStorage.setItem('periscope.side', this.collapsed() ? 'collapsed' : 'open');
  }
  protected todo(state: string) {
    switch (state) {
      case 'human':
      case 'needs-you': return 'Click the page to type. Escape leaves it.';
      case 'agent': return 'The agent is working. Take over to use the browser yourself.';
      case 'closed': return 'This session is closed.';
      default: return 'The browser is starting.';
    }
  }

  /** Relative to the poll tick, so the column ages without its own timer. */
  protected ago(at: string) {
    this.tick();
    const min = Math.max(0, Math.floor((Date.now() - Date.parse(at)) / 60000));
    if (min < 1) return 'now';
    if (min < 60) return `${min}m`;
    return min < 1440 ? `${Math.floor(min / 60)}h` : `${Math.floor(min / 1440)}d`;
  }
  /** Non-breaking hyphens keep a compound such as one-time on one line. */
  protected noBreak(t: string) {
    return t.replace(/(\p{L})-(?=\p{L})/gu, '$1\u2011');
  }
  protected stateLabel(state: string) {
    return state === 'needs-you' ? 'Needs you' : state.charAt(0).toUpperCase() + state.slice(1);
  }
  protected driverLabel(state: string, driver: string) {
    if (state === 'closed') return 'Session closed';
    if (state === 'starting') return 'Starting';
    return state === 'human' || state === 'needs-you' || driver === 'human' ? 'You are driving' : 'Agent is driving';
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

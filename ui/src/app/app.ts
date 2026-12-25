import { Component, ElementRef, computed, effect, inject, viewChild } from '@angular/core';
import { Title } from '@angular/platform-browser';
import { NavigationEnd, Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { toSignal } from '@angular/core/rxjs-interop';
import { filter, map, skip } from 'rxjs';
import { Auth } from './auth';
import { SignInPage } from './sign-in-page';

@Component({
  selector: 'app-root',
  imports: [RouterOutlet, RouterLink, RouterLinkActive, SignInPage],
  template: `
    <a class="skip" href="#main" (click)="skipToContent($event)">Skip to content</a>
    <header class="bar">
      <a class="brand" routerLink="/">
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/></svg>
        Periscope
      </a>
      @if (auth.me(); as me) {
        <nav aria-label="Main">
          <a class="tab" routerLink="/" [class.on]="sessionsOn()" [attr.aria-current]="sessionsOn() ? 'page' : null">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>
            Sessions
          </a>
          <a class="tab" routerLink="/profiles" routerLinkActive="on" ariaCurrentWhenActive="page">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="2"/><circle cx="9" cy="11" r="2"/><path d="M6 16c.5-1.5 1.7-2 3-2s2.5.5 3 2M15 10h3M15 14h3"/></svg>
            Profiles
          </a>
          <a class="tab" routerLink="/tokens" routerLinkActive="on" ariaCurrentWhenActive="page">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="15" r="4"/><path d="m11 12 8-8M16 7l3 3"/></svg>
            Agent tokens
          </a>
          <a class="tab" routerLink="/devices" routerLinkActive="on" ariaCurrentWhenActive="page">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 5a2 2 0 0 1 2 2v8.5a2 2 0 0 0 .21.9l1.07 2.12A1 1 0 0 1 20.38 20H3.62a1 1 0 0 1-.9-1.48l1.07-2.12a2 2 0 0 0 .21-.9V7a2 2 0 0 1 2-2z"/><path d="M20 16H4"/></svg>
            Devices
          </a>
          @if (auth.isAdmin()) {
            <a class="tab" routerLink="/people" routerLinkActive="on" ariaCurrentWhenActive="page">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="9" cy="8" r="3"/><path d="M3 19c0-3 2.5-5 6-5s6 2 6 5M16 5.5a3 3 0 0 1 0 5M18 14c2 .5 3 2 3 5"/></svg>
              People
            </a>
          }
          <a class="tab" routerLink="/sessions/new" routerLinkActive="on" ariaCurrentWhenActive="page">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>
            New session
          </a>
        </nav>
        <span class="bar-fill"></span>
        <div class="who">
          <span class="avatar" aria-hidden="true">{{ me.person.charAt(0).toUpperCase() }}</span>
          <span class="who-name"><strong>{{ me.person }}</strong> ({{ me.role }})</span>
          <button type="button" class="tab" (click)="auth.logout()">Sign out</button>
        </div>
      }
    </header>
    <main id="main" #main tabindex="-1">
      @switch (auth.me()) {
        @case (undefined) { <p class="muted" role="status">Loading...</p> }
        @case (null) { <app-sign-in /> }
        @default { <router-outlet /> }
      }
    </main>
  `,
})
export class App {
  protected readonly auth = inject(Auth);
  private readonly title = inject(Title);
  private readonly router = inject(Router);
  private readonly url = toSignal(this.router.events.pipe(filter((e): e is NavigationEnd => e instanceof NavigationEnd), map((e) => e.urlAfterRedirects)), { initialValue: this.router.url });
  /** The list and a single session's screen are both "Sessions"; only the new-session form has its own tab. */
  protected readonly sessionsOn = computed(() => { const u = this.url().split(/[?#]/)[0]; return u === '/' || (u.startsWith('/sessions/') && u !== '/sessions/new'); });
  private readonly main = viewChild.required<ElementRef<HTMLElement>>('main');

  constructor() {
    // A route change has no page load, so move focus to the new view for keyboard and screen-reader users.
    this.router
      .events.pipe(filter((e): e is NavigationEnd => e instanceof NavigationEnd), skip(1))
      .subscribe(() => this.main().nativeElement.focus({ preventScroll: true }));
    effect(() => {
      if (this.auth.me() === null) this.title.setTitle('Sign in - Periscope');
    });
  }

  protected skipToContent(ev: Event) {
    ev.preventDefault();
    this.main().nativeElement.focus();
  }
}

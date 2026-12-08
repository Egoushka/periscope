import { Component, ElementRef, Injectable, effect, inject, signal, viewChild } from '@angular/core';
import { Title } from '@angular/platform-browser';
import { NavigationEnd, Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { filter, skip } from 'rxjs';
import { Auth } from './auth';
import { SignInPage } from './sign-in-page';

/** The open session's name and state, shown in the bar so the session screen needs no title row of its own. */
@Injectable({ providedIn: 'root' })
export class ShellCrumb {
  readonly current = signal<{ title: string; state: string; label: string } | null>(null);
}

@Component({
  selector: 'app-root',
  imports: [RouterOutlet, RouterLink, RouterLinkActive, SignInPage],
  template: `
    <a class="skip" href="#main" (click)="skipToContent($event)">Skip to content</a>
    <header class="bar">
      <a class="brand" routerLink="/">
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/></svg>
        Periscope
      </a>
      @if (auth.me(); as me) {
        <nav aria-label="Main">
          <a class="tab" routerLink="/" routerLinkActive="on" ariaCurrentWhenActive="page" [routerLinkActiveOptions]="{ exact: true }">Sessions</a>
          <a class="tab" routerLink="/profiles" routerLinkActive="on" ariaCurrentWhenActive="page">Profiles</a>
          <a class="tab" routerLink="/tokens" routerLinkActive="on" ariaCurrentWhenActive="page">Agent tokens</a>
          @if (auth.isAdmin()) {
            <a class="tab" routerLink="/people" routerLinkActive="on" ariaCurrentWhenActive="page">People</a>
          }
          <a class="tab" routerLink="/sessions/new" routerLinkActive="on" ariaCurrentWhenActive="page">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>
            New session
          </a>
        </nav>
        @if (crumb.current(); as c) {
          <p class="crumb"><span class="crumb-title">{{ c.title }}</span><span class="state" [attr.data-state]="c.state">{{ c.label }}</span></p>
        } @else {
          <span class="bar-fill"></span>
        }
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
  protected readonly crumb = inject(ShellCrumb);
  private readonly title = inject(Title);
  private readonly main = viewChild.required<ElementRef<HTMLElement>>('main');

  constructor() {
    // A route change has no page load, so move focus to the new view for keyboard and screen-reader users.
    inject(Router)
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

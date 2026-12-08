import { Component, ElementRef, effect, inject, viewChild } from '@angular/core';
import { Title } from '@angular/platform-browser';
import { NavigationEnd, Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { filter, skip } from 'rxjs';
import { Auth } from './auth';
import { SignInPage } from './sign-in-page';

@Component({
  selector: 'app-root',
  imports: [RouterOutlet, RouterLink, RouterLinkActive, SignInPage],
  template: `
    <a class="skip" href="#main" (click)="skipToContent($event)">Skip to content</a>
    <header class="bar">
      <strong>Periscope</strong>
      @if (auth.me(); as me) {
        <nav aria-label="Main">
          <a routerLink="/" routerLinkActive="on" ariaCurrentWhenActive="page" [routerLinkActiveOptions]="{ exact: true }">Sessions</a>
          <a routerLink="/profiles" routerLinkActive="on" ariaCurrentWhenActive="page">Profiles</a>
          <a class="cta" routerLink="/sessions/new" routerLinkActive="on" ariaCurrentWhenActive="page">New session</a>
          <a routerLink="/tokens" routerLinkActive="on" ariaCurrentWhenActive="page">Agent tokens</a>
          @if (auth.isAdmin()) {
            <a routerLink="/people" routerLinkActive="on" ariaCurrentWhenActive="page">People</a>
          }
        </nav>
        <div class="who">
          <span>Signed in as <strong>{{ me.person }}</strong> ({{ me.role }})</span>
          <button type="button" (click)="auth.logout()">Sign out</button>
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

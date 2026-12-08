import { Component } from '@angular/core';
import { RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';

@Component({
  selector: 'app-root',
  imports: [RouterOutlet, RouterLink, RouterLinkActive],
  template: `
    <header class="bar">
      <strong>Periscope</strong>
      <nav>
        <a routerLink="/" routerLinkActive="on" [routerLinkActiveOptions]="{ exact: true }">Sessions</a>
        <a routerLink="/profiles" routerLinkActive="on">Profiles</a>
        <a routerLink="/sessions/new" routerLinkActive="on">New session</a>
      </nav>
    </header>
    <main><router-outlet /></main>
  `,
})
export class App {}

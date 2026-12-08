import { Component, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { HttpErrorResponse } from '@angular/common/http';
import { Auth } from './auth';

@Component({
  selector: 'app-sign-in',
  imports: [FormsModule],
  template: `
    <div class="sign-in">
      <div>
        <h1>Watch your agents browse. Take the wheel when they need you.</h1>
        <p class="lead">Periscope is a browser your AI agents drive and you can watch live. Signing in gives you every session, a way to step in for logins and card details, and a hand-back when you are done.</p>
        <ul class="gives">
          <li>
            <span class="ico" aria-hidden="true"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg></span>
            <strong>Watch an agent work, live</strong>
            <span class="muted">See the page it has open, what it just did and why it stopped.</span>
          </li>
          <li>
            <span class="ico" aria-hidden="true"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/></svg></span>
            <strong>Take the wheel for passwords and payments</strong>
            <span class="muted">Type the secret yourself in the live view, then hand the browser back.</span>
          </li>
          <li>
            <span class="ico" aria-hidden="true"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg></span>
            <strong>Each person sees only their own sessions</strong>
            <span class="muted">Several people can share one install without seeing each other's work.</span>
          </li>
        </ul>
      </div>
      <form class="block form" (ngSubmit)="submit()" novalidate>
        <h2>Sign in</h2>
        <p class="muted" id="token-help">Paste the owner token set on your server. It is kept in a sign-in cookie, not in the browser's storage.</p>
        <label for="token">Owner token</label>
        <div class="field">
          <input id="token" name="token" [type]="shown() ? 'text' : 'password'" autocomplete="current-password" required
            [(ngModel)]="token" aria-describedby="token-help token-error" [attr.aria-invalid]="error() ? 'true' : null" />
          <button type="button" class="show" (click)="shown.set(!shown())" [attr.aria-pressed]="shown()">{{ shown() ? 'Hide' : 'Show' }}</button>
        </div>
        <p id="token-error" class="error" role="alert">{{ error() }}</p>
        <button type="submit" class="primary" [disabled]="busy()">Sign in</button>
      </form>
    </div>
  `,
})
export class SignInPage {
  private readonly auth = inject(Auth);
  protected token = '';
  protected readonly busy = signal(false);
  protected readonly shown = signal(false);
  protected readonly error = signal('');

  submit() {
    this.error.set('');
    if (!this.token) {
      this.error.set('Paste your owner token first.');
      return;
    }
    this.busy.set(true);
    this.auth.login(this.token).subscribe({
      next: () => {
        this.token = '';
        this.busy.set(false);
      },
      error: (e: unknown) => {
        this.busy.set(false);
        this.error.set(
          e instanceof HttpErrorResponse && e.status === 401
            ? 'That token was not accepted. Check it and try again.'
            : 'Sign-in failed. Try again in a moment.',
        );
      },
    });
  }
}

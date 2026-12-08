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
        <div class="stage demo mine" aria-hidden="true">
          <div class="stage-head">
            <span class="who-drives">You are in control</span>
            <span class="url">pay.example-energy.com/checkout</span>
            <span class="key">Hand back</span>
          </div>
          <div class="stage-body">
            <i class="corner tl"></i><i class="corner tr"></i><i class="corner bl"></i><i class="corner br"></i>
            <span class="bone"></span><span class="bone short"></span>
          </div>
        </div>
      </div>
      <form class="block form" (ngSubmit)="submit()" novalidate>
        <h2>Sign in</h2>
        <p class="muted" id="token-help">Paste your owner token (PERISCOPE_OWNER_TOKEN on your server). It is kept in a sign-in cookie, not in the browser's storage.</p>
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

import { Component, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { HttpErrorResponse } from '@angular/common/http';
import { Auth } from './auth';

@Component({
  selector: 'app-sign-in',
  imports: [FormsModule],
  template: `
    <h1>Sign in</h1>
    <p class="lead">Periscope gives your agents a browser and lets you step in when they need you.</p>
    <form class="block form" (ngSubmit)="submit()">
      <p class="muted" id="token-help">Paste your owner token. It is kept in a sign-in cookie, not in the browser's storage.</p>
      <label for="token">Owner token</label>
      <input id="token" name="token" type="password" autocomplete="current-password" required
        [(ngModel)]="token" aria-describedby="token-help" [attr.aria-invalid]="error() ? 'true' : null"
        [attr.aria-errormessage]="error() ? 'token-error' : null" />
      <p id="token-error" class="error" role="alert">{{ error() }}</p>
      <button type="submit" class="primary" [disabled]="busy() || !token">Sign in</button>
    </form>
  `,
})
export class SignInPage {
  private readonly auth = inject(Auth);
  protected token = '';
  protected readonly busy = signal(false);
  protected readonly error = signal('');

  submit() {
    this.busy.set(true);
    this.error.set('');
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

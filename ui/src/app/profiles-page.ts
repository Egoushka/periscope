import { Component, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';
import { BehaviorSubject, switchMap } from 'rxjs';
import { ApiService } from './api';

@Component({
  selector: 'app-profiles-page',
  imports: [FormsModule],
  template: `
    <h1>Profiles</h1>
    <section class="block">
      <h2>Sign in once</h2>
      <p class="muted">Opens a browser you drive. Sign in, then press Save profile.</p>
      <select [(ngModel)]="engine" aria-label="Engine">
        @for (e of engines() ?? []; track e) { <option [value]="e">{{ e }}</option> }
      </select>
      <button (click)="signIn()" [disabled]="busy() || !engine">Sign in once</button>
      <p class="error" role="alert">{{ error() }}</p>
    </section>
    <section class="block">
      <h2>Saved</h2>
      @for (p of profiles() ?? []; track p.name) {
        <div class="row">
          <span>{{ p.name }}</span>
          <span class="muted">{{ p.createdAt }}</span>
          <button type="button" class="danger" (click)="remove(p.name)" [attr.aria-label]="'Delete profile ' + p.name">Delete</button>
        </div>
      } @empty {
        <p class="muted">No profiles saved.</p>
      }
    </section>
  `,
})
export class ProfilesPage {
  private readonly api = inject(ApiService);
  private readonly router = inject(Router);
  private readonly reload = new BehaviorSubject<void>(undefined);
  protected readonly profiles = toSignal(this.reload.pipe(switchMap(() => this.api.profiles())));
  protected readonly engines = toSignal(this.api.engines());
  protected engine = '';
  protected readonly busy = signal(false);
  protected readonly error = signal('');

  remove(name: string) {
    this.api.deleteProfile(name).subscribe(() => this.reload.next());
  }

  signIn() {
    this.busy.set(true);
    this.error.set('');
    this.api
      .createSession({ engine: this.engine, purpose: 'Sign in once', policy: 'act', driver: 'human' })
      .subscribe({
        next: (s) => this.router.navigate(['/sessions', s.id]),
        error: () => {
          this.busy.set(false);
          this.error.set('Could not open the sign-in session.');
        },
      });
  }
}

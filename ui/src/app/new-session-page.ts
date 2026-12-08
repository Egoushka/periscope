import { Component, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';
import { ApiService, AUTO_ENGINE, AUTO_LABEL } from './api';

@Component({
  selector: 'app-new-session-page',
  imports: [FormsModule],
  template: `
    <h1>New session</h1>
    <form class="block form" (ngSubmit)="start()">
      <label>Engine
        <select name="engine" [(ngModel)]="engine" required>
          <option [value]="auto">{{ autoLabel }}</option>
          @for (e of engines() ?? []; track e.name) {
            @if (e.name !== auto) { <option [value]="e.name" [disabled]="!e.available">{{ e.name }} ({{ e.tier }}, {{ e.protocol }}){{ e.available ? '' : ' - unavailable' }}</option> }
          }
        </select>
      </label>
      <label>Profile
        <select name="profile" [(ngModel)]="profile">
          <option value="">none</option>
          @for (p of profiles() ?? []; track p.name) { <option [value]="p.name">{{ p.name }}</option> }
        </select>
      </label>
      <label>Policy
        <select name="policy" [(ngModel)]="policy">
          <option value="read">read</option>
          <option value="act">act</option>
        </select>
      </label>
      <label>Driver
        <select name="driver" [(ngModel)]="driver">
          <option value="human">me (browse)</option>
          <option value="agent">agent</option>
        </select>
      </label>
      <label>Purpose
        <input name="purpose" [(ngModel)]="purpose" required />
      </label>
      @if (error()) { <p class="error">{{ error() }}</p> }
      <button type="submit" [disabled]="busy() || !engine">Start</button>
    </form>
  `,
})
export class NewSessionPage {
  private readonly api = inject(ApiService);
  private readonly router = inject(Router);
  protected readonly engines = toSignal(this.api.engines());
  protected readonly profiles = toSignal(this.api.profiles());
  protected readonly auto = AUTO_ENGINE;
  protected readonly autoLabel = AUTO_LABEL;
  protected engine = AUTO_ENGINE;
  protected profile = '';
  protected policy: 'read' | 'act' = 'read';
  protected driver: 'agent' | 'human' = 'human';
  protected purpose = '';
  protected readonly busy = signal(false);
  protected readonly error = signal('');

  start() {
    this.busy.set(true);
    this.error.set('');
    this.api
      .createSession({
        engine: this.engine,
        profile: this.profile || undefined,
        purpose: this.purpose,
        policy: this.policy,
        driver: this.driver,
      })
      .subscribe({
        next: (s) => this.router.navigate(['/sessions', s.id]),
        error: () => {
          this.busy.set(false);
          this.error.set('Could not start the session.');
        },
      });
  }
}

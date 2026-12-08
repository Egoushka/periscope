import { Component, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { HttpErrorResponse } from '@angular/common/http';
import { Auth } from './auth';

@Component({
  selector: 'app-sign-in',
  imports: [FormsModule],
  template: `
    <div class="si">
      <section class="story" aria-label="What Periscope is">
        <p class="sr-only">A picture of the session screen: a live page in a window with an address band, and a timeline where the agent opens a checkout, asks you for the card, and you sign in and hand back.</p>
        <div class="pic" aria-hidden="true">
          <div class="win">
            <div class="band"><span class="plate">pay.example.com</span></div>
            <div class="mini">
              <div class="m-head"></div>
              <div class="m-body">
                <div class="m-card">
                  <i class="b b-title"></i><i class="b b-line"></i><i class="b b-line short"></i><i class="b b-line"></i><i class="b b-line short"></i>
                </div>
                <div class="m-card side"><i class="b b-line"></i><i class="b b-line"></i><i class="b b-line short"></i></div>
              </div>
            </div>
          </div>
          <ol class="rows">
            <li class="row-a"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.5"/><path d="m10 6-1.2 3.2L5.6 10.4 6.8 7.2z"/></svg></span><span class="sum">Opened checkout</span><time>3m</time></li>
            <li class="row-a"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="m4 2.5 8 4.6-3.6.9-1.7 3.2z"/></svg></span><span class="sum">Chose the invoice</span><time>3m</time></li>
            <li class="row-a"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 5.5h9.5M10 3l2.5 2.5L10 8M13 10.5H3.5M6 8l-2.5 2.5L6 13"/></svg></span><span class="sum">Asked you for the card</span><time>2m</time></li>
            <li class="row-h"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 8V3.8a1 1 0 0 1 2 0V7m0-1.2a1 1 0 0 1 2 0V7m0-.8a1 1 0 0 1 2 0V10a4 4 0 0 1-4 4h-.6a3.2 3.2 0 0 1-2.7-1.5L2.5 9.8a1 1 0 0 1 1.6-1.1l1.4 1.5"/></svg></span><span class="sum">You signed in and handed back</span><time>now</time></li>
          </ol>
        </div>
        <p class="what">A browser your agent drives while you watch the page live, then take over for the parts that are yours.</p>
      </section>

      <form class="card" (ngSubmit)="submit()" novalidate>
        <h1>Sign in to this Periscope</h1>
        <label for="token">Owner token</label>
        <div class="field">
          <input id="token" name="token" [type]="shown() ? 'text' : 'password'" autocomplete="current-password" required
            placeholder="Paste the token here" spellcheck="false" autocapitalize="off"
            [(ngModel)]="token" aria-describedby="token-help token-error" [attr.aria-invalid]="error() ? 'true' : null" />
          <button type="button" class="show" (click)="shown.set(!shown())" [attr.aria-pressed]="shown()">{{ shown() ? 'Hide' : 'Show' }}</button>
        </div>
        <p id="token-error" class="si-error" role="alert">{{ error() }}</p>
        <button type="submit" class="primary go" [disabled]="busy()">Sign in</button>
        <div id="token-help" class="help">
          <p>First start: the server prints the token in its log.</p>
          <p>Or set <code>PERISCOPE_OWNER_TOKEN</code> before you start it.</p>
        </div>
      </form>
    </div>
  `,
  styles: `
    :host { display: block; }
    .si { display: grid; grid-template-columns: minmax(0, 1.1fr) minmax(0, 1fr); gap: var(--s-6); grid-template-rows: minmax(min-content, 1fr); align-items: stretch; min-height: calc(100vh - var(--bar-h) - 48px); min-height: calc(100dvh - var(--bar-h) - 48px); }

    /* The story is a quiet instrument panel: smaller and dimmer than the card, never something to fill in. */
    .story { display: flex; flex-direction: column; justify-content: center; gap: var(--s-5); padding: var(--s-5); border-radius: var(--radius); background: var(--chrome); border: 1px solid var(--chrome-line); }
    .pic { display: grid; gap: var(--s-5); max-width: 480px; }
    .win { min-width: 0; border-radius: var(--radius-sm); background: var(--stage); box-shadow: var(--well); }
    .band { display: flex; align-items: center; height: 32px; box-sizing: border-box; padding: 0 var(--s-2); border-radius: var(--radius-sm) var(--radius-sm) 0 0; background: var(--chrome-2); border-bottom: 1px solid var(--chrome-line); }
    .plate { flex: 1; min-width: 0; display: flex; align-items: center; height: 24px; box-sizing: border-box; padding: 0 var(--s-2); border-radius: var(--s-1); background: var(--recess); box-shadow: var(--recess-edge); color: var(--chrome-ink-2); font-family: var(--font-mono); font-size: var(--fs-12); line-height: 16px; white-space: nowrap; }
    .mini { border-radius: 0 0 var(--radius-sm) var(--radius-sm); background: oklch(0.93 0.006 150); }
    .m-head { height: 24px; background: oklch(0.42 0.07 160); }
    .m-body { display: grid; grid-template-columns: minmax(0, 1.5fr) minmax(0, 1fr); gap: var(--s-2); padding: var(--s-3); }
    .m-card { display: grid; align-content: start; gap: var(--s-2); padding: var(--s-3); border-radius: var(--s-1); background: oklch(0.99 0 0); height: 176px; box-sizing: border-box; }
    .m-card.side { height: 120px; }
    .b { display: block; height: 4px; border-radius: 2px; background: oklch(0.82 0.01 250); }
    .b-title { height: 8px; width: 60%; background: oklch(0.55 0.015 250); }
    .b.short { width: 55%; }

    .rows { min-width: 0; margin: 0; padding: 0; list-style: none; }
    .rows li { position: relative; display: grid; grid-template-columns: 24px minmax(0, 1fr) auto; gap: var(--s-3); align-items: center; min-height: 36px; font-size: var(--fs-15); line-height: 20px; }
    .rows li::before { content: ''; position: absolute; left: 11px; top: 0; bottom: 0; width: 1px; background: var(--line); }
    .rows li:first-child::before { top: 18px; }
    .rows li:last-child::before { bottom: 18px; }
    .mark { position: relative; display: grid; place-items: center; width: 24px; height: 24px; border-radius: 50%; background: var(--surface-2); border: 1px solid var(--line-strong); color: var(--text-2); }
    .row-h .mark { background: var(--accent-tint); border-color: var(--lens); color: var(--lens); }
    .row-h .sum { font-weight: 600; }
    .rows time { font-size: var(--fs-13); line-height: 20px; color: var(--text-2); font-variant-numeric: tabular-nums; white-space: nowrap; }
    .what { margin: 0; max-width: 52ch; color: var(--chrome-ink-2); font-size: var(--fs-15); line-height: 24px; }

    /* The card is the screen's one action: it fills its column and centres its content. */
    .card { display: flex; flex-direction: column; justify-content: center; gap: var(--s-2); padding: var(--s-6); border-radius: var(--radius); background: var(--surface); border: 1px solid var(--line-strong); box-shadow: var(--card-shadow); }
    .card h1 { margin: 0 0 var(--s-4); font-size: var(--fs-28); line-height: 32px; }
    label { font-size: var(--fs-15); line-height: 24px; font-weight: 600; }
    .field { display: flex; gap: var(--s-2); }
    .field input { flex: 1; min-width: 0; min-height: 48px; font-family: var(--font-mono); font-size: var(--fs-15); }
    .show { flex: none; width: auto; min-height: 48px; min-width: 72px; }
    .go { width: 100%; min-height: 48px; margin-top: var(--s-2); font-size: var(--fs-15); }
    .si-error { margin: 0; color: var(--danger); font-size: var(--fs-15); line-height: 24px; font-weight: 500; }
    .si-error:empty { display: none; }
    .help { margin-top: var(--s-3); color: var(--text-2); }
    .help p { margin: 0 0 var(--s-1); font-size: var(--fs-15); line-height: 24px; }
    .help code { padding: 1px var(--s-1); border-radius: 4px; background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-13); overflow-wrap: anywhere; }

    @media (max-width: 900px) {
      .si { grid-template-columns: 1fr; min-height: 0; gap: var(--s-5); }
      .card { order: -1; padding: var(--s-5); }
      .story { padding: var(--s-4); }
    }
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

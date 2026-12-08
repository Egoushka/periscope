import { Component, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { HttpErrorResponse } from '@angular/common/http';
import { Auth } from './auth';

@Component({
  selector: 'app-sign-in',
  imports: [FormsModule],
  template: `
    <div class="si">
      <section class="story" aria-labelledby="si-what">
        <div class="say">
          <h1 id="si-what">A browser your agent drives while you watch.</h1>
          <p class="lead">See the page live, and take over for the parts that are yours: a sign-in, a card, a decision.</p>
        </div>
        <p class="sr-only">A picture of a session: the agent opened an invoice and asked for the card, and you are now driving the page to pay it.</p>
        <div class="pic" aria-hidden="true">
          <div class="win">
            <div class="band"><span class="plate">pay.example.com</span><span class="drive">You are driving</span></div>
            <div class="mini">
              <div class="m-head">Acme Hosting</div>
              <div class="m-body">
                <div class="m-inv">
                  <span class="m-title">Invoice 2041</span>
                  <span class="m-line"><span>Hosting, December</span><span>€48.00</span></span>
                  <span class="m-line total"><span>Total due</span><span>€48.00</span></span>
                </div>
                <div class="m-pay">
                  <span class="m-label">Card number</span>
                  <span class="m-field">4242 4242 4242 4242</span>
                  <span class="m-btn">Pay €48.00</span>
                </div>
              </div>
            </div>
          </div>
          <ol class="rows">
            <li class="row-a"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.5"/><path d="m10 6-1.2 3.2L5.6 10.4 6.8 7.2z"/></svg></span><span class="sum">Agent opened the invoice</span><span class="when">3 min ago</span></li>
            <li class="row-a"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 5.5h9.5M10 3l2.5 2.5L10 8M13 10.5H3.5M6 8l-2.5 2.5L6 13"/></svg></span><span class="sum">Agent asked you for the card</span><span class="when">2 min ago</span></li>
            <li class="row-h"><span class="mark"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 8V3.8a1 1 0 0 1 2 0V7m0-1.2a1 1 0 0 1 2 0V7m0-.8a1 1 0 0 1 2 0V10a4 4 0 0 1-4 4h-.6a3.2 3.2 0 0 1-2.7-1.5L2.5 9.8a1 1 0 0 1 1.6-1.1l1.4 1.5"/></svg></span><span class="sum">You took over to pay</span><span class="when">just now</span></li>
          </ol>
        </div>
      </section>

      <form class="card" (ngSubmit)="submit()" novalidate aria-labelledby="si-title">
        <h2 id="si-title">Sign in to this Periscope</h2>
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
    /* Both halves size to their content and sit centred together, so neither carries an empty band. */
    .si { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 480px); gap: var(--s-8); justify-content: center; align-content: center; align-items: center; max-width: 1080px; margin-inline: auto; min-height: calc(100vh - var(--bar-h) - 48px); min-height: calc(100dvh - var(--bar-h) - 48px); }

    .story { display: grid; gap: var(--s-6); min-width: 0; }
    .say h1 { margin: 0 0 var(--s-3); max-width: 16ch; font-size: 40px; line-height: 48px; }
    .lead { margin: 0; max-width: 44ch; color: var(--text-2); font-size: var(--fs-17); line-height: 28px; }

    /* The picture repeats the session screen in small: the lens band while the person drives, the page, then the log. The pictured site is light, drawn with the product's own ink tokens inverted. */
    .pic { display: grid; gap: var(--s-4); max-width: 480px; }
    .win { min-width: 0; border-radius: var(--radius-sm); background: var(--stage); box-shadow: var(--well); }
    .band { display: flex; align-items: center; gap: var(--s-3); min-height: 40px; box-sizing: border-box; padding: var(--s-1) var(--s-3) var(--s-1) var(--s-2); border-radius: var(--radius-sm) var(--radius-sm) 0 0; background: var(--lens-band); border-bottom: 1px solid var(--chrome-line); }
    .plate { flex: 1; min-width: 0; display: flex; align-items: center; min-height: 28px; box-sizing: border-box; padding: 0 var(--s-3); border-radius: var(--s-1); background: var(--recess); box-shadow: var(--recess-edge); color: var(--chrome-ink); font-family: var(--font-mono); font-size: var(--fs-13); line-height: 20px; overflow-wrap: anywhere; }
    .drive { flex: none; display: inline-flex; align-items: center; gap: var(--s-2); color: var(--chrome-ink); font-size: var(--fs-13); line-height: 20px; font-weight: 600; }
    .drive::before { content: ''; width: 8px; height: 8px; border-radius: 50%; background: var(--lens); }

    .mini { border-radius: 0 0 var(--radius-sm) var(--radius-sm); background: var(--pill-ink); color: var(--bg); font-size: var(--fs-13); line-height: 20px; }
    .m-head { padding: var(--s-2) var(--s-4); background: var(--accent-ink); color: var(--scrim-ink); font-weight: 600; }
    .m-body { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: var(--s-3); padding: var(--s-3); }
    .m-inv, .m-pay { display: grid; align-content: start; gap: var(--s-2); padding: var(--s-3); border-radius: var(--s-1); background: var(--scrim-ink); }
    .m-title { font-size: var(--fs-15); font-weight: 600; }
    .m-line { display: flex; justify-content: space-between; gap: var(--s-2); color: var(--line); font-variant-numeric: tabular-nums; }
    .m-line.total { padding-top: var(--s-2); border-top: 1px solid var(--chrome-ink-2); color: var(--bg); font-weight: 600; }
    .m-label { color: var(--line); }
    .m-field { padding: var(--s-1) var(--s-2); border: 1px solid var(--line-strong); border-radius: var(--s-1); font-variant-numeric: tabular-nums; }
    .m-btn { padding: var(--s-1) var(--s-2); border-radius: var(--s-1); background: var(--accent-ink); color: var(--scrim-ink); font-weight: 600; text-align: center; }

    .rows { min-width: 0; margin: 0; padding: 0; list-style: none; }
    .rows li { position: relative; display: grid; grid-template-columns: 24px minmax(0, 1fr) auto; gap: var(--s-3); align-items: center; min-height: 32px; font-size: var(--fs-15); line-height: 20px; color: var(--text-2); }
    .rows li::before { content: ''; position: absolute; left: 11px; top: 0; bottom: 0; width: 1px; background: var(--line); }
    .rows li:first-child::before { top: 16px; }
    .rows li:last-child::before { bottom: 16px; }
    .mark { position: relative; display: grid; place-items: center; width: 24px; height: 24px; box-sizing: border-box; border-radius: 50%; background: var(--surface-2); border: 1px solid var(--line-strong); color: var(--text-2); }
    .row-h { color: var(--text); }
    .row-h .mark { background: var(--accent-tint); border-color: var(--lens); color: var(--lens); }
    .row-h .sum { color: var(--text); font-weight: 600; }
    .when { font-size: var(--fs-13); line-height: 20px; color: var(--text-2); font-variant-numeric: tabular-nums; white-space: nowrap; }

    /* The card is the screen's one action: the only raised surface and the only lit key. */
    .card { display: flex; flex-direction: column; gap: var(--s-2); padding: var(--s-6); border-radius: var(--radius); background: var(--surface); border: 1px solid var(--line-strong); box-shadow: var(--card-shadow); }
    .card h2 { margin: 0 0 var(--s-4); font-size: var(--fs-20); line-height: 28px; font-weight: 600; }
    label { font-size: var(--fs-15); line-height: 24px; font-weight: 600; }
    .field { display: flex; gap: var(--s-2); }
    .field input { flex: 1; min-width: 0; min-height: 48px; font-size: var(--fs-15); }
    /* Monospace only once a token is in the field; the placeholder stays in the body face. */
    .field input:not(:placeholder-shown) { font-family: var(--font-mono); }
    .show { flex: none; width: auto; min-height: 48px; min-width: 72px; }
    .go { width: 100%; min-height: 48px; margin-top: var(--s-2); font-size: var(--fs-15); }
    .si-error { margin: 0; color: var(--danger); font-size: var(--fs-15); line-height: 24px; font-weight: 500; }
    .si-error:empty { display: none; }
    .help { margin-top: var(--s-4); padding-top: var(--s-4); border-top: 1px solid var(--line); color: var(--text-2); }
    .help p { margin: 0; font-size: var(--fs-13); line-height: 24px; }
    .help code { padding: 1px var(--s-1); border-radius: 4px; background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-13); overflow-wrap: anywhere; }

    @media (max-width: 900px) {
      .si { grid-template-columns: minmax(0, 1fr); min-height: 0; gap: var(--s-5); }
      /* Headline, then the action, then the picture: the card must not sink below the illustration on a phone. */
      .story { display: contents; }
      .say { order: -2; }
      .card { order: -1; padding: var(--s-5); }
      .say h1 { font-size: var(--fs-28); line-height: 32px; }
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

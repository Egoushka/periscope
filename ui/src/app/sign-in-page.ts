import { Component, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { HttpErrorResponse } from '@angular/common/http';
import { Auth } from './auth';

@Component({
  selector: 'app-sign-in',
  imports: [FormsModule],
  template: `
    <div class="si">
      <section class="si-story" aria-labelledby="si-title">
        <h1 id="si-title">Your agent drives. You take over for the card number.</h1>
        <p class="si-alt">An animated illustration: an agent opens a checkout page and fills in the form, stops at the card field and asks for you, you take control and type the card number and one-time code yourself, then hand the browser back.</p>
        <div class="scene" aria-hidden="true">
          <div class="frame">
            <div class="frame-head">
              <span class="url">shop.example/checkout</span>
              <span class="drives">
                <span class="d d-agent"><i></i>Agent</span>
                <span class="d d-needs"><i></i>Needs you</span>
                <span class="d d-you"><i></i>You</span>
              </span>
            </div>
            <div class="page">
              <div class="page-top"><strong>Checkout</strong><span class="total">$48.00</span></div>
              <div class="fl"><span class="lb">Email</span><span class="in"><span class="typed typed-email">sam@example.com</span></span></div>
              <div class="fl"><span class="lb">Card number</span><span class="in in-card"><span class="typed typed-card">•••• •••• •••• ••••</span><span class="cw cw-card"><i class="caret"></i></span></span></div>
              <div class="fl"><span class="lb">One-time code</span><span class="in in-otp"><span class="typed typed-otp">••••••</span><span class="cw cw-otp"><i class="caret"></i></span></span></div>
              <span class="pay">Pay $48.00</span>
            </div>
          </div>
          <ol class="log">
            <li class="r r1"><b class="who-a">Agent</b><span>Opened shop.example/checkout</span></li>
            <li class="r r2"><b class="who-a">Agent</b><span>Filled in the email</span></li>
            <li class="r r3"><b class="who-a">Agent</b><span>Clicked Continue to payment</span></li>
            <li class="r r4"><b class="who-n">Needs you</b><span>Card number is yours to type</span></li>
            <li class="r r5"><b class="who-y">You</b><span>Took control and typed the card and code</span></li>
            <li class="r r6"><b class="who-a">Agent</b><span>You handed back; it pressed Pay</span></li>
          </ol>
        </div>
      </section>

      <form class="card" (ngSubmit)="submit()" novalidate>
        <h2>Paste your owner token</h2>
        <ol class="where">
          <li>First start: the server prints the token in its log.</li>
          <li>Your own: set <code>PERISCOPE_OWNER_TOKEN</code> before you start it.</li>
        </ol>
        <label for="token">Owner token</label>
        <div class="field">
          <input id="token" name="token" [type]="shown() ? 'text' : 'password'" autocomplete="current-password" required
            placeholder="example-token-xxxx-xxxx-xxxx" spellcheck="false" autocapitalize="off"
            [(ngModel)]="token" aria-describedby="token-help token-error" [attr.aria-invalid]="error() ? 'true' : null" />
          <button type="button" class="show" (click)="shown.set(!shown())" [attr.aria-pressed]="shown()">{{ shown() ? 'Hide' : 'Show' }}</button>
        </div>
        <p id="token-error" class="si-error" role="alert">{{ error() }}</p>
        <button type="submit" class="go" [disabled]="busy()">Sign in</button>
        <p class="si-note" id="token-help">The token is kept in a sign-in cookie, not in the browser's storage. If a proxy in front of Periscope signs you in, you never see this page.</p>
      </form>
    </div>
  `,
  styles: `
    :host { display: block; }
    .si { display: grid; grid-template-columns: minmax(0, 1.5fr) minmax(0, 1fr); gap: var(--s-8) var(--s-6); align-items: center; min-height: calc(100vh - var(--bar-h) - 48px); min-height: calc(100dvh - var(--bar-h) - 48px); }
    .si-story { display: grid; gap: var(--s-5); min-width: 0; }
    .si h1 { margin: 0; max-width: 24ch; font-size: 36px; line-height: 40px; }
    .si-alt { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); white-space: nowrap; margin: 0; }

    /* Scene: the product in miniature. Without motion preference it rests on the moment you are typing. */
    .scene { --t: 22s; display: grid; grid-template-columns: minmax(0, 1fr) 248px; gap: var(--s-4); height: clamp(420px, 70vh, 580px); }
    .frame { display: flex; flex-direction: column; min-height: 0; background: var(--stage); border: 1px solid var(--lens); border-radius: 12px; overflow: hidden; }
    .frame-head { display: flex; align-items: center; gap: var(--s-3); padding: var(--s-2) var(--s-3); background: var(--chrome); border-bottom: 1px solid var(--chrome-line); }
    .url { flex: 1; min-width: 0; padding: var(--s-1) var(--s-3); border-radius: var(--radius-sm); background: var(--chrome-2); color: var(--chrome-ink-2); font-family: var(--font-mono); font-size: var(--fs-12); line-height: 16px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .drives { position: relative; flex: none; width: 104px; height: 24px; font-size: var(--fs-13); font-weight: 600; }
    .d { position: absolute; inset: 0; display: inline-flex; align-items: center; gap: var(--s-2); opacity: 0; line-height: 24px; }
    .d i { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
    .d-agent { color: var(--chrome-ink); }
    .d-needs { color: var(--warn-ink); }
    .d-needs i { background: var(--warn-line); }
    .d-you { color: var(--lens); opacity: 1; }
    .page { flex: 1; display: flex; flex-direction: column; justify-content: center; gap: var(--s-4); padding: var(--s-5); background: var(--surface); font-size: var(--fs-13); line-height: 20px; }
    .page-top { display: flex; justify-content: space-between; align-items: baseline; padding-bottom: var(--s-3); border-bottom: 1px solid var(--line); font-size: var(--fs-15); }
    .total { font-variant-numeric: tabular-nums; color: var(--text-2); font-weight: 500; }
    .fl { display: grid; gap: var(--s-1); }
    .lb { color: var(--text-2); font-size: var(--fs-12); line-height: 16px; font-weight: 500; }
    .in { display: flex; align-items: center; min-height: 40px; box-sizing: border-box; padding: 0 var(--s-3); border: 1px solid var(--line-strong); border-radius: var(--radius-sm); background: var(--bg); font-family: var(--font-mono); font-size: var(--fs-13); white-space: nowrap; }
    .typed { display: inline-block; overflow: hidden; vertical-align: bottom; }
    .typed-email { width: 15ch; }
    .typed-card { width: 19ch; }
    .typed-otp { width: 6ch; }
    .in-card, .in-otp { border-color: var(--lens); }
    .in-otp { border-color: var(--line-strong); }
    .cw { display: none; }
    .caret { display: block; width: 2px; height: 16px; margin-left: 2px; background: var(--lens); }
    .pay { align-self: start; padding: var(--s-2) var(--s-5); border: 1px solid var(--line-strong); border-radius: var(--radius-sm); color: var(--text-2); font-weight: 600; }

    .log { display: flex; flex-direction: column; justify-content: flex-start; gap: var(--s-5); padding-top: var(--s-2); margin: 0; padding-right: 0; padding-bottom: 0; padding-left: var(--s-4); list-style: none; border-left: 1px solid var(--line); }
    .r { display: grid; gap: 2px; font-size: var(--fs-13); line-height: 20px; color: var(--text); }
    .r b { font-size: var(--fs-12); line-height: 16px; font-weight: 600; }
    .who-a { color: var(--text-2); }
    .who-n { color: var(--warn-ink); }
    .who-y { color: var(--lens); }
    .r6 { opacity: 0; }

    @media (prefers-reduced-motion: no-preference) {
      .scene { animation: fade var(--t) linear infinite; }
      .frame { animation: frame var(--t) linear infinite; }
      .d-agent { animation: d-agent var(--t) linear infinite; }
      .d-needs { animation: d-needs var(--t) linear infinite; }
      .d-you { animation: d-you var(--t) linear infinite; }
      .typed-email { animation: t-email var(--t) steps(15, end) infinite; }
      .typed-card { animation: t-card var(--t) steps(19, end) infinite; }
      .typed-otp { animation: t-otp var(--t) steps(6, end) infinite; }
      .in-card { animation: f-card var(--t) linear infinite; }
      .in-otp { animation: f-otp var(--t) linear infinite; }
      .cw { display: block; animation: cw-card var(--t) linear infinite; }
      .cw-otp { animation-name: cw-otp; }
      .caret { animation: blink 1.2s ease-in-out infinite; }
      .pay { animation: pay var(--t) linear infinite; }
      .r1 { animation: r1 var(--t) ease-out infinite; }
      .r2 { animation: r2 var(--t) ease-out infinite; }
      .r3 { animation: r3 var(--t) ease-out infinite; }
      .r4 { animation: r4 var(--t) ease-out infinite; }
      .r5 { animation: r5 var(--t) ease-out infinite; }
      .r6 { animation: r6 var(--t) ease-out infinite; }
    }
    /* One 22 s loop: the agent fills the form, stops at the card (about 5 s), you type (about 8 s to 15 s), you hand back (about 17 s), then it fades and restarts. Fades take 0.3 s or more; nothing blinks faster than once a second. */
    @keyframes fade { 0% { opacity: 0; } 2% { opacity: 1; } 95% { opacity: 1; } 97% { opacity: 0; } 100% { opacity: 0; } }
    @keyframes frame { 0%, 33% { border-color: var(--chrome-line); } 35%, 76% { border-color: var(--lens); } 78%, 100% { border-color: var(--chrome-line); } }
    @keyframes d-agent { 0%, 22% { opacity: 1; } 24%, 77% { opacity: 0; } 79%, 100% { opacity: 1; } }
    @keyframes d-needs { 0%, 22% { opacity: 0; } 24%, 31% { opacity: 1; } 33%, 100% { opacity: 0; } }
    @keyframes d-you { 0%, 33% { opacity: 0; } 35%, 76% { opacity: 1; } 78%, 100% { opacity: 0; } }
    @keyframes t-email { 0%, 4% { width: 0; } 9% { width: 15ch; } 97.5% { width: 15ch; } 97.6%, 100% { width: 0; } }
    @keyframes t-card { 0%, 38% { width: 0; } 56% { width: 19ch; } 97.5% { width: 19ch; } 97.6%, 100% { width: 0; } }
    @keyframes t-otp { 0%, 60% { width: 0; } 70% { width: 6ch; } 97.5% { width: 6ch; } 97.6%, 100% { width: 0; } }
    @keyframes f-card { 0%, 23% { border-color: var(--line-strong); } 25%, 33% { border-color: var(--warn-line); } 35%, 58% { border-color: var(--lens); } 60%, 100% { border-color: var(--line-strong); } }
    @keyframes f-otp { 0%, 58% { border-color: var(--line-strong); } 60%, 72% { border-color: var(--lens); } 74%, 100% { border-color: var(--line-strong); } }
    @keyframes cw-card { 0%, 36% { opacity: 0; } 38%, 57% { opacity: 1; } 59%, 100% { opacity: 0; } }
    @keyframes cw-otp { 0%, 59% { opacity: 0; } 61%, 71% { opacity: 1; } 73%, 100% { opacity: 0; } }
    @keyframes blink { 0%, 100% { opacity: 1; } 50% { opacity: 0.25; } }
    @keyframes pay { 0%, 77% { background: transparent; color: var(--text-2); } 79%, 100% { background: var(--text); color: var(--bg); } }
      @keyframes r1 { 0% { opacity: 0; transform: translateY(4px) } 2% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }
      @keyframes r2 { 0%,8% { opacity: 0; transform: translateY(4px) } 10% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }
      @keyframes r3 { 0%,16% { opacity: 0; transform: translateY(4px) } 18% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }
      @keyframes r4 { 0%,26% { opacity: 0; transform: translateY(4px) } 28% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }
      @keyframes r5 { 0%,34% { opacity: 0; transform: translateY(4px) } 36% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }
      @keyframes r6 { 0%,77% { opacity: 0; transform: translateY(4px) } 79% { opacity: 1; transform: none } 97.5% { opacity: 1 } 97.6%,100% { opacity: 0 } }

    .card { align-self: center; display: grid; gap: var(--s-3); padding: var(--s-6); margin: 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--card-shadow); font-size: var(--fs-15); line-height: 24px; }
    .card h2 { margin: 0; font-size: var(--fs-28); line-height: 32px; font-weight: 650; letter-spacing: -0.02em; }
    .where { margin: 0 0 var(--s-2); padding-left: var(--s-5); color: var(--text-2); }
    .where li { margin-bottom: var(--s-1); padding-left: var(--s-1); }
    .where code { padding: 1px var(--s-1); border-radius: 4px; background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-15); overflow-wrap: anywhere; }
    label { font-weight: 600; }
    .field { display: flex; gap: var(--s-2); }
    .field input { flex: 1; min-width: 0; min-height: 48px; font-family: var(--font-mono); font-size: var(--fs-15); }
    .show { flex: none; width: auto; min-height: 48px; min-width: 72px; }
    .go { width: 100%; min-height: 48px; padding: var(--s-2) var(--s-5); border-color: var(--accent); background: var(--accent); color: var(--accent-ink); font-size: var(--fs-15); font-weight: 650; box-shadow: none; }
    .go:hover:not(:disabled) { background: var(--accent-hover); }
    .go:active:not(:disabled) { box-shadow: none; }
    .go:disabled { background: var(--surface-2); border-color: var(--line); color: var(--text-2); }
    .si-error { margin: 0; color: var(--danger); font-size: var(--fs-15); line-height: 24px; font-weight: 500; }
    .si-error:empty { display: none; }
    .si-note { margin: 0; color: var(--text-2); }

    @media (max-width: 900px) {
      .si { grid-template-columns: 1fr; min-height: 0; gap: var(--s-6); }
      .scene { grid-template-columns: 1fr; height: auto; }
      .frame { min-height: 360px; }
      .log { padding: var(--s-4) 0 0; border-left: 0; border-top: 1px solid var(--line); }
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

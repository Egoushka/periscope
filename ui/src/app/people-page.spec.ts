import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { provideRouter } from '@angular/router';
import { describe, it, expect } from 'vitest';
import { Auth } from './auth';
import { PeoplePage } from './people-page';

const row = (person: string, tokens: number, disabled = false) => ({ person, sessions: 1, tokens, disabled });

describe('PeoplePage', () => {
  it('offers actions only where the server would not answer 409, and confirms by name', () => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])] });
    TestBed.inject(Auth).me.set({ tier: 'owner', person: 'yehor', role: 'admin' });
    const fixture = TestBed.createComponent(PeoplePage);
    const http = TestBed.inject(HttpTestingController);
    http.expectOne('/api/admin/people').flush([row('yehor', 2), row('owner', 0), row('olena', 1), row('sam', 0, true)]);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    const buttons = (p: string) => [...el.querySelectorAll(`[data-person="${p}"] button`)].map((b) => b.textContent?.trim());
    expect(buttons('yehor')).toEqual([]);
    expect(buttons('owner')).toEqual([]);
    expect(buttons('olena')).toEqual(['Revoke tokens', 'Disable']);
    expect(buttons('sam')).toEqual(['Enable']);

    expect(el.querySelector('[data-person="yehor"]')?.textContent).toContain('You cannot disable your own account');
    expect(el.querySelector('[data-person="owner"]')?.textContent).toContain('Built-in account');
    expect(el.textContent).not.toContain('Adding people');

    (el.querySelectorAll('[data-person="olena"] button')[1] as HTMLButtonElement).click();
    fixture.detectChanges();
    expect(el.querySelector('.verify')?.textContent).toContain('Disable "olena"');
    (el.querySelectorAll('.verify button')[0] as HTMLButtonElement).click();
    http.expectOne({ method: 'POST', url: '/api/admin/people/olena/disable' }).flush(null, { status: 204, statusText: 'No Content' });
    http.expectOne('/api/admin/people').flush([row('yehor', 2), row('owner', 0), { ...row('olena', 1), disabled: true }]);
    fixture.detectChanges();
    expect(el.querySelector('[role="status"][aria-live="polite"]')?.textContent).toContain('olena disabled.');
    fixture.destroy();
  });
});

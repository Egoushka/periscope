import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { provideRouter } from '@angular/router';
import { describe, it, expect, vi, afterEach } from 'vitest';
import { POLL_MS } from './api';
import { DevicesPage } from './devices-page';

const asking = { id: 'p1', name: 'Kitchen MacBook', code: 'BCDFGHJKLMNPQR', askedAt: '2026-12-25T10:00:00Z' };
const paired = { id: 'd1', name: 'Desk MacBook', pairedAt: '2026-12-25T09:00:00Z', lastUsed: null };

describe('DevicesPage', () => {
  afterEach(() => vi.useRealTimers());

  function open() {
    vi.useFakeTimers();
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])] });
    const fixture = TestBed.createComponent(DevicesPage);
    fixture.detectChanges();
    vi.advanceTimersByTime(0);
    const http = TestBed.inject(HttpTestingController);
    const el: HTMLElement = fixture.nativeElement;
    const answer = (waiting: unknown[], devices: unknown[]) => {
      http.expectOne('/api/devices/pairings').flush(waiting);
      http.expectOne('/api/devices').flush(devices);
      fixture.detectChanges();
    };
    const button = (scope: string, text: string) => [...el.querySelectorAll<HTMLButtonElement>(`${scope} button`)].find((b) => b.textContent?.trim() === text)!;
    return { fixture, http, el, answer, button };
  }

  it('shows the code to compare and accepts only the pairing the person picks', () => {
    const { fixture, http, el, answer, button } = open();
    answer([asking], []);
    const row = el.querySelector('[data-pairing="p1"]')!;
    expect(row.textContent).toContain('Kitchen MacBook');
    expect(row.textContent).toContain('BCDFGHJ KLMNPQR');
    expect(el.textContent).toContain('Accept only if the Mac is in front of you and shows the same code');

    button('[data-pairing="p1"]', 'Accept').click();
    http.expectOne({ method: 'POST', url: '/api/devices/pairings/p1/accept' }).flush({ deviceId: 'd2' });
    fixture.detectChanges();
    vi.advanceTimersByTime(0);
    answer([], [{ ...paired, id: 'd2', name: 'Kitchen MacBook' }]);
    expect(el.querySelector('[data-pairing]')).toBeNull();
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Kitchen MacBook can sign in now.');
    fixture.destroy();
  });

  it('removes a device only after the person confirms it by name', () => {
    const { fixture, http, el, answer, button } = open();
    answer([], [paired]);
    expect(el.querySelector('[data-device="d1"]')?.textContent).toContain('Never used');

    button('[data-device="d1"]', 'Remove').click();
    fixture.detectChanges();
    expect(el.querySelector('.verify')?.textContent).toContain('Remove "Desk MacBook"?');
    button('.verify', 'Yes, remove "Desk MacBook"').click();
    http.expectOne({ method: 'DELETE', url: '/api/devices/d1' }).flush(null, { status: 204, statusText: 'No Content' });
    fixture.detectChanges();
    vi.advanceTimersByTime(0);
    answer([], []);
    expect(el.textContent).toContain('No Mac is paired.');
    fixture.destroy();
  });

  it('says so when more than one asks, and keeps every row where it was', () => {
    const { fixture, el, answer } = open();
    const stranger = { ...asking, id: 'p0', code: 'ZZZZZZZZZZ' };
    answer([stranger, asking], []);
    expect(el.textContent).toContain('Only one of these can be yours');

    // The older request runs out: the row under the pointer must not become another one.
    vi.advanceTimersByTime(POLL_MS);
    answer([asking], []);
    const rows = () => [...el.querySelectorAll('[data-pairing]')].map((r) => r.getAttribute('data-pairing'));
    expect(rows()).toEqual(['p0', 'p1']);
    const gone = el.querySelector('[data-pairing="p0"]')!;
    expect(gone.textContent).toContain('no longer waiting');
    expect(gone.querySelector('button')!.disabled).toBe(true);
    expect(el.querySelector<HTMLButtonElement>('[data-pairing="p1"] button')!.disabled).toBe(false);

    vi.advanceTimersByTime(POLL_MS);
    answer([], []);
    expect(rows()).toEqual([]);
    fixture.destroy();
  });

  it('keeps a Mac listed whose removal was not saved, to remove it again', () => {
    const { fixture, http, el, answer, button } = open();
    answer([], [paired]);
    button('[data-device="d1"]', 'Remove').click();
    fixture.detectChanges();
    button('.verify', 'Yes, remove "Desk MacBook"').click();
    http.expectOne({ method: 'DELETE', url: '/api/devices/d1' }).flush({ error: 'the device list could not be kept' }, { status: 500, statusText: 'Internal Server Error' });
    fixture.detectChanges();
    vi.advanceTimersByTime(0);
    answer([], [{ ...paired, removalUnsaved: true }]);
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Could not remove Desk MacBook');
    const row = el.querySelector('[data-device="d1"]')!;
    expect(row.textContent).toContain('Signed out, but not saved: remove it again');
    expect(button('[data-device="d1"]', 'Remove')).toBeTruthy();
    fixture.destroy();
  });

  it('says why the list is refused to a sign-in that is not a browser', () => {
    const { fixture, http, el } = open();
    http.expectOne('/api/devices/pairings').flush({ error: 'devices are managed from a browser sign-in, not with a token' }, { status: 403, statusText: 'Forbidden' });
    for (const r of http.match('/api/devices')) if (!r.cancelled) r.flush({}, { status: 403, statusText: 'Forbidden' });
    fixture.detectChanges();
    expect(el.textContent).toContain('managed from a browser sign-in');
    fixture.destroy();
  });
});

import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { provideRouter } from '@angular/router';
import { describe, it, expect, vi, afterEach } from 'vitest';
import { DevicesPage } from './devices-page';

const asking = { id: 'p1', name: 'Kitchen MacBook', code: 'BCDFGHJK', askedAt: '2026-12-25T10:00:00Z' };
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
    expect(row.textContent).toContain('BCDF GHJK');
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

  it('says why the list is refused to a sign-in that is not a browser', () => {
    const { fixture, http, el } = open();
    http.expectOne('/api/devices/pairings').flush({ error: 'devices are managed from a browser sign-in, not with a token' }, { status: 403, statusText: 'Forbidden' });
    for (const r of http.match('/api/devices')) if (!r.cancelled) r.flush({}, { status: 403, statusText: 'Forbidden' });
    fixture.detectChanges();
    expect(el.textContent).toContain('managed from a browser sign-in');
    fixture.destroy();
  });
});

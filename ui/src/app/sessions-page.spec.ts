import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { provideRouter } from '@angular/router';
import { describe, it, expect, vi, afterEach } from 'vitest';
import { SessionsPage } from './sessions-page';

const session = (id: string, state: string) => ({
  id, engine: 'chromium', profile: null, policy: 'read', purpose: 'p', state, driver: 'agent',
  url: null, tier: 'full', viewer: 'screencast', handoffReason: null, createdAt: '', lastActivityAt: '', contextCostMb: 0,
});

describe('SessionsPage', () => {
  afterEach(() => vi.useRealTimers());

  it('shows live sessions and highlights needs-you', () => {
    vi.useFakeTimers();
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])] });
    const fixture = TestBed.createComponent(SessionsPage);
    fixture.detectChanges();
    vi.advanceTimersByTime(0);
    const http = TestBed.inject(HttpTestingController);
    http.expectOne('/api/engines').flush([{ name: 'chromium', tier: 'full', protocol: 'cdp', available: true, footprintMb: 600 }]);
    http.expectOne('/api/sessions')
      .flush([{ ...session('a', 'needs-you'), escalatedFrom: 'moli' }, session('b', 'agent'), session('c', 'closed')]);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelectorAll('.card').length).toBe(2);
    expect(el.querySelectorAll('.card.needs-you').length).toBe(1);
    expect(el.querySelector('img')?.getAttribute('src')).toContain('/api/sessions/a/screenshot');
    expect(el.querySelector('.tier')?.textContent).toBe('full');
    expect(el.textContent).toContain('escalated from moli');
    fixture.destroy();
  });
});

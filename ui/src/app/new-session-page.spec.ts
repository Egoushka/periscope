import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { provideRouter } from '@angular/router';
import { describe, it, expect } from 'vitest';
import { NewSessionPage } from './new-session-page';

describe('NewSessionPage', () => {
  it('disables unavailable engines', () => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])] });
    const fixture = TestBed.createComponent(NewSessionPage);
    fixture.detectChanges();
    const http = TestBed.inject(HttpTestingController);
    http.expectOne('/api/engines').flush([
      { name: 'chromium', tier: 'full', protocol: 'cdp', available: true, footprintMb: 600 },
      { name: 'firefox', tier: 'full', protocol: 'bidi', available: false, footprintMb: null },
    ]);
    http.expectOne('/api/profiles').flush([]);
    fixture.detectChanges();
    const opts = Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('option'));
    expect(opts.find((o) => o.textContent?.includes('firefox'))?.disabled).toBe(true);
    expect(opts.find((o) => o.textContent?.includes('chromium'))?.disabled).toBe(false);
  });
});

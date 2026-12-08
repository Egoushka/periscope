import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { of } from 'rxjs';
import { ApiService, poll, wsUrl } from './api';

describe('ApiService', () => {
  let api: ApiService;
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
    api = TestBed.inject(ApiService);
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  it('saves a profile by deleting the session with saveProfile', () => {
    api.deleteSession('abc', 'work').subscribe();
    const req = http.expectOne('/api/sessions/abc?saveProfile=work');
    expect(req.request.method).toBe('DELETE');
    req.flush(null);
  });

  it('closes a session without saveProfile', () => {
    api.deleteSession('abc').subscribe();
    http.expectOne('/api/sessions/abc').flush(null);
  });

  it('posts takeover and handback', () => {
    api.takeover('abc').subscribe();
    expect(http.expectOne('/api/sessions/abc/takeover').request.method).toBe('POST');
    api.handback('abc').subscribe();
    expect(http.expectOne('/api/sessions/abc/handback').request.method).toBe('POST');
  });

  it('creates a human-driven act session', () => {
    api.createSession({ engine: 'firefox', purpose: 'Sign in once', policy: 'act', driver: 'human' }).subscribe();
    const req = http.expectOne('/api/sessions');
    expect(req.request.body).toMatchObject({ policy: 'act', driver: 'human', engine: 'firefox' });
    req.flush({});
  });

  it('builds screencast and input websocket urls', () => {
    expect(wsUrl('/x', { protocol: 'https:', host: 'h' })).toBe('wss://h/x');
    expect(wsUrl('/x', { protocol: 'http:', host: 'h' })).toBe('ws://h/x');
    expect(api.screencastUrl('a b')).toContain('/api/sessions/a%20b/screencast');
    expect(api.inputUrl('a')).toContain('/api/sessions/a/input');
  });

  it('builds a cache-busting screenshot url', () => {
    expect(api.screenshotUrl('a b', 3)).toBe('/api/sessions/a%20b/screenshot?t=3');
  });
});

describe('poll', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it('fires immediately and then on each interval', () => {
    const source = vi.fn(() => of(1));
    const sub = poll(source, 1000).subscribe();
    vi.advanceTimersByTime(0);
    expect(source).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(2000);
    expect(source).toHaveBeenCalledTimes(3);
    sub.unsubscribe();
  });
});

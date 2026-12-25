import { Injectable, inject } from '@angular/core';
import { HttpClient } from '@angular/common/http';
import { Observable, switchMap, timer } from 'rxjs';

export type SessionState = 'starting' | 'agent' | 'human' | 'needs-you' | 'closed';

export type Tier = 'fetch' | 'light' | 'full';
export type Viewer = 'screencast' | 'none';

export interface Engine {
  name: string;
  tier: Tier;
  protocol: string;
  available: boolean;
  footprintMb: number | null;
}

export const AUTO_ENGINE = 'auto';
export const AUTO_LABEL = 'Auto: light first, escalate on need';

export interface Session {
  id: string;
  engine: string;
  tier: Tier;
  profile: string | null;
  policy: 'read' | 'act';
  purpose: string;
  state: SessionState;
  driver: 'agent' | 'human';
  url: string | null;
  viewer: Viewer;
  escalatedFrom?: string;
  handoffReason: string | null;
  createdAt: string;
  lastActivityAt: string;
  contextCostMb: number;
}

export interface ActionEntry {
  at: string;
  actor: string;
  tool: string;
  summary: string;
  outcome: string;
}

export interface Profile {
  name: string;
  createdAt: string;
}

export interface NewSession {
  engine: string;
  profile?: string;
  purpose: string;
  policy: 'read' | 'act';
  driver: 'agent' | 'human';
}

export type Role = 'admin' | 'member';

/** A Mac waiting for a person to accept the code it shows. */
export interface PairingRequest {
  id: string;
  name: string;
  code: string;
  askedAt: string;
}

export interface Device {
  id: string;
  name: string;
  pairedAt: string;
  lastUsed: string | null;
  /** Signed out, but the hub could not write that down: it is removed again. */
  removalUnsaved?: boolean;
}

export interface Me {
  tier: 'owner' | 'agent' | 'device';
  person: string;
  role: Role;
}

export interface TokenInfo {
  name: string;
  created: string;
  lastUsed: string | null;
}

/** The secret is in `token` and is sent only in this one response. */
export interface NewToken {
  name: string;
  token: string;
}

export interface PersonCounts {
  person: string;
  sessions: number;
  tokens: number;
  disabled: boolean;
}

export interface PageSnapshot {
  url: string | null;
  title: string | null;
  text: string;
}

export type InputMessage =
  | { type: 'click' | 'move' | 'down' | 'up'; x: number; y: number }
  | { type: 'key'; key: string }
  | { type: 'text'; text: string }
  | { type: 'scroll'; x?: number; y?: number; dy: number };

/** Text events the /live socket sends besides binary jpeg frames. */
export type LiveEvent =
  | { type: 'state'; state: SessionState; driver?: 'agent' | 'human'; handoffReason?: string | null }
  | { type: 'url'; url: string | null }
  | { type: 'escalated'; engine?: string; tier?: Tier; escalatedFrom?: string };

export function wsUrl(path: string, loc: { protocol: string; host: string } = location) {
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}${path}`;
}

export const POLL_MS = 2000;

/** Re-runs `source` immediately and then every `ms`, so a slow request never stacks up. */
export function poll<T>(source: () => Observable<T>, ms = POLL_MS): Observable<T> {
  return timer(0, ms).pipe(switchMap(source));
}

@Injectable({ providedIn: 'root' })
export class ApiService {
  private readonly http = inject(HttpClient);

  engines() {
    return this.http.get<Engine[]>('/api/engines');
  }
  sessions() {
    return this.http.get<Session[]>('/api/sessions');
  }
  session(id: string) {
    return this.http.get<Session>(`/api/sessions/${encodeURIComponent(id)}`);
  }
  createSession(body: NewSession) {
    return this.http.post<Session>('/api/sessions', body);
  }
  deleteSession(id: string, saveProfile?: string) {
    const url = `/api/sessions/${encodeURIComponent(id)}`;
    return this.http.delete<void>(url, saveProfile ? { params: { saveProfile } } : {});
  }
  takeover(id: string) {
    return this.http.post<void>(`/api/sessions/${encodeURIComponent(id)}/takeover`, {});
  }
  handback(id: string, keepPrivate = false) {
    return this.http.post<void>(`/api/sessions/${encodeURIComponent(id)}/handback`, keepPrivate ? { private: true } : {});
  }
  actions(id: string) {
    return this.http.get<ActionEntry[]>(`/api/sessions/${encodeURIComponent(id)}/actions`);
  }
  profiles() {
    return this.http.get<Profile[]>('/api/profiles');
  }
  deleteProfile(name: string) {
    return this.http.delete<void>(`/api/profiles/${encodeURIComponent(name)}`);
  }
  me() {
    return this.http.get<Me>('/api/me');
  }
  login(token: string) {
    return this.http.post<void>('/api/login', { token });
  }
  logout() {
    return this.http.post<void>('/api/logout', {});
  }
  tokens() {
    return this.http.get<TokenInfo[]>('/api/tokens');
  }
  createToken(name: string) {
    return this.http.post<NewToken>('/api/tokens', { name });
  }
  revokeToken(name: string) {
    return this.http.delete<void>(`/api/tokens/${encodeURIComponent(name)}`);
  }
  pairings() {
    return this.http.get<PairingRequest[]>('/api/devices/pairings');
  }
  acceptPairing(id: string) {
    return this.http.post<void>(`/api/devices/pairings/${encodeURIComponent(id)}/accept`, {});
  }
  devices() {
    return this.http.get<Device[]>('/api/devices');
  }
  removeDevice(id: string) {
    return this.http.delete<void>(`/api/devices/${encodeURIComponent(id)}`);
  }
  people() {
    return this.http.get<PersonCounts[]>('/api/admin/people');
  }
  disablePerson(person: string) {
    return this.http.post<void>(`/api/admin/people/${encodeURIComponent(person)}/disable`, null);
  }
  enablePerson(person: string) {
    return this.http.post<void>(`/api/admin/people/${encodeURIComponent(person)}/enable`, null);
  }
  revokePersonTokens(person: string) {
    return this.http.delete<void>(`/api/admin/people/${encodeURIComponent(person)}/tokens`);
  }
  snapshot(id: string) {
    return this.http.get<PageSnapshot>(`/api/sessions/${encodeURIComponent(id)}/snapshot`);
  }
  liveUrl(id: string) {
    return wsUrl(`/api/sessions/${encodeURIComponent(id)}/live`);
  }
  screenshotUrl(id: string, tick: number) {
    return `/api/sessions/${encodeURIComponent(id)}/screenshot?t=${tick}`;
  }
}

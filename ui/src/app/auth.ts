import { HttpErrorResponse, HttpInterceptorFn } from '@angular/common/http';
import { Injectable, computed, inject, signal } from '@angular/core';
import { catchError, tap, throwError } from 'rxjs';
import { ApiService, Me } from './api';

/** `undefined` while the first /api/me is pending, `null` when nobody is signed in. */
@Injectable({ providedIn: 'root' })
export class Auth {
  private readonly api = inject(ApiService);
  readonly me = signal<Me | null | undefined>(undefined);
  readonly isAdmin = computed(() => this.me()?.role === 'admin');

  check() {
    this.api.me().subscribe({
      next: (m) => this.me.set(m),
      error: () => this.me.set(null),
    });
  }
  login(token: string) {
    return this.api.login(token).pipe(tap(() => this.check()));
  }
  logout() {
    this.api.logout().subscribe({ complete: () => this.check(), error: () => this.check() });
  }
  expired() {
    this.me.set(null);
  }
}

/** Any 401 from the API returns the person to sign-in; a wrong token on the sign-in form stays on it. */
export const unauthorizedInterceptor: HttpInterceptorFn = (req, next) => {
  const auth = inject(Auth);
  return next(req).pipe(
    catchError((e: unknown) => {
      if (e instanceof HttpErrorResponse && e.status === 401 && !req.url.endsWith('/api/login')) auth.expired();
      return throwError(() => e);
    }),
  );
};

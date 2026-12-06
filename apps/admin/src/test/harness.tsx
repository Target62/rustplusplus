import type { ReactElement } from 'react';
import { MemoryRouter, useLocation } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render } from '@testing-library/react';
import { ApiProvider } from '../api/ApiContext';
import { ApiClient } from '../api/client';
import type { Me, Role } from '../api/contracts';
import { Session } from '../api/session';
import { AuthProvider } from '../auth/AuthProvider';
import { RoleGate } from '../auth/RoleGate';
import { ToastProvider } from '../components/Toasts';

export interface Call {
  method: string;
  path: string;
  query: URLSearchParams;
  body: unknown;
  auth: string | null;
}

export type Handler = (call: Call) => Response | Promise<Response> | undefined;

export function jsonResponse(status: number, body: unknown, headers: Record<string, string> = {}) {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json', ...headers },
  });
}

export function meFor(roles: Role[]): Me {
  return {
    user_id: '01920000-0000-7000-8000-0000000000aa',
    steam_id: '76561198000000009',
    display_name: 'Test User',
    avatar_url: null,
    roles,
    csl_account: null,
  };
}

/** A fetch stub that records calls and answers via `handler` (fallback 404). */
export function makeFetch(handler: Handler) {
  const calls: Call[] = [];
  const fetchImpl = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(
      input instanceof Request ? input.url : input.toString(),
      'http://localhost',
    );
    const call: Call = {
      method: init?.method ?? 'GET',
      path: url.pathname,
      query: url.searchParams,
      body: typeof init?.body === 'string' ? (JSON.parse(init.body) as unknown) : undefined,
      auth: new Headers(init?.headers).get('Authorization'),
    };
    calls.push(call);
    return (await handler(call)) ?? jsonResponse(404, { code: 'not_found', message: 'no route' });
  }) as typeof fetch;
  return { fetchImpl, calls };
}

export function memoryStorage() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

export function makeClient(handler: Handler, now?: () => number) {
  const { fetchImpl, calls } = makeFetch(handler);
  const session = new Session(memoryStorage(), now);
  const client = new ApiClient({ session, fetchImpl });
  return { client, session, calls };
}

export function LocationProbe() {
  const l = useLocation();
  return <output data-testid="location">{l.pathname + l.search}</output>;
}

/** Renders `ui` inside router + query + api + auth providers, signed in with `roles`. */
export function renderSignedIn(
  ui: ReactElement,
  opts: { roles: Role[]; handler: Handler; route?: string },
) {
  const { client, session, calls } = makeClient((c) => {
    if (c.path === '/v1/me') return jsonResponse(200, meFor(opts.roles));
    return opts.handler(c);
  });
  session.setTokens({
    access_token: 'at',
    access_expires_at: Date.now() + 600_000,
    refresh_token: 'rt',
  });
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: 0 } } });
  const utils = render(
    <ApiProvider client={client}>
      <QueryClientProvider client={qc}>
        <MemoryRouter initialEntries={[opts.route ?? '/']}>
          <ToastProvider>
            <AuthProvider>
              <RoleGate>{ui}</RoleGate>
              <LocationProbe />
            </AuthProvider>
          </ToastProvider>
        </MemoryRouter>
      </QueryClientProvider>
    </ApiProvider>,
  );
  return { ...utils, calls, client, session, qc };
}

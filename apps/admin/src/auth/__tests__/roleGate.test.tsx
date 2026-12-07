import { describe, expect, it } from 'vitest';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ApiProvider } from '../../api/ApiContext';
import { ApiClient } from '../../api/client';
import { Session } from '../../api/session';
import { Shell } from '../../components/Shell';
import { ToastProvider } from '../../components/Toasts';
import { StoragePage } from '../../features/storage/StoragePage';
import { UsersPage } from '../../features/admin/UsersPage';
import { TelemetryPage } from '../../features/admin/TelemetryPage';
import { jsonResponse, makeFetch, memoryStorage, meFor, renderSignedIn } from '../../test/harness';
import { AuthProvider } from '../AuthProvider';
import { RoleGate } from '../RoleGate';
import { SignInPage } from '../SignInPage';
import type { Role } from '../../api/contracts';

function App({ client }: { client: ApiClient }) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return (
    <ApiProvider client={client}>
      <QueryClientProvider client={qc}>
        <MemoryRouter initialEntries={['/']}>
          <ToastProvider>
            <AuthProvider>
              <Routes>
                <Route path="/signin" element={<SignInPage />} />
                <Route
                  element={
                    <RoleGate>
                      <Shell />
                    </RoleGate>
                  }
                >
                  <Route index element={<p>QUEUE PAGE</p>} />
                  <Route path="storage" element={<StoragePage />} />
                </Route>
              </Routes>
            </AuthProvider>
          </ToastProvider>
        </MemoryRouter>
      </QueryClientProvider>
    </ApiProvider>
  );
}

function boot(roles: Role[] | null, extra?: (path: string) => Response | undefined) {
  const { fetchImpl, calls } = makeFetch((c) => {
    if (c.path === '/v1/me') return jsonResponse(200, meFor(roles ?? []));
    if (c.path === '/v1/auth/logout') return jsonResponse(204, null);
    return extra?.(c.path);
  });
  const session = new Session(memoryStorage());
  if (roles) {
    session.setTokens({
      access_token: 'at',
      access_expires_at: Date.now() + 600_000,
      refresh_token: 'rt',
    });
  }
  const client = new ApiClient({ session, fetchImpl });
  return { ...render(<App client={client} />), calls, session };
}

describe('role gate', () => {
  it('signed-out visitors are sent to the sign-in screen', async () => {
    boot(null);
    expect(await screen.findByRole('button', { name: 'Login with Steam' })).toBeInTheDocument();
    expect(screen.queryByText('QUEUE PAGE')).not.toBeInTheDocument();
  });

  it('players get an access denied page and no console', async () => {
    const { calls } = boot(['player']);
    expect(await screen.findByRole('heading', { name: 'Access denied' })).toBeInTheDocument();
    expect(screen.queryByText('QUEUE PAGE')).not.toBeInTheDocument();
    expect(screen.queryByRole('navigation', { name: 'Primary' })).not.toBeInTheDocument();
    expect(calls.some((c) => c.path.startsWith('/v1/admin'))).toBe(false);
  });

  it('players can sign out from the denied page', async () => {
    const user = userEvent.setup();
    const { session, calls } = boot(['player']);
    await user.click(await screen.findByRole('button', { name: 'Log out' }));
    await waitFor(() => {
      expect(session.refreshToken).toBeNull();
    });
    expect(calls.some((c) => c.path === '/v1/auth/logout')).toBe(true);
    expect(await screen.findByRole('button', { name: 'Login with Steam' })).toBeInTheDocument();
  });

  it('editors see the console without administration navigation', async () => {
    boot(['player', 'editor']);
    expect(await screen.findByText('QUEUE PAGE')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Highlights/ })).toBeInTheDocument();
    expect(screen.queryByRole('navigation', { name: 'Administration' })).not.toBeInTheDocument();
    expect(screen.queryByRole('link', { name: /Storage/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('link', { name: /Engine health/ })).not.toBeInTheDocument();
  });

  it('admins see the administration navigation', async () => {
    boot(['player', 'editor', 'admin']);
    expect(await screen.findByText('QUEUE PAGE')).toBeInTheDocument();
    expect(screen.getByRole('navigation', { name: 'Administration' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Game servers/ })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Engine health/ })).toBeInTheDocument();
  });

  it('a role set with only admin still counts as staff', async () => {
    boot(['admin']);
    expect(await screen.findByText('QUEUE PAGE')).toBeInTheDocument();
  });

  it('an expired session (refresh rejected) returns to sign-in', async () => {
    const { fetchImpl } = makeFetch((c) => {
      if (c.path === '/v1/auth/refresh')
        return jsonResponse(401, { code: 'unauthorized', message: 'revoked' });
      return jsonResponse(401, { code: 'unauthorized', message: 'expired' });
    });
    const session = new Session(memoryStorage());
    session.setTokens({ access_token: 'old', access_expires_at: 1, refresh_token: 'rt' });
    render(<App client={new ApiClient({ session, fetchImpl })} />);
    expect(await screen.findByRole('button', { name: 'Login with Steam' })).toBeInTheDocument();
  });
});

describe('admin-only pages', () => {
  it('editors are told the admin role is required and never call admin-only APIs', async () => {
    const { calls } = renderSignedIn(<StoragePage />, {
      roles: ['player', 'editor'],
      handler: () => undefined,
    });
    expect(await screen.findByRole('heading', { name: 'Admin role required' })).toBeInTheDocument();
    expect(calls.some((c) => c.path === '/v1/admin/storage')).toBe(false);
  });

  it('engine health is gated and never calls the telemetry stats endpoint for editors', async () => {
    const { calls } = renderSignedIn(<TelemetryPage />, {
      roles: ['player', 'editor'],
      handler: () => undefined,
    });
    expect(await screen.findByRole('heading', { name: 'Admin role required' })).toBeInTheDocument();
    expect(calls.some((c) => c.path.startsWith('/v1/admin/stats'))).toBe(false);
  });

  it('users & roles is gated the same way', async () => {
    const { calls } = renderSignedIn(<UsersPage />, {
      roles: ['editor'],
      handler: () => undefined,
    });
    expect(await screen.findByRole('heading', { name: 'Admin role required' })).toBeInTheDocument();
    expect(calls.some((c) => c.path === '/v1/admin/users')).toBe(false);
  });
});

import { describe, expect, it, vi } from 'vitest';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ApiProvider } from '../../api/ApiContext';
import { ApiClient } from '../../api/client';
import { Session } from '../../api/session';
import { ToastProvider } from '../../components/Toasts';
import { jsonResponse, makeFetch, memoryStorage, meFor } from '../../test/harness';
import { AuthProvider } from '../AuthProvider';
import { SignInPage } from '../SignInPage';

describe('sign-in (device flow)', () => {
  it('shows the user code, opens the verification URL, polls and signs in', async () => {
    const user = userEvent.setup();
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    let polls = 0;
    const { fetchImpl, calls } = makeFetch((c) => {
      if (c.path === '/v1/auth/device') {
        return jsonResponse(200, {
          device_code: 'dc_1',
          user_code: 'WXYZ-1234',
          verification_url: 'https://api.example.test/auth/steam/start?user_code=WXYZ-1234',
          expires_in_s: 60,
          poll_interval_s: 1,
        });
      }
      if (c.path === '/v1/auth/device/token') {
        polls += 1;
        return jsonResponse(
          200,
          polls < 2
            ? { status: 'pending' }
            : {
                status: 'complete',
                tokens: {
                  access_token: 'AT',
                  access_expires_at: Date.now() + 900_000,
                  refresh_token: 'RT',
                },
              },
        );
      }
      if (c.path === '/v1/me') return jsonResponse(200, meFor(['editor']));
      return undefined;
    });
    const session = new Session(memoryStorage());
    const client = new ApiClient({ session, fetchImpl });
    render(
      <ApiProvider client={client}>
        <QueryClientProvider client={new QueryClient()}>
          <MemoryRouter initialEntries={['/signin']}>
            <ToastProvider>
              <AuthProvider>
                <Routes>
                  <Route path="/signin" element={<SignInPage />} />
                  <Route path="/" element={<p>SIGNED IN HOME</p>} />
                </Routes>
              </AuthProvider>
            </ToastProvider>
          </MemoryRouter>
        </QueryClientProvider>
      </ApiProvider>,
    );

    await user.click(await screen.findByRole('button', { name: 'Sign in with Steam' }));
    expect(await screen.findByText('WXYZ-1234')).toBeInTheDocument();
    expect(open).toHaveBeenCalledWith(
      'https://api.example.test/auth/steam/start?user_code=WXYZ-1234',
      '_blank',
      'noopener,noreferrer',
    );
    expect(screen.getByRole('link', { name: /Open sign-in page/ })).toHaveAttribute(
      'rel',
      'noopener noreferrer',
    );

    expect(await screen.findByText('SIGNED IN HOME', {}, { timeout: 6000 })).toBeInTheDocument();
    expect(polls).toBe(2);
    expect(session.accessToken).toBe('AT');
    expect(session.refreshToken).toBe('RT');
    // poll requests are public and carry only the device code
    const poll = calls.find((c) => c.path === '/v1/auth/device/token');
    expect(poll?.auth).toBeNull();
    expect(poll?.body).toEqual({ device_code: 'dc_1' });
    open.mockRestore();
  }, 15_000);

  it('shows a retry when the browser sign-in is denied', async () => {
    const user = userEvent.setup();
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    const { fetchImpl } = makeFetch((c) =>
      c.path === '/v1/auth/device'
        ? jsonResponse(200, {
            device_code: 'd',
            user_code: 'AAAA-1111',
            verification_url: 'javascript:alert(1)',
            expires_in_s: 60,
            poll_interval_s: 1,
          })
        : c.path === '/v1/auth/device/token'
          ? jsonResponse(200, { status: 'denied' })
          : undefined,
    );
    const client = new ApiClient({ session: new Session(memoryStorage()), fetchImpl });
    render(
      <ApiProvider client={client}>
        <QueryClientProvider client={new QueryClient()}>
          <MemoryRouter>
            <ToastProvider>
              <AuthProvider>
                <SignInPage />
              </AuthProvider>
            </ToastProvider>
          </MemoryRouter>
        </QueryClientProvider>
      </ApiProvider>,
    );
    await user.click(await screen.findByRole('button', { name: 'Sign in with Steam' }));
    expect(
      await screen.findByText(/denied in the browser/, {}, { timeout: 5000 }),
    ).toBeInTheDocument();
    // a hostile verification_url is never opened
    expect(open).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Try again' })).toBeInTheDocument();
    });
  }, 15_000);
});

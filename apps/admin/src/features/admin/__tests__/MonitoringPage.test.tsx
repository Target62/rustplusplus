import axe from 'axe-core';
import { describe, expect, it, vi } from 'vitest';
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { daysLeft, MonitoringPage } from '../MonitoringPage';

const DAY = 86_400_000;
const TOKEN =
  'csl_mon_0192000000007000800000000000040e.FIXTURExONLYxNOTxAxREALxSECRETxxxxxxxxxxxxx';
const now = Date.now();

function cred(over: Record<string, unknown>) {
  return {
    id: '01920000-0000-7000-8000-00000000040e',
    name: 'poller',
    status: 'active',
    created_at: now - 5 * DAY,
    created_by: '01920000-0000-7000-8000-00000000005e',
    created_by_name: 'Ops Admin',
    expires_at: now + 60 * DAY,
    ...over,
  };
}

const LIST = [
  cred({ id: 'a1', name: 'fresh', last_used_at: now - 2 * 60_000, last_used_ip: '2001:db8::7' }),
  cred({ id: 'a2', name: 'soon', expires_at: now + 3 * DAY }),
  cred({ id: 'a3', name: 'ontime', expires_at: now + 14 * DAY }),
  cred({ id: 'e1', name: 'gone', status: 'expired', expires_at: now - DAY }),
  cred({ id: 'r1', name: 'killed', status: 'revoked', created_by: null, created_by_name: null }),
  cred({ id: 'u1', name: 'weird', status: 'from-the-future' }),
];

type Role = 'player' | 'editor' | 'admin';

function render(
  h: (c: Call) => Response | undefined = () => undefined,
  roles: Role[] = ['player', 'editor', 'admin'],
  list: unknown[] = LIST,
) {
  return renderSignedIn(<MonitoringPage />, {
    roles,
    handler: (c) => {
      const r = h(c);
      if (r) return r;
      if (c.path === '/v1/admin/monitoring-credentials' && c.method === 'GET') {
        return jsonResponse(200, list);
      }
      return undefined;
    },
  });
}

const listGets = (calls: Call[]) =>
  calls.filter((c) => c.method === 'GET' && c.path.includes('monitoring-credentials')).length;

async function openCreate(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole('button', { name: 'Create credential' }));
  const dlg = await screen.findByRole('dialog');
  await user.type(within(dlg).getByLabelText('Name'), 'my poller');
  return dlg;
}

describe('daysLeft', () => {
  it('rounds up and is null when expired', () => {
    expect(daysLeft(1000 + DAY, 1000)).toBe(1);
    expect(daysLeft(1000 + DAY + 1, 1000)).toBe(2);
    expect(daysLeft(1000, 1000)).toBeNull();
  });
});

describe('MonitoringPage: list', () => {
  it('renders every status, creator, expiry warning and last use', async () => {
    render();
    await screen.findByText('fresh');
    const rowOf = (n: string) => screen.getByText(n).closest('tr')!;
    expect(within(rowOf('fresh')).getByText('Active')).toBeInTheDocument();
    expect(within(rowOf('fresh')).getByText('by Ops Admin')).toBeInTheDocument();
    expect(within(rowOf('fresh')).getByText('2m ago')).toBeInTheDocument();
    expect(within(rowOf('fresh')).getByText('2001:db8::7')).toBeInTheDocument();
    expect(within(rowOf('fresh')).getByText('in 60 days')).toBeInTheDocument();
    expect(within(rowOf('fresh')).queryByRole('status')).toBeNull();
    expect(within(rowOf('soon')).getByRole('status')).toHaveTextContent('in 3 days: rotate soon');
    expect(within(rowOf('soon')).getByText('Never')).toBeInTheDocument();
    // 14 days is not "< 14".
    expect(within(rowOf('ontime')).queryByRole('status')).toBeNull();
    expect(within(rowOf('gone')).getByText('Expired')).toBeInTheDocument();
    expect(within(rowOf('killed')).getByText('Revoked')).toBeInTheDocument();
    expect(within(rowOf('killed')).getByText('by a deleted account')).toBeInTheDocument();
    expect(within(rowOf('weird')).getByText('Unknown')).toBeInTheDocument();
    // Revoke only on active rows.
    expect(within(rowOf('gone')).queryByRole('button')).toBeNull();
    expect(within(rowOf('killed')).queryByRole('button')).toBeNull();
    expect(within(rowOf('weird')).queryByRole('button')).toBeNull();
    expect(within(rowOf('fresh')).getByRole('button', { name: 'Revoke fresh' })).toBeEnabled();
    expect(screen.getByText(/aggregate data, no personal data/)).toBeInTheDocument();
  });

  it('shows the empty state', async () => {
    render(() => undefined, undefined, []);
    expect(await screen.findByText('No monitoring credentials')).toBeInTheDocument();
  });

  it('is gated to admins: editors see the admin-required block and no request is made', async () => {
    const { calls } = render(() => undefined, ['player', 'editor']);
    expect(await screen.findByText('Admin role required')).toBeInTheDocument();
    expect(calls.some((c) => c.path.includes('monitoring-credentials'))).toBe(false);
  });

  it('list and create dialog have no axe violations', async () => {
    const user = userEvent.setup();
    const { container } = render();
    await screen.findByText('fresh');
    // jsdom has no layout: colour contrast is covered by `pnpm a11y` in a real browser.
    const opts = { rules: { 'color-contrast': { enabled: false } } };
    expect((await axe.run(container, opts)).violations).toEqual([]);
    await user.click(screen.getByRole('button', { name: 'Create credential' }));
    const dlg = await screen.findByRole('dialog');
    expect((await axe.run(dlg, opts)).violations).toEqual([]);
  });
});

describe('MonitoringPage: create', () => {
  it('omits the default lifetime, shows the token once, then it is gone', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const { calls, qc } = render((c) =>
      c.method === 'POST'
        ? jsonResponse(201, { credential: cred({ id: 'n1', name: 'my poller' }), token: TOKEN })
        : undefined,
    );
    const dlg = await openCreate(user);
    expect(within(dlg).getByLabelText('Lifetime (days)')).toHaveValue(90);
    await user.click(within(dlg).getByRole('button', { name: 'Create' }));

    const tokenDlg = await screen.findByRole('dialog', { name: /my poller/ });
    expect(within(tokenDlg).getByLabelText(/^Token/)).toHaveValue(TOKEN);
    expect(tokenDlg).toHaveTextContent(
      "Store it in your secret store now; it can't be shown again.",
    );
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({ name: 'my poller' });

    await user.click(within(tokenDlg).getByRole('button', { name: 'Copy token' }));
    expect(writeText).toHaveBeenCalledWith(TOKEN);

    // The list reloaded after create.
    await waitFor(() => {
      expect(listGets(calls)).toBe(2);
    });
    // Not held in the query or mutation cache, nor in web storage.
    const cached = JSON.stringify([
      ...qc
        .getQueryCache()
        .getAll()
        .map((q) => q.state.data),
      ...qc
        .getMutationCache()
        .getAll()
        .map((m) => m.state),
    ]);
    expect(cached).not.toContain('csl_mon_');
    expect(
      JSON.stringify(Object.keys(sessionStorage).map((k) => sessionStorage.getItem(k))),
    ).not.toContain('csl_mon_');
    expect(
      JSON.stringify(Object.keys(localStorage).map((k) => localStorage.getItem(k))),
    ).not.toContain('csl_mon_');

    // Cannot be dismissed until acknowledged; closing removes it from the DOM entirely.
    expect(within(tokenDlg).getByRole('button', { name: 'Done' })).toBeDisabled();
    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    await user.click(within(tokenDlg).getByRole('checkbox'));
    await user.click(within(tokenDlg).getByRole('button', { name: 'Done' }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.body.innerHTML).not.toContain('csl_mon_0192');
    expect(document.body.innerHTML).not.toContain('FIXTURExONLY');
  });

  it('sends expires_in_days when changed and rejects out-of-range values locally', async () => {
    const user = userEvent.setup();
    const { calls } = render((c) =>
      c.method === 'POST' ? jsonResponse(201, { credential: cred({}), token: TOKEN }) : undefined,
    );
    const dlg = await openCreate(user);
    const days = within(dlg).getByLabelText('Lifetime (days)');
    await user.clear(days);
    await user.type(days, '91');
    expect(within(dlg).getByText(/from 1 to 90 days/)).toBeInTheDocument();
    expect(within(dlg).getByRole('button', { name: 'Create' })).toBeDisabled();
    await user.clear(days);
    await user.type(days, '30');
    await user.click(within(dlg).getByRole('button', { name: 'Create' }));
    await screen.findByLabelText(/^Token/);
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({
      name: 'my poller',
      expires_in_days: 30,
    });
  });

  it('rejects a name over 64 characters locally', async () => {
    const user = userEvent.setup();
    render();
    await user.click(await screen.findByRole('button', { name: 'Create credential' }));
    const dlg = await screen.findByRole('dialog');
    await user.click(within(dlg).getByLabelText('Name'));
    await user.paste('x'.repeat(65));
    expect(within(dlg).getByText(/at most 64 characters/)).toBeInTheDocument();
    expect(within(dlg).getByRole('button', { name: 'Create' })).toBeDisabled();
  });

  it('403 reauth_required offers a fresh sign-in', async () => {
    const user = userEvent.setup();
    const { calls } = render((c) => {
      if (c.method === 'POST' && c.path.includes('monitoring-credentials')) {
        return jsonResponse(403, { code: 'reauth_required', message: 'recent login needed' });
      }
      if (c.path === '/v1/auth/logout') return jsonResponse(204, null);
      return undefined;
    });
    const dlg = await openCreate(user);
    await user.click(within(dlg).getByRole('button', { name: 'Create' }));
    expect(await within(dlg).findByText(/needs a recent sign-in/)).toBeInTheDocument();
    await user.click(within(dlg).getByRole('button', { name: 'Sign in again' }));
    await waitFor(() => {
      expect(calls.some((c) => c.path === '/v1/auth/logout')).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('location')).toHaveTextContent('/signin');
    });
  });

  it('409 says to revoke one first', async () => {
    const user = userEvent.setup();
    render((c) =>
      c.method === 'POST'
        ? jsonResponse(409, { code: 'conflict', message: 'too many active' })
        : undefined,
    );
    const dlg = await openCreate(user);
    await user.click(within(dlg).getByRole('button', { name: 'Create' }));
    expect(
      await within(dlg).findByText('5 active credentials: revoke one first.'),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText(/^Token/)).toBeNull();
  });

  it('400 validation_failed shows the message at the named field', async () => {
    const user = userEvent.setup();
    render((c) =>
      c.method === 'POST'
        ? jsonResponse(400, {
            code: 'validation_failed',
            message: 'name must not contain control characters',
            field: 'name',
          })
        : undefined,
    );
    const dlg = await openCreate(user);
    await user.click(within(dlg).getByRole('button', { name: 'Create' }));
    const msg = await within(dlg).findByText('name must not contain control characters');
    const input = within(dlg).getByLabelText('Name');
    expect(input).toHaveAccessibleDescription(msg.textContent);
    expect(input).toBeInvalid();
  });
});

describe('MonitoringPage: revoke', () => {
  it('asks first (Cancel does nothing), then revokes without step-up and reloads', async () => {
    const user = userEvent.setup();
    const { calls } = render((c) => (c.method === 'DELETE' ? jsonResponse(204, null) : undefined));
    await screen.findByText('fresh');
    await user.click(screen.getByRole('button', { name: 'Revoke fresh' }));
    let dlg = await screen.findByRole('dialog', { name: /Revoke “fresh”/ });
    expect(dlg).toHaveTextContent('immediately');
    await user.click(within(dlg).getByRole('button', { name: 'Cancel' }));
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);

    await user.click(screen.getByRole('button', { name: 'Revoke fresh' }));
    dlg = await screen.findByRole('dialog');
    await user.click(within(dlg).getByRole('button', { name: 'Revoke' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(calls.find((c) => c.method === 'DELETE')?.path).toBe(
      '/v1/admin/monitoring-credentials/a1',
    );
    await waitFor(() => {
      expect(listGets(calls)).toBe(2);
    });
  });

  it('shows a revoke failure in the dialog', async () => {
    const user = userEvent.setup();
    render((c) =>
      c.method === 'DELETE'
        ? jsonResponse(404, { code: 'not_found', message: 'credential not found' })
        : undefined,
    );
    await user.click(await screen.findByRole('button', { name: 'Revoke fresh' }));
    const dlg = await screen.findByRole('dialog');
    await user.click(within(dlg).getByRole('button', { name: 'Revoke' }));
    expect(await within(dlg).findByRole('alert')).toHaveTextContent('credential not found');
  });
});

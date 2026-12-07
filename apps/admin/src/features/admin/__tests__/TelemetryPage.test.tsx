import { describe, expect, it } from 'vitest';
import { screen, waitFor, within } from '@testing-library/react';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { TelemetryPage } from '../TelemetryPage';

const base = {
  received: 0,
  accepted: 0,
  ignored_clock: 0,
  ignored_stale: 0,
  ignored_late: 0,
  ignored_duplicate: 0,
  ignored_outside_match: 0,
  pending: 0,
};
const s0 = {
  server_id: '01920000-0000-7000-8000-0000000005e1',
  name: 'EU-1',
  region: 'eu',
  active: true,
  created_at: 1,
};
const s1 = {
  server_id: '01920000-0000-7000-8000-0000000005e2',
  name: 'NA-1',
  region: 'na',
  active: true,
  created_at: 1,
};
const serversJson = [s0, s1];

const STATS = {
  max_event_age_ms: 600000,
  totals: {
    ...base,
    received: 150,
    accepted: 140,
    ignored_stale: 5,
    ignored_clock: 2,
    pending: 4,
  },
  servers: [
    { server_id: s0.server_id, ...base, received: 100, accepted: 100, pending: 1 },
    {
      server_id: s1.server_id,
      ...base,
      received: 50,
      accepted: 40,
      ignored_stale: 5,
      ignored_clock: 2,
      pending: 3,
    },
  ],
};

function render(h: (c: Call) => Response | undefined) {
  return renderSignedIn(<TelemetryPage />, {
    roles: ['player', 'editor', 'admin'],
    handler: (c) => {
      if (c.path === '/v1/admin/servers') return jsonResponse(200, serversJson);
      return h(c);
    },
  });
}

describe('TelemetryPage (F-57)', () => {
  it('shows per-server counters, totals, ignored_stale/ignored_clock and max_event_age_ms', async () => {
    render((c) => (c.path === '/v1/admin/stats/telemetry' ? jsonResponse(200, STATS) : undefined));
    const table = await screen.findByRole('table', {
      name: 'Highlight engine counters per game server',
    });
    expect(
      within(table).getByRole('columnheader', { name: 'Ignored (stale)' }),
    ).toBeInTheDocument();
    expect(
      within(table).getByRole('columnheader', { name: 'Ignored (clock)' }),
    ).toBeInTheDocument();
    const rows = within(table).getAllByRole('row');
    // header + 2 servers + total
    expect(rows).toHaveLength(4);
    const second = rows[2];
    expect(second).toBeDefined();
    if (!second) return;
    // names come from the (separately fetched) server list
    await waitFor(() => {
      expect(within(second).getByRole('rowheader')).toHaveTextContent(s1.name);
    });
    const cells = within(second).getAllByRole('cell');
    // received, accepted, stale, clock, late, duplicate, no-match, pending
    expect(cells.map((x) => x.textContent)).toEqual(['50', '40', '5', '2', '0', '0', '0', '3']);
    expect(cells[2]).toHaveClass('engine-flag');
    const total = rows[3];
    if (!total) return;
    expect(within(total).getByRole('rowheader')).toHaveTextContent('Total');
    expect(within(total).getAllByRole('cell')[0]).toHaveTextContent('150');
    expect(screen.getByText(/dropped as stale/)).toHaveTextContent('600,000');
    expect(screen.getByText(/Telemetry is being dropped/)).toBeInTheDocument();
  });

  it('no warning when nothing was dropped', async () => {
    render((c) =>
      c.path === '/v1/admin/stats/telemetry'
        ? jsonResponse(200, { ...STATS, totals: { ...base, received: 1 }, servers: [] })
        : undefined,
    );
    await screen.findByRole('table');
    expect(screen.queryByText(/Telemetry is being dropped/)).toBeNull();
    expect(screen.getByText(/No game server has sent telemetry/)).toBeInTheDocument();
  });

  const at = (extra: object) => (c: Call) =>
    c.path === '/v1/admin/stats/telemetry' ? jsonResponse(200, { ...STATS, ...extra }) : undefined;

  it('older server: no expired-matches text and no state section', async () => {
    render(at({}));
    await screen.findByRole('table');
    expect(screen.queryByText(/Expired matches/i)).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Engine state' })).toBeNull();
  });

  it('expired_matches > 0 shows the warning with the plain-words explanation', async () => {
    render(at({ expired_matches: 3 }));
    expect(await screen.findByText(/3 expired matches/)).toBeInTheDocument();
    expect(screen.getByText(/closed after 6 hours without events/)).toBeInTheDocument();
    expect(screen.getByText(/plugin\s+stopped sending before the match ended/)).toBeInTheDocument();
  });

  it('expired_matches = 0 is shown calmly, without a warning', async () => {
    render(at({ expired_matches: 0 }));
    expect(await screen.findByText(/Expired matches: 0/)).toBeInTheDocument();
    expect(screen.queryByText(/expired match/)).toBeNull();
  });

  it('renders the engine state summary', async () => {
    render(
      at({
        state: {
          servers: 2,
          matches: 7,
          ended_matches: 1,
          scrims: 0,
          players: 40,
          pending: 3,
          buffered: 12,
          dedupe_ids: 99,
          bound_match_ids: 5,
          floors: 2,
        },
      }),
    );
    const h = await screen.findByRole('heading', { name: 'Engine state' });
    const sec = h.closest('section');
    expect(sec).not.toBeNull();
    if (!sec) return;
    expect(within(sec).getByText('Dedupe ids').nextElementSibling).toHaveTextContent('99');
    expect(within(sec).getByText('Players').nextElementSibling).toHaveTextContent('40');
  });

  it('404 not_found (no engine attached) is a normal state, not an error', async () => {
    render((c) =>
      c.path === '/v1/admin/stats/telemetry'
        ? jsonResponse(404, { code: 'not_found', message: 'no highlight engine attached' })
        : undefined,
    );
    expect(await screen.findByText('Highlight engine not attached')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('other failures stay errors', async () => {
    render((c) =>
      c.path === '/v1/admin/stats/telemetry'
        ? jsonResponse(500, { code: 'internal', message: 'boom' })
        : undefined,
    );
    expect(await screen.findByRole('alert')).toBeInTheDocument();
    expect(screen.queryByText('Highlight engine not attached')).toBeNull();
  });

  it('a contract mismatch is surfaced as a decode error', async () => {
    render((c) =>
      c.path === '/v1/admin/stats/telemetry'
        ? jsonResponse(200, { totals: base, servers: [] })
        : undefined,
    );
    expect(await screen.findByRole('alert')).toHaveTextContent(/unexpected response/);
  });
});

import { describe, expect, it } from 'vitest';
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { AdminClipItem } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import matches from '../../../api/__fixtures__/admin/page_matches.json';
import tournaments from '../../../api/__fixtures__/admin/page_tournaments.json';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { QueuePage } from '../QueuePage';

function item(n: number, title: string): AdminClipItem {
  const base = structuredClone(itemJson) as AdminClipItem;
  base.clip.id = `01920000-0000-7000-8000-0000000000c${n}`;
  if (base.clip.highlight) base.clip.highlight.title = title;
  return base;
}

const ITEMS = [item(1, 'First clip'), item(2, 'Second clip')];

function handler(extra?: (c: Call) => Response | undefined) {
  return (c: Call) => {
    const e = extra?.(c);
    if (e) return e;
    if (c.path === '/v1/admin/highlights')
      return jsonResponse(200, { items: ITEMS, next_cursor: null });
    if (c.path === '/v1/admin/tournaments') return jsonResponse(200, tournaments);
    if (c.path === '/v1/admin/matches') return jsonResponse(200, matches);
    const m = /^\/v1\/admin\/clips\/([^/]+)\/review$/.exec(c.path);
    if (m && c.method === 'POST') {
      const found = ITEMS.find((i) => i.clip.id === m[1]);
      const body = c.body as { status: AdminClipItem['review_status'] };
      return jsonResponse(200, { ...found, review_status: body.status });
    }
    return undefined;
  };
}

const lastQueueCall = (calls: Call[]) =>
  [...calls].reverse().find((c) => c.path === '/v1/admin/highlights');

describe('QueuePage: filters <-> URL', () => {
  it('reads filters from the URL and sends them to the API', async () => {
    const { calls } = renderSignedIn(<QueuePage />, {
      roles: ['player', 'editor'],
      handler: handler(),
      route: '/?status=pending&min_score=70&kind=clutch&sort=score&team=Alpha',
    });
    await screen.findByText('First clip');
    const q = lastQueueCall(calls)?.query;
    expect(q?.get('status')).toBe('pending');
    expect(q?.get('min_score')).toBe('70');
    expect(q?.get('kind')).toBe('clutch');
    expect(q?.get('sort')).toBe('score');
    expect(q?.get('team')).toBe('Alpha');
    // reflected in the controls
    expect(screen.getByRole('button', { name: 'Pending' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByLabelText('Min score')).toHaveValue(70);
    expect(screen.getByLabelText('Kind')).toHaveValue('clutch');
    expect(screen.getByLabelText('Sort')).toHaveValue('score');
  });

  it('sends the date range to the backend as created_from / created_to (no client filtering)', async () => {
    const { calls } = renderSignedIn(<QueuePage />, {
      roles: ['player', 'editor'],
      handler: handler(),
      route: '/?from=2026-12-02&to=2026-12-03',
    });
    // both items are shown even though their created_at is outside that range: the server filters
    await screen.findByText('First clip');
    expect(screen.getByText('Second clip')).toBeInTheDocument();
    const q = lastQueueCall(calls)?.query;
    expect(q?.get('created_from')).toBe(String(Date.parse('2026-12-02T00:00:00Z')));
    expect(q?.get('created_to')).toBe(String(Date.parse('2026-12-04T00:00:00Z')));
    expect(q?.has('from')).toBe(false);
  });

  it('sends sha256_verification from the URL and from the File hash select', async () => {
    const user = userEvent.setup();
    const { calls } = renderSignedIn(<QueuePage />, {
      roles: ['player', 'editor'],
      handler: handler(),
      route: '/?integrity=error',
    });
    await screen.findByText('First clip');
    expect(lastQueueCall(calls)?.query.get('sha256_verification')).toBe('error');
    expect(screen.getByLabelText('File hash')).toHaveValue('error');
    await user.selectOptions(screen.getByLabelText('File hash'), 'verified');
    await waitFor(() => {
      expect(lastQueueCall(calls)?.query.get('sha256_verification')).toBe('verified');
    });
    expect(screen.getByTestId('location')).toHaveTextContent('integrity=verified');
    await user.selectOptions(screen.getByLabelText('File hash'), '');
    await waitFor(() => {
      expect(lastQueueCall(calls)?.query.has('sha256_verification')).toBe(false);
    });
  });

  it('changing controls updates the URL (and refetches)', async () => {
    const user = userEvent.setup();
    const { calls } = renderSignedIn(<QueuePage />, {
      roles: ['player', 'editor'],
      handler: handler(),
    });
    await screen.findByText('First clip');
    await user.click(screen.getByRole('button', { name: 'Approved' }));
    await waitFor(() => {
      expect(screen.getByTestId('location')).toHaveTextContent('/?status=approved');
    });
    await user.selectOptions(screen.getByLabelText('Kind'), 'headshot');
    await user.selectOptions(screen.getByLabelText('Sort'), 'score');
    await user.click(screen.getByRole('button', { name: 'Grid view' }));
    await waitFor(() => {
      const loc = screen.getByTestId('location').textContent;
      expect(loc).toContain('status=approved');
      expect(loc).toContain('kind=headshot');
      expect(loc).toContain('sort=score');
      expect(loc).toContain('view=grid');
    });
    await waitFor(() => {
      expect(lastQueueCall(calls)?.query.get('kind')).toBe('headshot');
    });
  });

  it('debounces text filters into the URL, and Clear resets them', async () => {
    const user = userEvent.setup();
    renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler(), route: '/?team=Old' });
    await screen.findByText('First clip');
    const team = screen.getByLabelText('Clan');
    expect(team).toHaveValue('Old');
    await user.clear(team);
    await user.type(team, 'Bravo');
    expect(screen.getByTestId('location')).toHaveTextContent('/?team=Old'); // not yet committed
    await waitFor(() => {
      expect(screen.getByTestId('location')).toHaveTextContent('/?team=Bravo');
    });
    await user.click(screen.getByRole('button', { name: /Clear/ }));
    await waitFor(() => {
      expect(screen.getByTestId('location')).toHaveTextContent(/^\/$/);
    });
    expect(screen.getByLabelText('Clan')).toHaveValue('');
  });

  it('shows an empty state with a clear action when filters match nothing', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      route: '/?min_score=99',
      handler: handler((c) =>
        c.path === '/v1/admin/highlights'
          ? jsonResponse(200, { items: [], next_cursor: null })
          : undefined,
      ),
    });
    expect(await screen.findByText('No clips match these filters')).toBeInTheDocument();
  });

  it('shows an error state with retry when the API fails', async () => {
    const user = userEvent.setup();
    let fail = true;
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: handler((c) =>
        c.path === '/v1/admin/highlights' && fail
          ? jsonResponse(500, { code: 'internal', message: 'boom' })
          : undefined,
      ),
    });
    expect(await screen.findByText('Could not load the highlight queue')).toBeInTheDocument();
    fail = false;
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText('First clip')).toBeInTheDocument();
  });
});

describe('QueuePage: keyboard review shortcuts', () => {
  it('j/k move the selection; a/r/e review the active clip', async () => {
    const user = userEvent.setup();
    const { calls } = renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler() });
    await screen.findByText('First clip');
    const rows = () => screen.getAllByRole('row').slice(1);
    expect(rows()[0]).toHaveAttribute('aria-current', 'true');

    await user.keyboard('a');
    await waitFor(() => {
      const c = calls.find((x) => x.path.endsWith('c1/review'));
      expect(c?.body).toMatchObject({ status: 'approved' });
    });

    await user.keyboard('j');
    expect(rows()[1]).toHaveAttribute('aria-current', 'true');
    await user.keyboard('r');
    await waitFor(() => {
      const c = calls.find((x) => x.path.endsWith('c2/review'));
      expect(c?.body).toMatchObject({ status: 'rejected' });
    });

    await user.keyboard('k');
    expect(rows()[0]).toHaveAttribute('aria-current', 'true');
    await user.keyboard('e');
    await waitFor(() => {
      const all = calls.filter((x) => x.path.endsWith('c1/review'));
      expect(all.at(-1)?.body).toMatchObject({ status: 'needs_edit' });
    });
    // the table reflects the new status from the server response
    await waitFor(() => {
      expect(within(rows()[0] as HTMLElement).getByText('Needs edit')).toBeInTheDocument();
    });
  });

  it('does not clamp past the ends of the list', async () => {
    const user = userEvent.setup();
    renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler() });
    await screen.findByText('First clip');
    await user.keyboard('jjjj');
    expect(screen.getAllByRole('row')[2]).toHaveAttribute('aria-current', 'true');
    await user.keyboard('kkkk');
    expect(screen.getAllByRole('row')[1]).toHaveAttribute('aria-current', 'true');
  });

  it('ignores shortcuts while typing in a field or when a dialog is open', async () => {
    const user = userEvent.setup();
    const { calls } = renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler() });
    await screen.findByText('First clip');
    await user.click(screen.getByLabelText('Clan'));
    await user.keyboard('arj');
    expect(calls.some((c) => c.path.endsWith('/review'))).toBe(false);
    expect(screen.getByLabelText('Clan')).toHaveValue('arj');

    await user.click(document.body);
    await user.keyboard('?');
    expect(await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })).toBeInTheDocument();
    await user.keyboard('a');
    expect(calls.some((c) => c.path.endsWith('/review'))).toBe(false);
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });

  it('reports review failures without changing the row', async () => {
    const user = userEvent.setup();
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: handler((c) =>
        c.path.endsWith('/review')
          ? jsonResponse(403, { code: 'forbidden', message: 'no' })
          : undefined,
      ),
    });
    await screen.findByText('First clip');
    await user.keyboard('a');
    expect(await screen.findByText(/do not have permission/)).toBeInTheDocument();
    expect(screen.getAllByText('Pending').length).toBeGreaterThan(0);
  });
});

describe('QueuePage: CSL brand', () => {
  it('shows the format banner only when the queue is scoped to one match', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: handler(),
      route: '/?match=01920000-0000-7000-8000-000000000a7c',
    });
    await screen.findByText('First clip');
    // the fixture clips are a 2v2 EU match: banner text comes from the data, art is decorative
    expect(screen.getByText('2v2 Duos')).toBeInTheDocument();
    expect(screen.getByText('EU hub')).toBeInTheDocument();
    const banner = document.querySelector('.format-banner img');
    expect(banner).toHaveAttribute('src', `${import.meta.env.BASE_URL}brand/banner-2v2-duos.webp`);
    expect(banner).toHaveAttribute('loading', 'lazy');
    expect(banner).toHaveAttribute('alt', '');
  });

  it('has no format banner for an unscoped queue', async () => {
    renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler() });
    await screen.findByText('First clip');
    expect(document.querySelector('.format-banner')).toBeNull();
  });

  it('marks top clips with the crown, not with a ladder tier', async () => {
    renderSignedIn(<QueuePage />, { roles: ['editor'], handler: handler() });
    await screen.findByText('First clip');
    // fixture score is 95 (telemetry): top score band -> crown marker
    expect(screen.getAllByRole('img', { name: 'Top clip' })).toHaveLength(2);
    expect(document.querySelector('.tier')).toBeNull();
  });

  it('uses the operator art and confident copy for an empty queue', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: handler((c) =>
        c.path === '/v1/admin/highlights'
          ? jsonResponse(200, { items: [], next_cursor: null })
          : undefined,
      ),
    });
    expect(await screen.findByText('Nothing to review. Yet.')).toBeInTheDocument();
    expect(document.querySelector('.state-art img')).toHaveAttribute(
      'src',
      `${import.meta.env.BASE_URL}brand/csl-operator.webp`,
    );
  });
});

describe('QueuePage: content-hash verification badges (F-40)', () => {
  const mixed = [
    { ...item(1, 'Verified clip'), sha256_verification: 'verified' as const },
    { ...item(2, 'Pending clip'), sha256_verification: 'pending' as const },
    item(3, 'Old backend clip'), // no field: pending
    { ...item(4, 'Errored clip'), sha256_verification: 'error' as const },
  ];
  const queue = (c: Call) =>
    c.path === '/v1/admin/highlights'
      ? jsonResponse(200, { items: mixed, next_cursor: null })
      : undefined;
  const rowOf = (title: string) => {
    const row = screen.getByText(title).closest('tr, li');
    if (!(row instanceof HTMLElement)) throw new Error(`no row for ${title}`);
    return row;
  };

  it('table: a check for verified, "unverified" for pending, absent and error', async () => {
    renderSignedIn(<QueuePage />, { roles: ['player', 'editor'], handler: handler(queue) });
    await screen.findByText('Verified clip');
    const v = rowOf('Verified clip').querySelector('.integrity');
    expect(v).toHaveClass('integrity-verified');
    expect(v).toHaveTextContent('Hash verified');
    for (const t of ['Pending clip', 'Old backend clip', 'Errored clip']) {
      expect(within(rowOf(t)).getByText('Hash unverified')).toHaveClass('integrity-unverified');
    }
  });

  it('grid shows the same badges', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['player', 'editor'],
      handler: handler(queue),
      route: '/?view=grid',
    });
    await screen.findByText('Verified clip');
    expect(rowOf('Verified clip').tagName).toBe('LI');
    expect(rowOf('Verified clip').querySelector('.integrity-verified')).not.toBeNull();
    expect(
      within(rowOf('Errored clip')).getByText('Hash unverified (check failed)'),
    ).toBeInTheDocument();
  });
});

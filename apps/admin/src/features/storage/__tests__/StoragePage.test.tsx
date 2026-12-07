import { describe, expect, it } from 'vitest';
import { screen } from '@testing-library/react';
import storageJson from '../../../api/__fixtures__/admin/storage.json';
import { formatAge, isPendingStale, SHA256_PENDING_WARN_MS } from '../../../lib/age';
import { jsonResponse, renderSignedIn } from '../../../test/harness';
import { StoragePage } from '../StoragePage';

const MIN = 60_000;

function render(extra: Record<string, unknown>) {
  return renderSignedIn(<StoragePage />, {
    roles: ['player', 'editor', 'admin'],
    handler: (c) =>
      c.path === '/v1/admin/storage' ? jsonResponse(200, { ...storageJson, ...extra }) : undefined,
  });
}

describe('age helpers', () => {
  it('warns strictly after one hour', () => {
    const now = 10_000_000_000;
    expect(SHA256_PENDING_WARN_MS).toBe(3_600_000);
    expect(isPendingStale(now - 59 * MIN, now)).toBe(false);
    expect(isPendingStale(now - 60 * MIN, now)).toBe(false);
    expect(isPendingStale(now - 60 * MIN - 1, now)).toBe(true);
    expect(isPendingStale(null, now)).toBe(false);
    expect(isPendingStale(undefined, now)).toBe(false);
  });
  it('formats ages', () => {
    expect(formatAge(-5)).toBe('0m');
    expect(formatAge(42 * MIN)).toBe('42m');
    expect(formatAge(65 * MIN)).toBe('1h 05m');
    expect(formatAge(28 * 60 * MIN)).toBe('1d 4h');
  });
});

describe('StoragePage: SHA-256 backlog', () => {
  it('older backend (fields missing): shows 0 pending, no warning', async () => {
    render({});
    const tile = (await screen.findByText('Hash checks pending')).closest('.tile');
    expect(tile).toHaveTextContent('0');
    expect(tile).toHaveTextContent('none waiting');
    expect(tile).not.toHaveClass('tile-warn');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('a recent oldest-pending is shown without the warning style', async () => {
    render({ sha256_pending: 3, sha256_oldest_pending_at: Date.now() - 12 * MIN });
    const tile = (await screen.findByText('Hash checks pending')).closest('.tile');
    expect(tile).toHaveTextContent('3');
    expect(tile).toHaveTextContent(/oldest uploaded 1[12]m ago/);
    expect(tile).not.toHaveClass('tile-warn');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('an oldest-pending more than 1 hour old gets the warning style and message', async () => {
    render({ sha256_pending: 9, sha256_oldest_pending_at: Date.now() - 95 * MIN });
    const tile = (await screen.findByText('Hash checks pending')).closest('.tile');
    expect(tile).toHaveClass('tile-warn');
    expect(tile).toHaveTextContent(/oldest uploaded 1h 3\dm ago/);
    expect(screen.getByRole('alert')).toHaveTextContent('SHA-256 verifier is falling behind');
  });
});

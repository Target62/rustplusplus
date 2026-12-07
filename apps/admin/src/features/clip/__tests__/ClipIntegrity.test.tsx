/**
 * F-40 (T2.9): SHA-256 content verification and quarantine in the console. The golden admin items
 * come from tests/integration/fixtures/contracts (synced, see fixturesSync.test.ts).
 */
import { beforeEach, describe, expect, it } from 'vitest';
import { Route, Routes } from 'react-router-dom';
import { render as rtlRender, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { resetCapabilities } from '../../../api/capabilities';
import type { AdminClipItem } from '../../../api/contracts';
import { decodeAdminClipItem } from '../../../api/decoders';
import { ApiRequestError, QUARANTINED_MESSAGE, describeError } from '../../../api/errors';
import verifiedJson from '../../../api/__fixtures__/contracts/api/admin_clip_item_verified.json';
import quarantinedJson from '../../../api/__fixtures__/contracts/api/admin_clip_item_quarantined.json';
import legacyJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { IntegrityBadge } from '../../../components/ui';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { ClipDetailPage } from '../ClipDetailPage';

const verified = decodeAdminClipItem(verifiedJson);
const quarantined = decodeAdminClipItem(quarantinedJson);
const legacy = structuredClone(legacyJson) as AdminClipItem; // older backend: no T2.9 fields

const QUARANTINE_409 = {
  code: 'conflict',
  message: 'clip is quarantined',
  reason: 'quarantined',
};

function render(item: AdminClipItem, download: (c: Call) => Response) {
  const id = item.clip.id;
  return renderSignedIn(
    <Routes>
      <Route path="/clips/:id" element={<ClipDetailPage />} />
    </Routes>,
    {
      roles: ['player', 'editor'],
      route: `/clips/${id}`,
      handler: (c) => {
        if (c.path === `/v1/admin/clips/${id}`) return jsonResponse(200, item);
        if (c.path === `/v1/admin/clips/${id}/download`) return download(c);
        if (c.path === '/v1/admin/collections') return jsonResponse(200, { items: [] });
        return undefined;
      },
    },
  );
}

const ok = () =>
  jsonResponse(200, { url: 'https://r2.example.test/v.mp4', expires_at: Date.now() + 600_000 });

beforeEach(() => {
  resetCapabilities();
});

describe('IntegrityBadge', () => {
  it('a check mark for verified, "unverified" otherwise, quarantined in danger', () => {
    const { container, rerender } = rtlRender(<IntegrityBadge state="verified" compact />);
    const badge = container.querySelector('.integrity');
    expect(badge).toHaveClass('integrity-verified');
    expect(badge?.querySelector('svg')).not.toBeNull(); // the check mark
    expect(badge).toHaveTextContent('Hash verified');

    for (const state of ['pending', 'error', 'unknown', undefined, null] as const) {
      rerender(<IntegrityBadge state={state} compact />);
      expect(container.querySelector('.integrity')).toHaveClass('integrity-unverified');
      expect(container.textContent).toBe('Hash unverified');
    }

    rerender(<IntegrityBadge state="mismatch" compact />);
    expect(container.querySelector('.integrity')).toHaveClass('integrity-quarantined');
    expect(container.textContent).toBe('Quarantined');
  });

  it('full: says why a clip is unverified', () => {
    const { container, rerender } = rtlRender(<IntegrityBadge state="pending" />);
    expect(container.textContent).toBe('Hash unverified (check pending)');
    rerender(<IntegrityBadge state="error" />);
    expect(container.textContent).toBe('Hash unverified (check failed)');
    rerender(<IntegrityBadge state="unknown" />);
    expect(container.textContent).toBe('Hash unverified (unknown state)');
  });
});

describe('clip detail: verification state (F-40)', () => {
  it('a verified clip shows the badge and its SHA-256 as verified', async () => {
    render(verified, ok);
    await screen.findByText('Integrity');
    expect(screen.getAllByText('Hash verified').length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText('SHA-256')).toBeInTheDocument();
    expect(screen.queryByText('SHA-256 (declared)')).toBeNull();
    expect(screen.queryByText(/^Quarantined/)).toBeNull();
  });

  it('an older backend (no field) reads as unverified and the hash as declared', async () => {
    render(legacy, ok);
    await screen.findByText('Integrity');
    expect(screen.getAllByText('Hash unverified (check pending)').length).toBeGreaterThan(0);
    expect(screen.getByText('SHA-256 (declared)')).toBeInTheDocument();
  });

  it('a quarantined clip: danger badge, explanation, no player and no download request', async () => {
    const user = userEvent.setup();
    const { calls } = render(quarantined, () => jsonResponse(409, QUARANTINE_409));
    const note = await screen.findByRole('note');
    expect(note).toHaveClass('notice-danger');
    expect(note.textContent).toMatch(/^Quarantined on .+: the uploaded file didn't match/);
    expect(screen.getByText('File removed')).toBeInTheDocument();
    const badges = document.querySelectorAll('.integrity-quarantined');
    expect(badges.length).toBe(2); // header + Integrity row
    const button = screen.getByRole('button', { name: /Download original/ });
    expect(button).toBeDisabled();
    // Review, assignment and collections are closed (the API refuses them too).
    expect(screen.queryByLabelText(/Note for the uploader/)).toBeNull();
    expect(screen.queryByRole('button', { name: /Approve/ })).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Assignment' })).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Add to collection' })).toBeNull();
    expect(screen.getByText(/Review, assignment and collections are closed/)).toBeInTheDocument();
    await user.keyboard('a');
    await user.keyboard('d');
    expect(await screen.findAllByText(QUARANTINED_MESSAGE)).toHaveLength(2); // a and d toasts
    expect(calls.some((c) => c.path.endsWith('/download') || c.path.endsWith('/review'))).toBe(
      false,
    );
  });

  it('a 409 quarantined download (item fetched before the verifier ran) says so clearly', async () => {
    const user = userEvent.setup();
    render(legacy, () => jsonResponse(409, QUARANTINE_409));
    // The player's presign fails first...
    expect(await screen.findByText('Video unavailable')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent(QUARANTINED_MESSAGE);
    // ...and so does an explicit download, with the same message instead of a bare "conflict".
    await user.click(screen.getByRole('button', { name: /Download original/ }));
    await waitFor(() => {
      expect(screen.getAllByText(QUARANTINED_MESSAGE).length).toBeGreaterThanOrEqual(2);
    });
  });
});

describe('describeError', () => {
  it('maps 409 reason quarantined, and only that, to the quarantine message', () => {
    const q = new ApiRequestError('http', 409, 'conflict', 'x', null, QUARANTINE_409);
    expect(q.reason).toBe('quarantined');
    expect(q.isQuarantined).toBe(true);
    expect(describeError(q)).toBe(QUARANTINED_MESSAGE);
    const plain = new ApiRequestError('http', 409, 'conflict', 'clip not uploaded', null, {
      code: 'conflict',
      message: 'clip not uploaded',
    });
    expect(plain.reason).toBeNull();
    expect(describeError(plain)).toBe('clip not uploaded');
  });
});

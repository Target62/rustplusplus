import { beforeEach, describe, expect, it } from 'vitest';
import { Route, Routes } from 'react-router-dom';
import { screen, waitFor } from '@testing-library/react';
import { resetCapabilities } from '../../../api/capabilities';
import type { AdminClipItem, ClipMetadata } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { ClipDetailPage } from '../ClipDetailPage';

const item = structuredClone(itemJson) as AdminClipItem;
item.review_status = 'approved';
item.assigned_editor = '01920000-0000-7000-8000-0000000000e1';
item.assigned_editor_name = 'Jonas Keil';
item.thumbnail_url = 'https://cdn.example.test/thumb.jpg';
const ID = item.clip.id;

function render(handler: (c: Call) => Response | undefined) {
  return renderSignedIn(
    <Routes>
      <Route path="/clips/:id" element={<ClipDetailPage />} />
    </Routes>,
    {
      roles: ['player', 'editor'],
      route: `/clips/${ID}`,
      handler: (c) => {
        if (c.path === `/v1/admin/clips/${ID}/download`) {
          return jsonResponse(200, {
            url: 'https://r2.example.test/v.mp4',
            expires_at: Date.now() + 600_000,
          });
        }
        if (c.path === '/v1/admin/collections') return jsonResponse(200, { items: [] });
        return handler(c);
      },
    },
  );
}

beforeEach(() => {
  resetCapabilities();
});

describe('clip deep link (GET /v1/admin/clips/{id})', () => {
  it('loads the admin item directly: status, assignee name and poster', async () => {
    const { calls, container } = render((c) =>
      c.path === `/v1/admin/clips/${ID}` ? jsonResponse(200, item) : undefined,
    );
    await screen.findByText('Approved');
    expect(calls.some((c) => c.path === `/v1/clips/${ID}`)).toBe(false);
    expect(screen.getByText('Jonas Keil')).toBeInTheDocument();
    expect(screen.queryByText(/predates/i)).toBeNull();
    await waitFor(() => {
      expect(container.querySelector('video')?.getAttribute('poster')).toBe(item.thumbnail_url);
    });
  });

  it('falls back to the plain clip on an older backend (unrouted 404) and says so', async () => {
    const plain: ClipMetadata = item.clip;
    const { calls } = render((c) => {
      if (c.path === `/v1/admin/clips/${ID}`) return new Response('', { status: 404 });
      if (c.path === `/v1/clips/${ID}`) return jsonResponse(200, plain);
      return undefined;
    });
    expect(await screen.findByText(/backend predates/i)).toBeInTheDocument();
    expect(calls.filter((c) => c.path === `/v1/admin/clips/${ID}`)).toHaveLength(1);
    expect(calls.some((c) => c.path === `/v1/clips/${ID}`)).toBe(true);
  });

  it('a real not_found is an error state, not a silent fallback', async () => {
    render((c) =>
      c.path === `/v1/admin/clips/${ID}`
        ? jsonResponse(404, { code: 'not_found', message: 'clip not found' })
        : undefined,
    );
    expect(await screen.findByText('Could not load this clip')).toBeInTheDocument();
  });
});

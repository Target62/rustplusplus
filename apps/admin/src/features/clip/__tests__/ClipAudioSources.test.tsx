/** SEC-201: audio track sources and the "may contain voice/mic" badge on the clip detail. */
import { describe, expect, it } from 'vitest';
import { Route, Routes } from 'react-router-dom';
import { screen, within } from '@testing-library/react';
import type { AdminClipItem, AudioTrackInfo } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn } from '../../../test/harness';
import { ClipDetailPage } from '../ClipDetailPage';

function track(index: number, role: AudioTrackInfo['role'], sources?: AudioTrackInfo['sources']) {
  const t: AudioTrackInfo = {
    index,
    role,
    codec: 'aac',
    sample_rate: 48000,
    channels: 2,
    bitrate_kbps: 160,
  };
  if (sources !== undefined) t.sources = sources;
  return t;
}

async function renderWith(tracks: AudioTrackInfo[]) {
  const item = structuredClone(itemJson) as AdminClipItem;
  item.clip.audio_tracks = tracks;
  const id = item.clip.id;
  renderSignedIn(
    <Routes>
      <Route path="/clips/:id" element={<ClipDetailPage />} />
    </Routes>,
    {
      roles: ['player', 'editor'],
      route: `/clips/${id}`,
      handler: (c) => {
        if (c.path === `/v1/admin/clips/${id}`) return jsonResponse(200, item);
        if (c.path === `/v1/admin/clips/${id}/download`)
          return jsonResponse(200, { url: 'https://r2.example.test/v.mp4', expires_at: 9e15 });
        if (c.path === '/v1/admin/collections') return jsonResponse(200, { items: [] });
        return undefined;
      },
    },
  );
  const heading = await screen.findByText('Audio tracks');
  const t = heading.parentElement?.querySelector('table');
  if (!t) throw new Error('audio table missing');
  return within(t);
}

const BADGE = 'May contain voice/mic';

describe('clip detail: audio sources (SEC-201)', () => {
  it('shows sources per track and badges voice/mic, legacy mixes and mixes with voice', async () => {
    const tbl = await renderWith([
      track(0, 'mix'), // legacy: sources absent
      track(1, 'mix', ['game']),
      track(2, 'mix', ['game', 'microphone']),
      track(3, 'game', ['game']),
      track(4, 'voice'),
      track(5, 'microphone', ['microphone']),
    ]);
    const rows = tbl.getAllByRole('row').slice(1);
    const badged = rows.map((r) => within(r).queryByText(BADGE) !== null);
    expect(badged).toEqual([true, false, true, false, true, true]);
    expect(within(rows[0] as HTMLElement).getByText('not recorded')).toBeInTheDocument();
    expect(rows[1]).toHaveTextContent('Game');
    expect(rows[2]).toHaveTextContent('Game, Microphone');
    expect(tbl.getByRole('columnheader', { name: 'Sources' })).toBeInTheDocument();
  });

  it('a game-only mix has no badge at all', async () => {
    const tbl = await renderWith([track(0, 'mix', ['game']), track(1, 'game')]);
    expect(tbl.queryByText(BADGE)).toBeNull();
  });
});

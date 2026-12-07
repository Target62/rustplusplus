/** SEC-305: the "Track labels in file" section on the clip detail (declared vs found in file). */
import { describe, expect, it } from 'vitest';
import { Route, Routes } from 'react-router-dom';
import { screen, within } from '@testing-library/react';
import type { AdminClipItem, FileAudioCheck } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn } from '../../../test/harness';
import { ClipDetailPage } from '../ClipDetailPage';

const UNDECLARED = "File has voice audio the app didn't declare";

async function renderWith(mutate: (i: AdminClipItem) => void) {
  const item = structuredClone(itemJson) as AdminClipItem;
  delete item.contains_private_audio;
  mutate(item);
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
  const heading = await screen.findByRole('heading', { name: 'Track labels in file' });
  const section = heading.closest('section');
  if (!section) throw new Error('audio check section missing');
  return within(section);
}

const check = (c: Partial<FileAudioCheck> & Pick<FileAudioCheck, 'outcome'>): FileAudioCheck => ({
  contains_private_audio: null,
  declared_understates: false,
  unrecognised_tracks: 0,
  ...c,
});

describe('clip detail: audio check (SEC-305)', () => {
  it('absent field: Not checked with the note, no warning', async () => {
    const s = await renderWith(() => undefined);
    expect(s.getByText('Not checked')).toBeInTheDocument();
    expect(
      s.getByText(
        'Uploaded before this check existed or not yet verified; an operator can recheck older clips.',
      ),
    ).toBeInTheDocument();
    expect(
      s.getByText(
        'These are the labels stored in the file. They help spot mistakes, but a modified file can carry wrong labels.',
      ),
    ).toBeInTheDocument();
    expect(s.queryByText('Found in file')).toBeNull();
    expect(s.getByText('Labels in file')).toBeInTheDocument();
    expect(s.getByText('game only')).toBeInTheDocument(); // declared
    expect(s.queryByText(UNDECLARED)).toBeNull();
  });

  it('checked and clean: game only on both sides, no warning', async () => {
    const s = await renderWith((i) => {
      i.file_audio_check = check({ outcome: 'checked', contains_private_audio: false });
    });
    expect(s.getByText('game only')).toBeInTheDocument(); // declared
    expect(s.getByText('game-only labels')).toBeInTheDocument();
    expect(s.getByText(/label in the file is recognised and game-only/)).toBeInTheDocument();
    expect(s.queryByText(UNDECLARED)).toBeNull();
  });

  it('understated: declared game only, file has voice, with the warning badge', async () => {
    const s = await renderWith((i) => {
      i.contains_private_audio = true; // effective flag: declared OR found
      i.file_audio_check = check({
        outcome: 'checked',
        contains_private_audio: true,
        declared_understates: true,
      });
    });
    expect(s.getByText('game only')).toBeInTheDocument(); // declared
    expect(s.getByText('voice or mic labels')).toBeInTheDocument();
    expect(s.getByText(UNDECLARED)).toBeInTheDocument();
  });

  it('declared voice and found voice: no understated warning', async () => {
    const s = await renderWith((i) => {
      i.contains_private_audio = true;
      i.file_audio_check = check({ outcome: 'checked', contains_private_audio: true });
    });
    expect(s.getByText('may contain voice')).toBeInTheDocument();
    expect(s.getByText('voice or mic labels')).toBeInTheDocument();
    expect(s.queryByText(UNDECLARED)).toBeNull();
  });

  it('unrecognised tracks are named', async () => {
    const s = await renderWith((i) => {
      i.contains_private_audio = true;
      i.file_audio_check = check({
        outcome: 'checked',
        contains_private_audio: true,
        declared_understates: true,
        unrecognised_tracks: 2,
      });
    });
    expect(s.getByText('unrecognised labels')).toBeInTheDocument();
    expect(
      s.getByText(/2 audio tracks have a label the recorder does not produce/),
    ).toBeInTheDocument();
  });

  it.each([
    ['beyond_scan_limit', 'track metadata too large', /larger than 16 MiB or has no stated length/],
    ['no_moov', 'no track metadata', /no top-level track metadata/],
    ['truncated', 'file cut off', /ends part-way through a section/],
    [
      'malformed',
      'invalid or unusual structure',
      /no tracks, no video track, or a repeated section/,
    ],
    ['unknown', 'unrecognised result', /does not recognise/],
  ] as const)(
    '%s: labels unreadable with a reason, no warning',
    async (outcome, reason, detail) => {
      const s = await renderWith((i) => {
        i.file_audio_check = check({ outcome });
      });
      expect(s.getByText(`labels unreadable (${reason})`)).toBeInTheDocument();
      expect(s.getByText(detail)).toBeInTheDocument();
      expect(s.queryByText(UNDECLARED)).toBeNull();
    },
  );
});

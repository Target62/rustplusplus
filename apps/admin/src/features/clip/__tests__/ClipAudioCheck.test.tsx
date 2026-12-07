/** SEC-305: the "Audio check" section on the clip detail (declared vs found in file). */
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
  const heading = await screen.findByRole('heading', { name: 'Audio check' });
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
  it('absent field: Not checked yet, no warning', async () => {
    const s = await renderWith(() => undefined);
    expect(s.getByText('Not checked yet')).toBeInTheDocument();
    expect(s.getByText('game only')).toBeInTheDocument(); // declared
    expect(s.queryByText(UNDECLARED)).toBeNull();
  });

  it('checked and clean: game only on both sides, no warning', async () => {
    const s = await renderWith((i) => {
      i.file_audio_check = check({ outcome: 'checked', contains_private_audio: false });
    });
    expect(s.getAllByText('game only')).toHaveLength(2);
    expect(s.getByText(/recognised and game-only/)).toBeInTheDocument();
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
    expect(s.getByText('voice or mic')).toBeInTheDocument();
    expect(s.getByText(UNDECLARED)).toBeInTheDocument();
  });

  it('declared voice and found voice: no understated warning', async () => {
    const s = await renderWith((i) => {
      i.contains_private_audio = true;
      i.file_audio_check = check({ outcome: 'checked', contains_private_audio: true });
    });
    expect(s.getByText('may contain voice')).toBeInTheDocument();
    expect(s.getByText('voice or mic')).toBeInTheDocument();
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
    expect(s.getByText('unrecognised tracks')).toBeInTheDocument();
    expect(
      s.getByText(/2 audio tracks have a name the recorder does not produce/),
    ).toBeInTheDocument();
  });

  it.each([
    ['beyond_scan_limit', 'not a fast-start file'],
    ['no_moov', 'no track metadata'],
    ['truncated', 'file cut off'],
    ['malformed', 'invalid file structure'],
    ['unknown', 'unrecognised result'],
  ] as const)("%s: couldn't check with a reason, no warning", async (outcome, reason) => {
    const s = await renderWith((i) => {
      i.file_audio_check = check({ outcome });
    });
    expect(s.getByText(`couldn't check (${reason})`)).toBeInTheDocument();
    expect(s.queryByText(UNDECLARED)).toBeNull();
  });
});

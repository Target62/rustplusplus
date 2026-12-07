/** SEC-305: queue indicator for clips whose file has voice audio the app did not declare. */
import { describe, expect, it } from 'vitest';
import { screen } from '@testing-library/react';
import type { AdminClipItem, FileAudioCheck } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn } from '../../../test/harness';
import { QueuePage } from '../QueuePage';

function item(title: string, check?: FileAudioCheck, effective = false): AdminClipItem {
  const base = structuredClone(itemJson) as AdminClipItem;
  delete base.contains_private_audio;
  if (base.clip.highlight) base.clip.highlight.title = title;
  if (effective) base.contains_private_audio = true;
  if (check) base.file_audio_check = check;
  return base;
}

const serve = (i: AdminClipItem) => (c: { path: string }) =>
  c.path === '/v1/admin/highlights'
    ? jsonResponse(200, { items: [i], next_cursor: null })
    : undefined;

const understated: FileAudioCheck = {
  outcome: 'checked',
  contains_private_audio: true,
  declared_understates: true,
  unrecognised_tracks: 0,
};

describe('QueuePage: file audio check indicator (SEC-305)', () => {
  it('shows a labelled indicator next to the voice badge when the declaration understates', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: serve(item('Understated', understated, true)),
    });
    await screen.findByText('Understated');
    expect(screen.getByText('Undeclared voice')).toBeInTheDocument();
    expect(screen.getByText('May contain voice/mic')).toBeInTheDocument();
  });

  it('shows it in the grid view too', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      route: '/?view=grid',
      handler: serve(item('Understated grid', understated, true)),
    });
    await screen.findByText('Understated grid');
    expect(screen.getByText('Undeclared voice')).toBeInTheDocument();
  });

  it('no indicator when not checked, clean, or could not be read', async () => {
    const unreadable: FileAudioCheck = {
      outcome: 'beyond_scan_limit',
      contains_private_audio: null,
      declared_understates: false,
      unrecognised_tracks: 0,
    };
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: serve(item('Unreadable', unreadable)),
    });
    await screen.findByText('Unreadable');
    expect(screen.queryByText('Undeclared voice')).toBeNull();
    expect(screen.queryByText('May contain voice/mic')).toBeNull();
  });

  it('declared voice and found voice: voice badge only', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: serve(item('Both agree', { ...understated, declared_understates: false }, true)),
    });
    await screen.findByText('Both agree');
    expect(screen.getByText('May contain voice/mic')).toBeInTheDocument();
    expect(screen.queryByText('Undeclared voice')).toBeNull();
  });
});

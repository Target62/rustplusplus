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

  it('no undeclared-voice indicator when not checked, clean, or could not be read', async () => {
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

  const unreadable = (outcome: FileAudioCheck['outcome']): FileAudioCheck => ({
    outcome,
    contains_private_audio: null,
    declared_understates: false,
    unrecognised_tracks: 0,
  });

  it.each(['beyond_scan_limit', 'no_moov', 'truncated', 'malformed', 'unknown'] as const)(
    '%s with a clean declaration shows the Labels unreadable chip',
    async (outcome) => {
      renderSignedIn(<QueuePage />, {
        roles: ['editor'],
        handler: serve(item('Chip ' + outcome, unreadable(outcome))),
      });
      await screen.findByText('Chip ' + outcome);
      expect(screen.getByText('Labels unreadable')).toBeInTheDocument();
      expect(screen.queryByText('Undeclared voice')).toBeNull();
    },
  );

  it('Labels unreadable chip also shows in the grid view', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      route: '/?view=grid',
      handler: serve(item('Chip grid', unreadable('malformed'))),
    });
    await screen.findByText('Chip grid');
    expect(screen.getByText('Labels unreadable')).toBeInTheDocument();
  });

  it('no Labels unreadable chip when declared private, checked, or absent', async () => {
    renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: serve(item('Declared private', unreadable('truncated'), true)),
    });
    await screen.findByText('Declared private');
    expect(screen.queryByText('Labels unreadable')).toBeNull();
  });

  it('no Labels unreadable chip for a checked clip or no check', async () => {
    const { unmount } = renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      handler: serve(
        item('Checked clean', {
          ...understated,
          contains_private_audio: false,
          declared_understates: false,
        }),
      ),
    });
    await screen.findByText('Checked clean');
    expect(screen.queryByText('Labels unreadable')).toBeNull();
    unmount();
    renderSignedIn(<QueuePage />, { roles: ['editor'], handler: serve(item('No check')) });
    await screen.findByText('No check');
    expect(screen.queryByText('Labels unreadable')).toBeNull();
  });
});

import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { api } from '../lib/api';
import { settingsStore } from '../state/app';
import { setupApp } from '../test/harness';
import { FirstRun } from './FirstRun';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('First-run privacy step (ADR-0013)', () => {
  it('starts with voice, microphone and voice uploads off and saves the choice', async () => {
    teardown = await setupApp('live', { first_run: '1' });
    const user = userEvent.setup();
    render(<FirstRun />);
    const dialog = await screen.findByRole('dialog', { name: 'Your voice stays private' });
    expect(dialog).toBeInTheDocument();
    // Branded first run: league art behind the dialog, partner descriptor in the footer.
    expect(document.querySelector('img.dialog-backdrop__art')).toHaveAttribute(
      'src',
      `${import.meta.env.BASE_URL}brand/league-background.webp`,
    );
    expect(dialog).toHaveTextContent('Official CSL partner');
    for (const name of ['Record voice chat', 'Record microphone', 'Upload voice tracks']) {
      expect(screen.getByRole('switch', { name })).toHaveAttribute('aria-checked', 'false');
    }

    await user.click(screen.getByRole('switch', { name: 'Record microphone' }));
    await user.click(screen.getByRole('button', { name: /Save and continue/ }));

    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Your voice stays private' })).toBeNull(),
    );
    const s = settingsStore.get();
    expect(s?.audio.microphone.enabled).toBe(true);
    expect(s?.audio.voice.enabled).toBe(false);
    expect(s?.upload.upload_voice_tracks).toBe(false);
    expect((await api.getFirstRun()).privacy_acknowledged).toBe(true);
  });

  it('is not shown once acknowledged', async () => {
    teardown = await setupApp('live');
    render(<FirstRun />);
    await waitFor(() => expect(settingsStore.get()).not.toBeNull());
    await new Promise((r) => setTimeout(r, 100));
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});

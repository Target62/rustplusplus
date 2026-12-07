import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { ClipCard } from '../components/ClipCard';
import { api } from '../lib/api';
import type { ClipMetadata } from '../lib/contracts';
import { bumpLibrary, toastStore, uploadDetailStore } from '../state/app';
import { emitEvent, setupApp } from '../test/harness';
import { Uploads } from './Uploads';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

/** Fixture clips (src-tauri/fixtures/samples.rs). */
const WAITING = '0193a5f0-0000-7005-8000-000000000003'; // queued, server at capacity
const FAILED = '0193a5f0-0000-7005-8000-000000000005'; // connection reset, retryable
const QUARANTINED = '0193a5f0-0000-7005-8000-00000000000c';
const LOCAL = '0193a5f0-0000-7005-8000-00000000000e'; // not uploaded

function row(title: string): HTMLElement {
  const item = screen.getByText(title).closest('li');
  if (!item) throw new Error(`no row for ${title}`);
  return item;
}

describe('Uploads: reasons and capacity waits (F-35)', () => {
  it('shows the capacity wait as waiting, not as a failure', async () => {
    teardown = await setupApp('live');
    render(<Uploads />);
    await screen.findByText('Triple kill through the compound gate');
    await waitFor(() => expect(uploadDetailStore.get()[WAITING]).toBeTruthy());
    const r = row('Triple kill through the compound gate');
    expect(within(r).getByText('Waiting for capacity')).toBeInTheDocument();
    expect(
      within(r).getByText(/^Waiting for upload capacity: CSL Capture cloud is busy/),
    ).toBeInTheDocument();
    // F-59: when the queue tries again (`next_retry_at`).
    expect(within(r).getByText(/Next try in \d+ minutes\.$/)).toBeInTheDocument();
    expect(r.querySelector('.upload-ind--waiting')).not.toBeNull();
    expect(within(r).queryByText(/Upload failed/)).not.toBeInTheDocument();
    expect(screen.getByText(/1 waiting for capacity/)).toBeInTheDocument();
  });

  it('keeps Retry for transient failures and shows the raw error under Details', async () => {
    teardown = await setupApp('live');
    render(<Uploads />);
    await screen.findByText('Headshot from 212 m');
    const r = row('Headshot from 212 m');
    expect(within(r).getByRole('button', { name: 'Retry upload' })).toBeEnabled();
    expect(within(r).getByText(/CSL Capture retries automatically/)).toBeInTheDocument();
    expect(within(r).getByText('Connection reset while uploading part 3')).toBeInTheDocument();
    expect(r.querySelector('details')).not.toBeNull();
  });

  it('lists rejected clips apart, with Retry disabled and nothing to cancel', async () => {
    teardown = await setupApp('live');
    render(<Uploads />);
    const section = await screen.findByRole('region', { name: 'Rejected by CSL Capture cloud' });
    const r = within(section).getByText('Long shot across the river').closest('li');
    if (!r) throw new Error('no rejected row');
    expect(within(r).getByText('Quarantined')).toBeInTheDocument();
    expect(within(r).getByText(/didn't match this clip's fingerprint/)).toBeInTheDocument();
    expect(within(r).getByRole('button', { name: /Retry upload \(not available/ })).toBeDisabled();
    expect(within(r).queryByRole('button', { name: 'Cancel upload' })).not.toBeInTheDocument();
    // The core refuses it as well.
    await expect(api.uploadClip(QUARANTINED)).rejects.toMatchObject({ code: 'validation_failed' });
  });
});

describe('uploads queued by another account (SEC-302)', () => {
  it('says so and offers Cancel, not Resume', async () => {
    teardown = await setupApp('live');
    render(<Uploads />);
    await screen.findByText('Headshot from 212 m');
    await act(async () => {
      await api.pauseUpload(FAILED);
      bumpLibrary();
    });
    // What the core pushes for an upload held after another account signed in.
    act(() => {
      emitEvent('app://upload-detail', {
        clip_id: FAILED,
        waiting_for_capacity: false,
        reason: 'other_account',
        http_status: null,
        retryable: false,
        retry_after_at: null,
        next_retry_at: null,
        limit_bytes: null,
        tier: null,
      });
    });
    const resume = await screen.findByRole('button', {
      name: /Resume upload \(not available: queued by another account\)/,
    });
    expect(resume).toBeDisabled();
    const r = row('Headshot from 212 m');
    expect(within(r).getByText('Another account')).toBeInTheDocument();
    expect(within(r).getByText(/queued while another account was signed in/)).toBeInTheDocument();
    expect(within(r).queryByRole('button', { name: /Retry upload/ })).not.toBeInTheDocument();
    expect(within(r).getByRole('button', { name: 'Cancel upload' })).toBeEnabled();
  });
});

describe('clip_quarantined while the app runs (F-41)', () => {
  it('marks the clip, keeps a note on it and tells the player', async () => {
    teardown = await setupApp('live');
    render(<Uploads />);
    // The fixture's quarantined clip is already listed apart.
    await screen.findByRole('region', { name: 'Rejected by CSL Capture cloud' });

    // What the core pushes after `clip_quarantined` (uploads.rs `on_quarantined`).
    const local = await api.getClip(LOCAL);
    const quarantined: ClipMetadata = {
      ...local,
      upload: {
        type: 'failed',
        error: 'clip quarantined by CSL Capture cloud: sha256_mismatch (reason: quarantined)',
        retryable: false,
      },
    };
    act(() => {
      emitEvent('app://upload-detail', {
        clip_id: LOCAL,
        waiting_for_capacity: false,
        reason: 'quarantined',
        http_status: null,
        retryable: false,
        retry_after_at: null,
        next_retry_at: null,
        limit_bytes: null,
        tier: null,
      });
      emitEvent('app://notification', {
        level: 'warning',
        title: 'Upload rejected',
        body: '“Round win under pressure” was removed from CSL Capture cloud.',
      });
      emitEvent('app://clip-updated', quarantined);
    });
    expect(toastStore.get().some((t) => t.title === 'Upload rejected')).toBe(true);

    // The clip badge shows it without waiting for the library to refetch.
    const { container } = render(
      <ClipCard
        clip={quarantined}
        selected={false}
        selectionMode={false}
        onToggleSelect={() => undefined}
        now={Date.now()}
      />,
    );
    const badge = container.querySelector('.clip-card__upload .upload-ind');
    expect(badge).toHaveClass('upload-ind--danger');
    expect(badge).toHaveAttribute('title', expect.stringMatching(/^Quarantined: /));
    expect(within(container).getByText('Quarantined')).toHaveClass('visually-hidden');

    act(() => bumpLibrary());
    expect(uploadDetailStore.get()[LOCAL]?.reason).toBe('quarantined');
  });

  it('an idle detail clears the note (e.g. after a successful retry)', async () => {
    teardown = await setupApp('live');
    await waitFor(() => expect(uploadDetailStore.get()[WAITING]).toBeTruthy());
    act(() => {
      emitEvent('app://upload-detail', {
        clip_id: WAITING,
        waiting_for_capacity: false,
        reason: null,
        http_status: null,
        retryable: false,
        retry_after_at: null,
        next_retry_at: null,
        limit_bytes: null,
        tier: null,
      });
    });
    expect(uploadDetailStore.get()[WAITING]).toBeUndefined();
    expect(uploadDetailStore.get()[FAILED]).toBeUndefined();
  });

  it('Retry from the viewer stays off for a quarantined clip', async () => {
    teardown = await setupApp('live');
    const user = userEvent.setup();
    const { ClipViewer } = await import('./ClipViewer');
    render(<ClipViewer id={QUARANTINED} />);
    const button = await screen.findByRole('button', { name: 'Retry upload' });
    expect(button).toBeDisabled();
    await user.click(button);
    expect(screen.getByText(/didn't match this clip's fingerprint/)).toBeInTheDocument();
  });
});

describe('uploads queued before accounts were tracked (SEC-315)', () => {
  /** Fixture clip 06, paused; `?legacy_upload=1` gives it no account on record. */
  const LEGACY = '0193a5f0-0000-7005-8000-000000000006';
  const TITLE = 'Five-kill streak holding the roof';
  const PROMPT = 'This upload was queued before accounts were tracked. Upload it to vexa?';

  it('asks the signed-in player to confirm the account before it resumes', async () => {
    teardown = await setupApp('live', { legacy_upload: '1' });
    const user = userEvent.setup();
    render(<Uploads />);
    await screen.findByText(TITLE);
    await waitFor(() => expect(uploadDetailStore.get()[LEGACY]?.reason).toBe('owner_unknown'));
    const r = row(TITLE);
    expect(within(r).getByText('Confirm account')).toBeInTheDocument();
    expect(within(r).getByText(/queued before accounts were tracked/)).toBeInTheDocument();

    // Resume opens the question; nothing is sent yet.
    await user.click(within(r).getByRole('button', { name: 'Resume upload' }));
    const dialog = await screen.findByRole('dialog', { name: 'Confirm the account' });
    await waitFor(() => expect(dialog).toHaveTextContent(PROMPT));
    expect((await api.getClip(LEGACY)).upload.type).toBe('paused');

    // "Not now" leaves it paused, and the core refuses a plain Resume as well.
    await user.click(within(dialog).getByRole('button', { name: 'Not now' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect((await api.getClip(LEGACY)).upload.type).toBe('paused');
    await expect(api.uploadClip(LEGACY)).rejects.toMatchObject({ code: 'validation_failed' });
    // A confirmation for an account that is not the signed-in one is refused.
    await expect(
      api.adoptUpload(LEGACY, '0193a5f0-0000-7006-8000-0000000000ff'),
    ).rejects.toMatchObject({ code: 'validation_failed' });

    // Confirming resumes it, into the account the dialog named.
    await user.click(within(r).getByRole('button', { name: 'Resume upload' }));
    const again = await screen.findByRole('dialog', { name: 'Confirm the account' });
    await user.click(await within(again).findByRole('button', { name: 'Upload to vexa' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect((await api.getClip(LEGACY)).upload.type).not.toBe('paused');
    expect(toastStore.get().some((t) => t.title === 'Uploading to vexa')).toBe(true);
  });

  it('the viewer asks too instead of resuming in one click', async () => {
    teardown = await setupApp('live', { legacy_upload: '1' });
    const user = userEvent.setup();
    const { ClipViewer } = await import('./ClipViewer');
    render(<ClipViewer id={LEGACY} />);
    await waitFor(() => expect(uploadDetailStore.get()[LEGACY]?.reason).toBe('owner_unknown'));
    await user.click(await screen.findByRole('button', { name: 'Resume upload' }));
    const dialog = await screen.findByRole('dialog', { name: 'Confirm the account' });
    await waitFor(() => expect(dialog).toHaveTextContent(PROMPT));
    expect((await api.getClip(LEGACY)).upload.type).toBe('paused');
  });
});

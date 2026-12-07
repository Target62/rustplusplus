import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { settingsStore, statusStore, toastStore } from '../state/app';
import { emitEvent, setupApp } from '../test/harness';
import { Settings } from './Settings';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('Settings form', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  it('validates on edit, blocks save, and points at the section with errors', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.clear(fps);
    await user.type(fps, '500');

    expect(await screen.findByText('Must be between 30 and 240 fps.')).toBeInTheDocument();
    expect(fps).toHaveAttribute('aria-invalid', 'true');
    const bar = screen.getByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Fix 1 invalid value to save');
    expect(within(bar).getByRole('button', { name: /Save changes/ })).toBeDisabled();
    const nav = screen.getByRole('navigation', { name: 'Settings sections' });
    expect(within(nav).getByRole('link', { name: /Video/ })).toHaveTextContent('1');
  });

  it('saves valid edits through save_settings and clears the dirty state', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.click(screen.getByRole('radio', { name: '144' }));
    expect(fps).toHaveValue(144);

    await user.click(screen.getByRole('button', { name: /Save changes/ }));
    await waitFor(() => expect(settingsStore.get()?.video.fps).toBe(144));
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).not.toBeInTheDocument();
    expect(toastStore.get().some((t) => t.title === 'Settings saved')).toBe(true);
  });

  it('discard restores the stored values', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.click(screen.getByRole('radio', { name: '240' }));
    await user.click(screen.getByRole('button', { name: /Discard/ }));
    expect(fps).toHaveValue(60);
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).not.toBeInTheDocument();
  });

  it('ADR-0013: voice stays out of the mix and out of uploads until turned on', async () => {
    const user = userEvent.setup();
    const { unmount } = render(<Settings section="audio" />);
    const mix = await screen.findByRole('switch', { name: /Voice in the mix/ });
    expect(mix).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByRole('switch', { name: 'Voice chat' })).toHaveAttribute(
      'aria-checked',
      'false',
    );
    expect(screen.getByRole('switch', { name: 'Microphone' })).toHaveAttribute(
      'aria-checked',
      'false',
    );
    // Live meter from the recorder status (game audio is on and connected).
    expect(screen.getByRole('meter', { name: 'Game audio level' })).toHaveAttribute(
      'aria-valuetext',
      expect.stringMatching(/dB$/),
    );
    await user.click(mix);
    await user.click(screen.getByRole('button', { name: /Save changes/ }));
    await waitFor(() => expect(settingsStore.get()?.audio.include_voice_in_mix).toBe(true));
    unmount();

    render(<Settings section="uploads" />);
    const upload = await screen.findByRole('switch', { name: /Upload voice tracks/ });
    expect(upload).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByText(/removed from the copy that is uploaded/)).toBeInTheDocument();
    await user.click(upload);
    await user.click(screen.getByRole('button', { name: /Save changes/ }));
    await waitFor(() => expect(settingsStore.get()?.upload.upload_voice_tracks).toBe(true));
  });

  it('exports data and deletes the account only after confirmation', async () => {
    const user = userEvent.setup();
    render(<Settings section="account" />);
    await user.click(await screen.findByRole('button', { name: /Export/ }));
    await waitFor(() =>
      expect(toastStore.get().some((t) => t.title === 'Data exported')).toBe(true),
    );

    await user.click(screen.getByRole('button', { name: /Delete account/ }));
    const dialog = await screen.findByRole('dialog', { name: /Delete your CSL Capture account/ });
    expect(statusStore.get()?.signed_in).toBe(true);
    await user.click(within(dialog).getByRole('button', { name: /Delete account/ }));
    await waitFor(() => expect(statusStore.get()?.signed_in).toBe(false));
    await waitFor(() =>
      expect(toastStore.get().some((t) => t.title === 'Account deleted')).toBe(true),
    );
  });

  it('says what deletion removes and what CSL keeps (SEC-207)', async () => {
    const user = userEvent.setup();
    render(<Settings section="account" />);
    await user.click(await screen.findByRole('button', { name: /Delete account/ }));
    const dialog = await screen.findByRole('dialog', { name: /Delete your CSL Capture account/ });
    expect(dialog).toHaveTextContent(/your highlights and your name as editor/);
    expect(dialog).toHaveTextContent(/Match telemetry .* up to 90 days/);
    expect(dialog).toHaveTextContent(/Match rosters and results/);
  });

  it('shows recorder health and the cloud endpoint in About', async () => {
    render(<Settings section="about" />);
    expect(await screen.findByText('https://api.example.invalid')).toBeInTheDocument();
    expect(screen.getByText('Running')).toBeInTheDocument();
    expect(screen.getByText('0 since the app started')).toBeInTheDocument();
  });
});

describe('Account deletion that needs a fresh login (SEC-204)', () => {
  beforeEach(async () => {
    teardown = await setupApp('live', { delete_reauth: '1', device_auth: 'manual' });
  });

  it('asks to log in again, then retries the deletion', async () => {
    const user = userEvent.setup();
    render(<Settings section="account" />);
    await user.click(await screen.findByRole('button', { name: /Delete account/ }));
    let dialog = await screen.findByRole('dialog', { name: /Delete your CSL Capture account/ });
    await user.click(within(dialog).getByRole('button', { name: /Delete account/ }));
    dialog = await screen.findByRole('dialog', { name: /Delete your CSL Capture account/ });
    expect(await within(dialog).findByText(/log in with Steam again/)).toBeInTheDocument();
    expect(statusStore.get()?.signed_in).toBe(true);

    await user.click(within(dialog).getByRole('button', { name: /Log in again/ }));
    expect(await screen.findByRole('dialog', { name: /Finish logging in/ })).toBeInTheDocument();
    emitEvent('app://auth', { state: 'complete' });
    await waitFor(() => expect(statusStore.get()?.signed_in).toBe(false));
    await waitFor(() =>
      expect(toastStore.get().some((t) => t.title === 'Account deleted')).toBe(true),
    );
  });
});

describe('Settings while the recorder is offline', () => {
  beforeEach(async () => {
    teardown = await setupApp('disconnected');
  });

  it('shows honest unavailable states instead of fake devices and levels', async () => {
    render(<Settings section="audio" />);
    expect(await screen.findByText(/Audio device discovery is not connected/)).toBeInTheDocument();
    // Game audio is on but the recorder is offline; voice and mic are off by default (ADR-0013).
    expect(screen.getAllByText('Unavailable until the recorder runs')).toHaveLength(1);
    expect(screen.getAllByText('Off', { selector: '.audio-src__na' })).toHaveLength(2);
    for (const meter of screen.getAllByRole('meter')) {
      expect(meter).toHaveAttribute('aria-valuetext', 'Level unavailable');
    }
  });
});

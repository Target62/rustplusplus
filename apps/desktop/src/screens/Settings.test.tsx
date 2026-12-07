import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { AppSettings, AppStatus, GameAudioMode } from '../lib/contracts';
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

  it('F-03d: the voice apps field explains names, the 4-app cap and the launcher exclusion', async () => {
    const user = userEvent.setup();
    render(<Settings section="audio" />);
    const field = await screen.findByRole('textbox', { name: 'Voice apps' });
    expect(field).toHaveValue('Discord.exe');
    expect(field).toHaveAccessibleDescription(
      /e\.g\. Discord\.exe, ts3client_win64\.exe \(TeamSpeak 3\) or mumble\.exe\./,
    );
    expect(field).toHaveAccessibleDescription(
      /Up to 4 running apps are recorded at once, mixed into the Voice track\./,
    );
    expect(field).toHaveAccessibleDescription(
      /An app that launched the game, such as Steam, is never recorded as voice/,
    );

    // Several apps are accepted; the existing executable-name check still applies.
    await user.clear(field);
    await user.type(field, 'Discord.exe, ts3client_win64.exe, mumble.exe');
    expect(field).not.toHaveAttribute('aria-invalid');
    await user.type(field, ', TeamSpeak');
    expect(
      await screen.findByText('Each voice app must be an executable name such as Discord.exe.'),
    ).toBeInTheDocument();
    expect(field).toHaveAttribute('aria-invalid', 'true');
    expect(field).toHaveAccessibleDescription(/Up to 4 running apps.*Each voice app must be/);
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

  it('shows encode latency percentiles in the About recorder details (P-H4)', async () => {
    render(<Settings section="about" />);
    const term = await screen.findByText('Encode latency');
    const row = term.closest('div');
    if (!row) throw new Error('Encode latency row not found');
    // Live fixture: p50 1_790 / p95 3_120 / p99 4_010 µs.
    expect(within(row).getByRole('definition')).toHaveTextContent(
      'p50 1.8 ms · p95 3.1 ms · p99 4.0 ms',
    );

    const s = statusStore.get();
    if (!s) throw new Error('status not loaded');
    // No frame encoded in the window (or an older recorder): the field is omitted.
    const withoutHistogram = { ...s.recorder };
    delete withoutHistogram.encode_latency_histogram;
    act(() => emitEvent('app://status', { ...s, recorder: withoutHistogram }));
    await waitFor(() => expect(within(row).getByRole('definition')).toHaveTextContent('—'));

    // A stale histogram from a disconnected recorder is not shown.
    act(() => emitEvent('app://status', { ...s, recorder_connected: false }));
    await waitFor(() => expect(within(row).getByRole('definition')).toHaveTextContent('—'));
    act(() => emitEvent('app://status', s));
    await waitFor(() =>
      expect(within(row).getByRole('definition')).toHaveTextContent('p50 1.8 ms'),
    );
  });

  it('opens the crash folder from About, next to the crash count and under Folders (F-81)', async () => {
    const user = userEvent.setup();
    render(<Settings section="about" />);
    const count = await screen.findByText('0 since the app started');
    const row = count.closest('div');
    if (!row) throw new Error('Crashes row not found');
    await user.click(within(row).getByRole('button', { name: /Open crash folder/ }));
    await waitFor(() =>
      expect(toastStore.get().some((t) => /open the crashes folder/.test(t.body))).toBe(true),
    );
    // Folders list shows the path the core resolved (csl_capture::crash::crash_dir()).
    expect(
      screen.getByText('C:\\Users\\player\\AppData\\Local\\CSL Capture\\crashes'),
    ).toBeInTheDocument();
    expect(screen.getByText('Crash reports')).toBeInTheDocument();
  });
});

describe('Replay memory sizing (P-H6)', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  const storeSettings = (fn: (s: AppSettings) => AppSettings) => {
    const s = settingsStore.get();
    if (!s) throw new Error('settings not loaded');
    act(() => settingsStore.set(fn(s)));
  };

  it('defaults: estimate with the measured overhead, no warning, and the 1440p144 / 4K60 guide', async () => {
    render(<Settings section="replay" />);
    const slider = await screen.findByRole('slider', { name: 'Memory limit' });
    expect(slider).toHaveAccessibleDescription(
      /plus 2–12 % buffer overhead from a synthetic benchmark\)/,
    );
    expect(slider).not.toHaveAccessibleDescription(/limit is lower/);
    expect(screen.queryByRole('button', { name: /^Use / })).not.toBeInTheDocument();

    const guide = screen.getByRole('table', { name: /Sizing guide for a 2:30 buffer/ });
    const rows = within(guide).getAllByRole('row');
    const row = (label: string) => {
      const r = rows.find((x) => within(x).queryByRole('rowheader', { name: label }));
      if (!r) throw new Error(`${label} row missing`);
      return r;
    };
    // Estimates (CQP 20, 150 s + 1 s keyframe, 4 × 160 kbps audio, × 1.12).
    expect(row('1440p144')).toHaveTextContent('170.7 Mbps');
    expect(row('1440p144')).toHaveTextContent('3.5 GB');
    expect(row('4K60')).toHaveTextContent('160 Mbps');
    expect(row('4K60')).toHaveTextContent('3.3 GB');
    expect(row('1080p60')).toHaveTextContent('1.0 GB');
    expect(screen.getByText(/not measured/)).toBeInTheDocument();
  });

  it('CQP: labels the bitrate as an estimate for the capture size and offers the suggested limit', async () => {
    const user = userEvent.setup();
    storeSettings((s) => ({ ...s, video: { ...s.video, rate_control: { type: 'cqp', qp: 20 } } }));
    render(<Settings section="replay" />);
    const slider = await screen.findByRole('slider', { name: 'Memory limit' });
    // Native resolution: the live recorder reports a 2560×1440 capture at 60 fps.
    // 71.1 Mbps + 4 × 160 kbps over 151 s = 1.26 GiB payload; × 1.02 … × 1.12.
    expect(slider).toHaveAccessibleDescription(/needs about 1\.3–1\.4 GB \(estimate/);
    expect(slider).toHaveAccessibleDescription(
      /assumes about 71\.1 Mbps for 2560×1440 at 60 fps \(current capture size\) — an estimate, not a measurement/,
    );
    expect(slider).toHaveAccessibleDescription(/limit is lower.*Suggested limit: 1\.5 GB/);

    await user.click(screen.getByRole('button', { name: 'Use 1.5 GB' }));
    expect(slider).toHaveValue('1536');
    expect(screen.getByRole('region', { name: 'Unsaved changes' })).toBeInTheDocument();
    expect(slider).not.toHaveAccessibleDescription(/limit is lower/);
    expect(screen.queryByRole('button', { name: /^Use / })).not.toBeInTheDocument();
  });

  it('CQP at Native without a capture size assumes 1080p and says so', async () => {
    storeSettings((s) => ({ ...s, video: { ...s.video, rate_control: { type: 'cqp', qp: 24 } } }));
    const s = statusStore.get();
    if (!s) throw new Error('status not loaded');
    act(() => emitEvent('app://status', { ...s, recorder_connected: false }));
    render(<Settings section="replay" />);
    const slider = await screen.findByRole('slider', { name: 'Memory limit' });
    expect(slider).toHaveAccessibleDescription(
      /40 Mbps for 1920×1080 at 60 fps \(Native: 1080p assumed until the recorder reports it\)/,
    );
    expect(slider).toHaveAccessibleDescription(/A QP above 20 needs less/);
  });
});

describe('Replay memory limit vs installed RAM (T77-11)', () => {
  /** 4K60 at CQP 20 with a 10-minute buffer: suggests 12.75 GiB (review T77-11). */
  const bigBuffer = () => {
    const s = settingsStore.get();
    if (!s) throw new Error('settings not loaded');
    act(() =>
      settingsStore.set({
        ...s,
        video: {
          ...s.video,
          fps: 60,
          resolution: { type: 'fit', width: 3840, height: 2160 },
          rate_control: { type: 'cqp', qp: 20 },
        },
        replay: { ...s.replay, buffer_seconds: 600 },
      }),
    );
  };

  it('16 GiB PC: warns, offers a shorter buffer as well as the bigger limit, applies neither', async () => {
    teardown = await setupApp('live');
    const user = userEvent.setup();
    bigBuffer();
    render(<Settings section="replay" />);
    const memory = await screen.findByRole('slider', { name: 'Memory limit' });
    const length = screen.getByRole('slider', { name: 'Buffer length' });
    await waitFor(() =>
      expect(memory).toHaveAccessibleDescription(
        /Suggested limit: 12\.8 GB\. That is more than a quarter of this PC's 16 GB of memory, which the game needs too\. A 3:00 buffer fits in 4\.0 GB\./,
      ),
    );
    // Nothing was changed on its own.
    expect(memory).toHaveValue('1024');
    expect(length).toHaveValue('600');
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Use 12.8 GB' })).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Use a 3:00 buffer' }));
    expect(length).toHaveValue('180');
    expect(memory).toHaveValue('1024');
    expect(memory).not.toHaveAccessibleDescription(/of memory/);
    // The limit still holds less than 3:00 needs; the smaller suggestion is one more click.
    expect(memory).toHaveAccessibleDescription(/Suggested limit: 4\.0 GB\.$/);
    expect(screen.queryByRole('button', { name: /buffer$/ })).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Use 4.0 GB' }));
    expect(memory).toHaveValue('4096');
  });

  it('8 GiB PC: a suggestion above all of the RAM is not offered as a limit', async () => {
    teardown = await setupApp('live', { ram_gb: '8' });
    bigBuffer();
    render(<Settings section="replay" />);
    const memory = await screen.findByRole('slider', { name: 'Memory limit' });
    await waitFor(() =>
      expect(memory).toHaveAccessibleDescription(
        /That is more than this PC's 8 GB of memory\. A 1:30 buffer fits in 2\.0 GB\./,
      ),
    );
    expect(screen.getByRole('button', { name: 'Use a 1:30 buffer' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Use 12.8 GB' })).not.toBeInTheDocument();
  });

  it('unknown RAM: no check, the suggested limit as before', async () => {
    teardown = await setupApp('live', { ram_gb: 'unknown' });
    bigBuffer();
    render(<Settings section="replay" />);
    const memory = await screen.findByRole('slider', { name: 'Memory limit' });
    // Let get_app_info (40 ms fixture IPC delay) answer before checking.
    await act(() => new Promise((r) => setTimeout(r, 100)));
    expect(screen.getByRole('button', { name: 'Use 12.8 GB' })).toBeInTheDocument();
    expect(memory).toHaveAccessibleDescription(/Suggested limit: 12\.8 GB\.$/);
    expect(screen.queryByRole('button', { name: /buffer$/ })).not.toBeInTheDocument();
  });
});

/** Push a status as the core does when the recorder reports a new game audio mode. */
function pushGameAudioMode(mode: GameAudioMode | null, connected = true): void {
  const s = statusStore.get();
  if (!s) throw new Error('status not loaded');
  const next: AppStatus = {
    ...s,
    recorder_connected: connected,
    recorder: { ...s.recorder, game_audio_mode: mode },
  };
  emitEvent('app://status', next);
}

describe('Game audio fallback (SEC-301)', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  const LABEL = 'Record all system audio if game-only capture is unavailable';

  it('is off by default, sits under the Game audio source and says what it records', async () => {
    render(<Settings section="audio" />);
    const fallback = await screen.findByRole('switch', { name: LABEL });
    expect(fallback).toHaveAttribute('aria-checked', 'false');
    expect(settingsStore.get()?.audio.allow_system_loopback_fallback).toBe(false);
    // Under the Game source: same source block as the Game audio switch, after it.
    const game = screen.getByRole('switch', { name: 'Game audio' });
    const block = game.closest('.audio-src');
    expect(block).not.toBeNull();
    expect(block).toContainElement(fallback);
    expect(game.compareDocumentPosition(fallback) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The help text is the switch's accessible description.
    expect(fallback).toHaveAccessibleDescription(
      /captures every app's sound, including voice chat/,
    );
    expect(fallback).toHaveAccessibleDescription(
      /treated like voice clips: their game audio is removed from uploads unless “Upload voice tracks” is on/,
    );
  });

  it('round-trips through save_settings and keeps every other field, known or not', async () => {
    const user = userEvent.setup();
    // A field from a newer core that this UI does not know must survive a save.
    const loaded = settingsStore.get();
    if (!loaded) throw new Error('settings not loaded');
    const withFuture = { ...loaded, future_section: { keep: true } } as AppSettings;
    settingsStore.set(withFuture);
    render(<Settings section="audio" />);
    await user.click(await screen.findByRole('switch', { name: LABEL }));
    await user.click(screen.getByRole('button', { name: /Save changes/ }));
    await waitFor(() =>
      expect(settingsStore.get()?.audio.allow_system_loopback_fallback).toBe(true),
    );
    expect(settingsStore.get()).toEqual({
      ...withFuture,
      audio: { ...withFuture.audio, allow_system_loopback_fallback: true },
    });
    // After the save the form shows the stored value.
    expect(screen.getByRole('switch', { name: LABEL })).toHaveAttribute('aria-checked', 'true');
  });

  it('is disabled while Game audio is off', async () => {
    const user = userEvent.setup();
    render(<Settings section="audio" />);
    await user.click(await screen.findByRole('switch', { name: 'Game audio' }));
    expect(screen.getByRole('switch', { name: LABEL })).toBeDisabled();
  });

  it('shows the live game audio mode under the setting and in About', async () => {
    const { unmount } = render(<Settings section="audio" />);
    await screen.findByRole('switch', { name: LABEL });
    // process_loopback (fixture): nothing.
    expect(screen.queryByText(/recorded from your whole PC/)).not.toBeInTheDocument();

    act(() => pushGameAudioMode('system_loopback'));
    expect(
      await screen.findByText(
        "Game audio is being recorded from your whole PC, including voice chat. It won't be uploaded unless you allow voice uploads.",
      ),
    ).toBeInTheDocument();

    act(() => pushGameAudioMode('unavailable'));
    expect(await screen.findByText("Game audio isn't being recorded")).toBeInTheDocument();
    expect(screen.queryByText(/recorded from your whole PC/)).not.toBeInTheDocument();
    unmount();

    render(<Settings section="about" />);
    expect(await screen.findByText('Not recorded (unsupported on this PC)')).toBeInTheDocument();
    act(() => pushGameAudioMode('system_loopback'));
    expect(await screen.findByText('Whole PC, including voice chat')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Audio settings' })).toHaveAttribute(
      'href',
      '#/settings/audio',
    );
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

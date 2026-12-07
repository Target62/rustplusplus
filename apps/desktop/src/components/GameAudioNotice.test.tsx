import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { AppStatus, GameAudioMode } from '../lib/contracts';
import { Home } from '../screens/Home';
import { statusStore } from '../state/app';
import { emitEvent, setupApp } from '../test/harness';
import { GameAudioNotice } from './GameAudioNotice';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

function push(mode: GameAudioMode | null | undefined, connected = true): void {
  const s = statusStore.get();
  if (!s) throw new Error('status not loaded');
  const recorder = { ...s.recorder };
  if (mode === undefined) delete recorder.game_audio_mode;
  else recorder.game_audio_mode = mode;
  const next: AppStatus = { ...s, recorder_connected: connected, recorder };
  act(() => emitEvent('app://status', next));
}

const WARNING =
  "Game audio is being recorded from your whole PC, including voice chat. It won't be uploaded unless you allow voice uploads.";

describe('GameAudioNotice (SEC-301)', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  it('warns persistently for system_loopback and unknown, informs for unavailable', () => {
    render(<GameAudioNotice settingsLink />);
    expect(screen.queryByRole('status')).not.toBeInTheDocument();

    push('system_loopback');
    const warn = screen.getByRole('status');
    expect(warn).toHaveTextContent('Game audio includes voice chat');
    expect(warn).toHaveTextContent(WARNING);
    expect(warn).toHaveAttribute('data-tone', 'warn');
    expect(warn).toHaveClass('inline-note--warn');
    expect(screen.getByRole('link', { name: 'Audio settings' })).toHaveAttribute(
      'href',
      '#/settings/audio',
    );

    push('unknown');
    expect(screen.getByRole('status')).toHaveTextContent(WARNING);

    push('unavailable');
    const info = screen.getByRole('status');
    expect(info).toHaveAttribute('data-tone', 'info');
    expect(info).not.toHaveClass('inline-note--warn');
    expect(info).toHaveTextContent("Game audio isn't being recorded");
    expect(info).toHaveTextContent(
      'turn on “Record all system audio if game-only capture is unavailable”',
    );
    expect(info).toHaveTextContent("every app's sound, including voice chat");
  });

  it('shows nothing for game-only capture, a null or absent mode, or an offline recorder', () => {
    render(<GameAudioNotice />);
    for (const mode of ['process_loopback', null, undefined] as const) {
      push('system_loopback');
      expect(screen.getByRole('status')).toBeInTheDocument();
      push(mode);
      expect(screen.queryByRole('status')).not.toBeInTheDocument();
    }
    push('system_loopback', false);
    expect(screen.queryByRole('status')).not.toBeInTheDocument();
  });

  it('is shown on the Home replay-buffer card', async () => {
    render(<Home />);
    await screen.findByRole('heading', { name: /Recording/ });
    expect(screen.queryByText(WARNING)).not.toBeInTheDocument();
    push('system_loopback');
    expect(screen.getByText('Game audio includes voice chat')).toBeInTheDocument();
    expect(screen.getByText(/recorded from your whole PC/)).toBeInTheDocument();
  });
});

import { describe, expect, it } from 'vitest';
import type { GameAudioMode } from './contracts';
import {
  FALLBACK_HELP,
  FALLBACK_LABEL,
  UNAVAILABLE_NOTICE,
  WHOLE_PC_WARNING,
  gameAudioIsWholePc,
  gameAudioModeLabel,
  gameAudioNotice,
} from './gameAudio';

describe('game audio mode (SEC-301)', () => {
  it('warns while game audio comes from the whole PC, including unknown modes', () => {
    for (const mode of ['system_loopback', 'unknown'] as const) {
      expect(gameAudioNotice(mode)).toEqual({
        tone: 'warn',
        title: 'Game audio includes voice chat',
        body: WHOLE_PC_WARNING,
      });
      expect(gameAudioIsWholePc(mode)).toBe(true);
    }
    expect(WHOLE_PC_WARNING).toBe(
      "Game audio is being recorded from your whole PC, including voice chat. It won't be uploaded unless you allow voice uploads.",
    );
    // A mode string this build does not know (newer core): fail closed, warn.
    const future = 'per_app_v2' as GameAudioMode;
    expect(gameAudioNotice(future)?.tone).toBe('warn');
    expect(gameAudioIsWholePc(future)).toBe(true);
  });

  it('explains an unavailable mode, how to turn the fallback on and what that means', () => {
    const n = gameAudioNotice('unavailable');
    expect(n?.tone).toBe('info');
    expect(n?.title).toBe("Game audio isn't being recorded");
    expect(n?.body).toBe(UNAVAILABLE_NOTICE);
    expect(UNAVAILABLE_NOTICE).toContain(`turn on “${FALLBACK_LABEL}” in Settings → Audio`);
    expect(UNAVAILABLE_NOTICE).toContain("every app's sound, including voice chat");
    expect(UNAVAILABLE_NOTICE).toContain('only uploaded if “Upload voice tracks” is on');
    expect(gameAudioIsWholePc('unavailable')).toBe(false);
  });

  it('says nothing for game-only capture or when no mode is reported', () => {
    expect(gameAudioNotice('process_loopback')).toBeNull();
    expect(gameAudioNotice(null)).toBeNull();
    expect(gameAudioNotice(undefined)).toBeNull();
    expect(gameAudioIsWholePc('process_loopback')).toBe(false);
    expect(gameAudioIsWholePc(null)).toBe(false);
  });

  it('labels every mode for the recorder details', () => {
    expect(gameAudioModeLabel('process_loopback')).toBe('Game only');
    expect(gameAudioModeLabel('system_loopback')).toBe('Whole PC, including voice chat');
    expect(gameAudioModeLabel('unknown')).toBe('Whole PC, including voice chat');
    expect(gameAudioModeLabel('unavailable')).toBe('Not recorded (unsupported on this PC)');
    expect(gameAudioModeLabel(null)).toBe('Not running');
  });

  it('keeps the required wording of the setting', () => {
    expect(FALLBACK_LABEL).toBe('Record all system audio if game-only capture is unavailable');
    expect(FALLBACK_HELP).toContain("captures every app's sound, including voice chat");
    expect(FALLBACK_HELP).toContain(
      'Clips recorded this way are treated like voice clips: their game audio is removed from uploads unless “Upload voice tracks” is on.',
    );
    expect(FALLBACK_HELP).toMatch(/^Off \(default\)/);
  });
});

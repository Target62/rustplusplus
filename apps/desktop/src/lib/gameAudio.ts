/**
 * SEC-301 (ADR-0013 amendment 2): what the player is told about how game audio is captured,
 * from `RecorderStatus.game_audio_mode`.
 *
 * * `process_loopback`: game-only capture, nothing to say.
 * * `system_loopback` (opt-in fallback) and `unknown` (a mode from a newer recorder, treated the
 *   same way): the Game track carries every app's sound, so a persistent warning.
 * * `unavailable`: game-only capture is not supported and the fallback is off, so clips have no
 *   game audio. An info notice that says how to turn the fallback on and what that means.
 * * absent / `null`: no Game source is running, nothing to say.
 */
import type { GameAudioMode } from './contracts';

/** The label of the opt-in setting, quoted by the notices. */
export const FALLBACK_LABEL = 'Record all system audio if game-only capture is unavailable';

/**
 * SEC-301 help text for the opt-in fallback. Must keep the phrase "captures every app's sound,
 * including voice chat" (ADR-0013 amendment 2).
 */
export const FALLBACK_HELP =
  "Off (default): on a PC where game-only capture isn't supported (it needs Windows 10 version 2004 or later), clips have no game audio. On: CSL Capture records everything your PC plays instead, which captures every app's sound, including voice chat. Clips recorded this way are treated like voice clips: their game audio is removed from uploads unless “Upload voice tracks” is on.";

export interface GameAudioNotice {
  tone: 'warn' | 'info';
  title: string;
  body: string;
}

export const WHOLE_PC_WARNING =
  "Game audio is being recorded from your whole PC, including voice chat. It won't be uploaded unless you allow voice uploads.";

export const UNAVAILABLE_NOTICE =
  `Game-only capture isn't supported on this PC (it needs Windows 10 version 2004 or later), so ` +
  `your clips have no game audio. To record it anyway, turn on “${FALLBACK_LABEL}” in ` +
  `Settings → Audio. That records every app's sound, including voice chat, so those clips' ` +
  `game audio is only uploaded if “Upload voice tracks” is on.`;

/** Whether `mode` means the Game track may carry voice (fail closed for unknown modes). */
export function gameAudioIsWholePc(mode: GameAudioMode | null | undefined): boolean {
  return mode != null && mode !== 'process_loopback' && mode !== 'unavailable';
}

export function gameAudioNotice(mode: GameAudioMode | null | undefined): GameAudioNotice | null {
  if (mode == null || mode === 'process_loopback') return null;
  if (mode === 'unavailable') {
    return { tone: 'info', title: "Game audio isn't being recorded", body: UNAVAILABLE_NOTICE };
  }
  return { tone: 'warn', title: 'Game audio includes voice chat', body: WHOLE_PC_WARNING };
}

/** Short value for the recorder details list (Settings → About). */
export function gameAudioModeLabel(mode: GameAudioMode | null | undefined): string {
  if (mode == null) return 'Not running';
  if (mode === 'process_loopback') return 'Game only';
  if (mode === 'unavailable') return 'Not recorded (unsupported on this PC)';
  return 'Whole PC, including voice chat';
}

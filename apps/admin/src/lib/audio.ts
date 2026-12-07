import type { AudioRole, AudioTrackInfo } from '../api/contracts';

export const AUDIO_ROLE_LABEL: Record<AudioRole, string> = {
  mix: 'Mix',
  game: 'Game',
  voice: 'Voice',
  microphone: 'Microphone',
};

const isPersonal = (r: AudioRole) => r === 'voice' || r === 'microphone';

/**
 * SEC-201: whether a track may carry other people's voice or the player's microphone.
 * Voice and microphone tracks always do. A mix does when its `sources` include one of them, or
 * when `sources` is absent (older clips: the mix composition is unknown, so assume the worst).
 * Game tracks do not.
 */
export function mayContainVoice(t: Pick<AudioTrackInfo, 'role' | 'sources'>): boolean {
  if (isPersonal(t.role)) return true;
  if (t.role === 'mix') return t.sources == null || t.sources.some(isPersonal);
  return false;
}

/** Human text for a track's `sources`; `null` when the field is absent. */
export function describeSources(t: Pick<AudioTrackInfo, 'sources'>): string | null {
  if (t.sources == null) return null;
  return t.sources.length === 0 ? 'none' : t.sources.map((s) => AUDIO_ROLE_LABEL[s]).join(', ');
}

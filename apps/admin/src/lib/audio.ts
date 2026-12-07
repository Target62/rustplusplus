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
 * Mirrors `AudioTrackInfo::may_contain_private_audio` in csl-contracts:
 * voice and microphone tracks always do, whatever `sources` says (SEC-313); any track whose
 * `sources` include voice or microphone does, e.g. a Game track recorded from the whole PC
 * (SEC-301, `sources: ["game","voice"]`) (SEC-306); a mix without `sources` does (older clips:
 * the mix composition is unknown, so assume the worst).
 */
export function mayContainVoice(t: Pick<AudioTrackInfo, 'role' | 'sources'>): boolean {
  if (isPersonal(t.role)) return true;
  if (t.sources != null) return t.sources.some(isPersonal);
  return t.role === 'mix';
}

/** Human text for a track's `sources`; `null` when the field is absent. */
export function describeSources(t: Pick<AudioTrackInfo, 'sources'>): string | null {
  if (t.sources == null) return null;
  return t.sources.length === 0 ? 'none' : t.sources.map((s) => AUDIO_ROLE_LABEL[s]).join(', ');
}

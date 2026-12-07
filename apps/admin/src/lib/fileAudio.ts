/** SEC-305: plain-English reading of the server's own audio check of an uploaded file. */
import type { AdminClipItem, FileAudioCheck } from '../api/contracts';

/**
 * What the desktop declared. `contains_private_audio` on the item is the effective flag
 * (declared OR found), so the declared value is that flag unless the file alone raised it
 * (`declared_understates`).
 */
export function declaredPrivateAudio(
  item: Pick<AdminClipItem, 'contains_private_audio' | 'file_audio_check'>,
): boolean {
  if (item.file_audio_check?.declared_understates) return false;
  return item.contains_private_audio === true;
}

export interface FileAudioSummary {
  /** "Found in file" wording. */
  found: string;
  /** Short reason, only when the file could not be read. */
  reason: string | null;
  /** Plain-English explanation. */
  detail: string;
}

const UNREADABLE: Record<
  Exclude<FileAudioCheck['outcome'], 'checked'>,
  { reason: string; detail: string }
> = {
  beyond_scan_limit: {
    reason: 'not a fast-start file',
    detail:
      "The file's metadata sits too far into the file for the quick check, so its audio tracks were not read.",
  },
  no_moov: {
    reason: 'no track metadata',
    detail: 'The file has no track metadata, so its audio tracks could not be read.',
  },
  truncated: {
    reason: 'file cut off',
    detail: 'The file ends part-way through its metadata, so its audio tracks could not be read.',
  },
  malformed: {
    reason: 'invalid file structure',
    detail: 'The file structure is invalid, so its audio tracks could not be read.',
  },
  unknown: {
    reason: 'unrecognised result',
    detail: 'The server reported a check result this dashboard does not recognise.',
  },
};

export function summariseFileAudioCheck(c: FileAudioCheck): FileAudioSummary {
  if (c.outcome !== 'checked') {
    const u = UNREADABLE[c.outcome];
    // An unknown outcome may still carry a flag: use it as given.
    if (c.outcome === 'unknown' && c.contains_private_audio != null) {
      return {
        found: c.contains_private_audio ? 'voice or mic' : 'game only',
        reason: null,
        detail: `${u.detail} The flag it sent is shown as given.`,
      };
    }
    return { found: "couldn't check", reason: u.reason, detail: u.detail };
  }
  if (c.unrecognised_tracks > 0) {
    const n = c.unrecognised_tracks;
    return {
      found: `unrecognised track${n === 1 ? '' : 's'}`,
      reason: null,
      detail: `${n} audio track${n === 1 ? ' has' : 's have'} a name the recorder does not produce, so ${n === 1 ? 'it is' : 'they are'} treated as possible voice or mic audio.`,
    };
  }
  if (c.contains_private_audio === true) {
    return {
      found: 'voice or mic',
      reason: null,
      detail: 'At least one audio track in the file is a voice, microphone or whole-PC mix.',
    };
  }
  return {
    found: 'game only',
    reason: null,
    detail: 'Every audio track in the file is recognised and game-only.',
  };
}

/**
 * SEC-305: plain-English reading of the server's check of the audio track labels an uploaded
 * file carries. The labels are written by the client, so the check cannot prove what audio is in
 * the file (R-02); wording says "labels" throughout.
 */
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

/**
 * R-02: the labels could not be read (outcome present and not `checked`) while the declared
 * flag is clean. Absent check is not flagged.
 */
export function labelsUnreadable(
  item: Pick<AdminClipItem, 'contains_private_audio' | 'file_audio_check'>,
): boolean {
  const c = item.file_audio_check;
  return c != null && c.outcome !== 'checked' && !declaredPrivateAudio(item);
}

/** R-09: shown for clips with no check result (older uploads, or not verified). */
export const NOT_CHECKED_NOTE =
  'Uploaded before this check existed or not yet verified; an operator can recheck older clips.';

export interface FileAudioSummary {
  /** "Labels in file" wording. */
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
    reason: 'track metadata too large',
    detail:
      "The file's track metadata is larger than 16 MiB or has no stated length, so its labels were not read.",
  },
  no_moov: {
    reason: 'no track metadata',
    detail: 'The file has no top-level track metadata, so its labels could not be read.',
  },
  truncated: {
    reason: 'file cut off',
    detail: 'The file ends part-way through a section, so its labels could not be read.',
  },
  malformed: {
    reason: 'invalid or unusual structure',
    detail:
      'The file structure is invalid or unusual (for example no tracks, no video track, or a repeated section), so its labels could not be read.',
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
        found: c.contains_private_audio ? 'voice or mic labels' : 'game-only labels',
        reason: null,
        detail: `${u.detail} The flag it sent is shown as given.`,
      };
    }
    return { found: 'labels unreadable', reason: u.reason, detail: u.detail };
  }
  if (c.unrecognised_tracks > 0) {
    const n = c.unrecognised_tracks;
    return {
      found: `unrecognised label${n === 1 ? '' : 's'}`,
      reason: null,
      detail: `${n} audio track${n === 1 ? ' has' : 's have'} a label the recorder does not produce, so ${n === 1 ? 'it is' : 'they are'} treated as possible voice or mic audio.`,
    };
  }
  if (c.contains_private_audio === true) {
    return {
      found: 'voice or mic labels',
      reason: null,
      detail:
        'At least one audio track in the file is labelled as a voice, microphone or whole-PC mix.',
    };
  }
  return {
    found: 'game-only labels',
    reason: null,
    detail: 'Every audio track label in the file is recognised and game-only.',
  };
}

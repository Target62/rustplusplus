/**
 * Player-facing meaning of an upload's state beyond its `UploadStatus` (F-35, F-41).
 *
 * Inputs: the clip's `UploadStatus` and, when the core reported one, its {@link UploadDetail}
 * (`app://upload-detail`). The API `reason` comes from the detail, or from the `(reason: x)`
 * suffix the core keeps in `Failed.error` (it survives restarts; the detail does not).
 */
import type { ApiReason, UnixMillis, UploadDetail, UploadStatus } from './contracts';
import { formatBytes, formatDateTime, formatRelative, formatTime } from './format';

export type UploadIssueKind =
  /** Server at upload capacity: a wait, not a failure. */
  | 'capacity'
  | 'not_mp4'
  | 'quota_exceeded'
  | 'daily_upload_cap'
  | 'quarantined'
  /** The session ended while uploading (logout, revocation). */
  | 'signed_out'
  /** A reason this build does not know. */
  | 'unknown_reason'
  /** No reason: network or server trouble. */
  | 'failed';

export interface UploadIssue {
  kind: UploadIssueKind;
  /** The queue resolves it on its own; shown as a waiting state, not as a failure. */
  waiting: boolean;
  /** Short badge label. */
  label: string;
  /** One or two plain sentences for the player. */
  message: string;
  /** Whether a manual retry can help (Retry is disabled otherwise). */
  canRetry: boolean;
  /** `danger`: permanent; `warn`: needs time or the player; `info`: waiting. */
  tone: 'danger' | 'warn' | 'info';
  /** Raw reason / error text for the "Details" disclosure, when there is something to add. */
  details: string | null;
}

const KNOWN: readonly ApiReason[] = [
  'not_mp4',
  'quota_exceeded',
  'daily_upload_cap',
  'upload_capacity',
  'quarantined',
];

export function isKnownReason(reason: string): reason is ApiReason {
  return (KNOWN as readonly string[]).includes(reason);
}

/** The `(reason: x)` suffix of a `Failed.error` (last one wins), or `null`. */
export function reasonFromError(error: string): string | null {
  const at = error.lastIndexOf('(reason: ');
  if (at < 0) return null;
  const rest = error.slice(at + '(reason: '.length);
  const end = rest.indexOf(')');
  const reason = end < 0 ? '' : rest.slice(0, end).trim();
  return reason === '' ? null : reason;
}

/**
 * Best effort: the backend's quota messages say "… X of Y bytes … (tier tier)". The typed
 * `limit_bytes`/`tier` are not carried by the uploader yet (see the agent report).
 */
export function quotaFromError(error: string): { limitBytes: number | null; tier: string | null } {
  const limit = /\bof (\d+) bytes\b/.exec(error);
  const tier = /\((\w+) tier\)/.exec(error);
  return {
    limitBytes: limit?.[1] !== undefined ? Number(limit[1]) : null,
    tier: tier?.[1] ?? null,
  };
}

const SIGNED_OUT = /\b(unauthorized|auth error|not signed in)\b/i;

/** "in 12 minutes" / "at 14:32" / "on 8 Dec, 09:10"; "shortly" for the next ~minute. */
export function retryWhen(at: UnixMillis, now: number): string {
  const ms = at - now;
  if (ms < 60_000) return 'shortly';
  if (ms < 3_600_000) return formatRelative(at, now);
  const sameDay = new Date(at).toDateString() === new Date(now).toDateString();
  return sameDay ? `at ${formatTime(at)}` : `on ${formatDateTime(at)}`;
}

function limitText(error: string, per: string): string {
  const { limitBytes, tier } = quotaFromError(error);
  if (limitBytes === null) return '';
  const tierText = tier ? ` on the ${tier} tier` : '';
  return ` (${formatBytes(limitBytes)}${per}${tierText})`;
}

/** What to tell the player about this upload, or `null` when the status says it all. */
export function describeUpload(
  status: UploadStatus,
  detail: UploadDetail | undefined,
  now: number = Date.now(),
): UploadIssue | null {
  if ((status.type === 'queued' || status.type === 'uploading') && detail?.waiting_for_capacity) {
    return capacity(null, now);
  }
  if (status.type !== 'failed') return null;

  const reason = detail?.reason ?? reasonFromError(status.error);
  const retryAt = detail?.retry_after_at ?? null;
  const raw = reason ? `reason: ${reason} · ${status.error}` : status.error;
  switch (reason) {
    case 'upload_capacity':
      return capacity(retryAt, now);
    case 'not_mp4':
      return {
        kind: 'not_mp4',
        waiting: false,
        label: 'Not a valid video',
        message:
          "This file isn't a valid video, so CSL Capture cloud rejected it. It will not be retried.",
        canRetry: false,
        tone: 'danger',
        details: raw,
      };
    case 'quarantined':
      return {
        kind: 'quarantined',
        waiting: false,
        label: 'Quarantined',
        message:
          "Upload rejected: the uploaded content didn't match this clip's fingerprint, so CSL " +
          'Capture cloud removed it. It will not be retried. The clip is still on this PC.',
        canRetry: false,
        tone: 'danger',
        details: raw,
      };
    case 'quota_exceeded':
      return {
        kind: 'quota_exceeded',
        waiting: false,
        label: 'Storage full',
        message: `Your CSL Capture cloud storage is full${limitText(status.error, '')}. Free up space in your cloud library, then retry.`,
        canRetry: true,
        tone: 'warn',
        details: raw,
      };
    case 'daily_upload_cap':
      return {
        kind: 'daily_upload_cap',
        waiting: false,
        label: 'Daily limit reached',
        message: `You hit today's upload limit${limitText(status.error, ' per 24 h')}. It retries automatically ${retryAt !== null ? retryWhen(retryAt, now) : 'later'}.`,
        canRetry: true,
        tone: 'warn',
        details: raw,
      };
    case null:
      break;
    default:
      return {
        kind: 'unknown_reason',
        waiting: false,
        label: 'Upload failed',
        message: `CSL Capture cloud refused this upload.${status.retryable ? ' It retries automatically.' : ''}`,
        canRetry: status.retryable,
        tone: status.retryable ? 'warn' : 'danger',
        details: raw,
      };
  }

  if (SIGNED_OUT.test(status.error)) {
    return {
      kind: 'signed_out',
      waiting: false,
      label: 'Logged out',
      message: 'The upload stopped because you were logged out. Login with Steam, then retry.',
      canRetry: true,
      tone: 'warn',
      details: status.error,
    };
  }
  return {
    kind: 'failed',
    waiting: false,
    label: 'Upload failed',
    message: status.retryable
      ? 'The connection or the server had a problem. CSL Capture retries automatically.'
      : 'The upload could not finish.',
    canRetry: status.retryable,
    tone: status.retryable ? 'warn' : 'danger',
    details: status.error,
  };
}

function capacity(retryAt: UnixMillis | null, now: number): UploadIssue {
  const when = retryAt !== null ? ` Next try ${retryWhen(retryAt, now)}.` : '';
  return {
    kind: 'capacity',
    waiting: true,
    label: 'Waiting for capacity',
    message: `Waiting for upload capacity: CSL Capture cloud is busy. Your upload continues automatically.${when}`,
    canRetry: true,
    tone: 'info',
    details: null,
  };
}

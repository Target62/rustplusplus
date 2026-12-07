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
  /** SEC-302: queued while another account was signed in; it never uploads into this one. */
  | 'other_account'
  /** SEC-302: queued by an older build (owner not recorded); held until the player resumes it. */
  | 'owner_unknown'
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
 * Best effort: the backend's quota messages say "… X of Y bytes … (tier tier)". Used when the
 * typed `limit_bytes`/`tier` of the {@link UploadDetail} are not there (e.g. after a restart:
 * the error text is kept in the library, the detail is not).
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

/** The limit and tier the server sent: typed in the detail (F-59), else from its message. */
function quotaOf(
  detail: UploadDetail | undefined,
  error: string,
): { limitBytes: number | null; tier: string | null } {
  const fromText = quotaFromError(error);
  return {
    limitBytes: detail?.limit_bytes ?? fromText.limitBytes,
    tier: detail?.tier ?? fromText.tier,
  };
}

/** " (5.0 GB per 24 h on the player tier)", or "" when the server named no limit. */
function limitText(detail: UploadDetail | undefined, error: string, per: string): string {
  const { limitBytes, tier } = quotaOf(detail, error);
  if (limitBytes === null) return '';
  const tierText = tier ? ` on the ${tier} tier` : '';
  return ` (${formatBytes(limitBytes)}${per}${tierText})`;
}

/**
 * When the queue tries again on its own (F-59, `next_retry_at`). `undefined`: not known (no
 * detail, e.g. after a restart). `null`: nothing is scheduled (automatic retries are used up),
 * so only a manual retry starts the upload again.
 */
function autoRetryAt(detail: UploadDetail | undefined): UnixMillis | null | undefined {
  return detail === undefined ? undefined : detail.next_retry_at;
}

/** " It retries automatically at 14:05." when a retry is scheduled, else "". */
function autoRetryText(at: UnixMillis | null | undefined, now: number): string {
  return typeof at === 'number' ? ` It retries automatically ${retryWhen(at, now)}.` : '';
}

/** What to tell the player about this upload, or `null` when the status says it all. */
export function describeUpload(
  status: UploadStatus,
  detail: UploadDetail | undefined,
  now: number = Date.now(),
): UploadIssue | null {
  // SEC-302: the core holds uploads that the signed-in account did not queue, whatever
  // their status was.
  if (status.type !== 'uploaded' && detail?.reason === 'other_account') {
    return {
      kind: 'other_account',
      waiting: false,
      label: 'Another account',
      message:
        'This upload was queued while another account was signed in, so it will not upload to ' +
        'your account. Cancel it, then upload the clip again to send it with your account.',
      canRetry: false,
      tone: 'warn',
      details: null,
    };
  }
  // SEC-315: queued by an earlier version that did not record the account. Resuming asks the
  // player to confirm, by name, that it goes to their account (AdoptUploadDialog).
  if (status.type !== 'uploaded' && detail?.reason === 'owner_unknown') {
    return {
      kind: 'owner_unknown',
      waiting: false,
      label: 'Confirm account',
      message:
        'This upload was queued before accounts were tracked, so CSL Capture does not know ' +
        'whose it is. Resume it to confirm that it goes to your account, or cancel it.',
      canRetry: true,
      tone: 'info',
      details: null,
    };
  }
  if ((status.type === 'queued' || status.type === 'uploading') && detail?.waiting_for_capacity) {
    return capacity(detail.next_retry_at, now);
  }
  if (status.type !== 'failed') return null;

  const reason = detail?.reason ?? reasonFromError(status.error);
  const retryAt = detail?.retry_after_at ?? null;
  const autoAt = autoRetryAt(detail);
  const raw = reason ? `reason: ${reason} · ${status.error}` : status.error;
  switch (reason) {
    case 'upload_capacity':
      if (autoAt === null) {
        return {
          kind: 'capacity',
          waiting: false,
          label: 'Cloud busy',
          message: `CSL Capture cloud was busy for too long, so the upload stopped. Retry it ${retryAt !== null ? retryWhen(retryAt, now) : 'later'}.`,
          canRetry: true,
          tone: 'warn',
          details: raw,
        };
      }
      return capacity(autoAt ?? retryAt, now);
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
        message: `Your CSL Capture cloud storage is full${limitText(detail, status.error, '')}. Free up space in your cloud library, then retry.`,
        canRetry: true,
        tone: 'warn',
        details: raw,
      };
    case 'daily_upload_cap':
      return {
        kind: 'daily_upload_cap',
        waiting: false,
        label: 'Daily limit reached',
        message: `You hit today's upload limit${limitText(detail, status.error, ' per 24 h')}.${dailyCapRetry(autoAt, retryAt, now)}`,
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
        message: `CSL Capture cloud refused this upload.${
          autoAt === undefined
            ? status.retryable
              ? ' It retries automatically.'
              : ''
            : autoRetryText(autoAt, now)
        }`,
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
    message: !status.retryable
      ? 'The upload could not finish.'
      : autoAt === undefined
        ? 'The connection or the server had a problem. CSL Capture retries automatically.'
        : autoAt === null
          ? 'The connection or the server had a problem. Automatic retries are used up: use Retry to try again.'
          : `The connection or the server had a problem. CSL Capture retries automatically ${retryWhen(autoAt, now)}.`,
    canRetry: status.retryable,
    tone: status.retryable ? 'warn' : 'danger',
    details: status.error,
  };
}

/**
 * Daily cap: the queue waits for the server's `Retry-After` on its own while it has automatic
 * retries left. When they are used up, say when a manual retry can work instead.
 */
function dailyCapRetry(
  autoAt: UnixMillis | null | undefined,
  retryAt: UnixMillis | null,
  now: number,
): string {
  if (typeof autoAt === 'number') return autoRetryText(autoAt, now);
  const when = retryAt !== null ? retryWhen(retryAt, now) : 'later';
  // No detail (e.g. after a restart): the queue's plan is not known here.
  if (autoAt === undefined) return ` It retries automatically ${when}.`;
  return ` Retry it ${when}.`;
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

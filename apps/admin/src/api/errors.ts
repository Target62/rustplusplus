import { apiErrorCode, type ApiErrorCode } from './contracts';

export type ApiErrorKind = 'http' | 'network' | 'decode' | 'aborted';

/** Every failure of the API client surfaces as this error (never a raw fetch/Decode error). */
export class ApiRequestError extends Error {
  constructor(
    public readonly kind: ApiErrorKind,
    /** HTTP status, 0 for network/decode/abort. */
    public readonly status: number,
    /** Machine code from `ApiError.code`, or `network`, `decode_error`, `aborted`, `http_<status>`. */
    public readonly code: string,
    message: string,
    public readonly retryAfterS: number | null = null,
    /** Extra response body (e.g. `existing` on a 409). */
    public readonly body?: unknown,
  ) {
    super(message);
    this.name = 'ApiRequestError';
  }

  get isUnauthorized(): boolean {
    return this.status === 401;
  }
  get isForbidden(): boolean {
    return this.status === 403;
  }
  /** Typed view of `code` (unknown codes collapse to `unknown`, ADR-0011). */
  get errorCode(): ApiErrorCode {
    return apiErrorCode(this.code);
  }
  /**
   * 405, or a 404 without the API's own `not_found` body (an unrouted path on an older backend).
   * A real "no such resource" answer carries `code: not_found` and is NOT unsupported.
   */
  get isUnsupported(): boolean {
    return this.status === 405 || (this.status === 404 && this.code !== 'not_found');
  }
  get isRateLimited(): boolean {
    return this.status === 429;
  }
  /** Optional machine `reason` of the error body (API.md §1, e.g. `quarantined`). */
  get reason(): string | null {
    const b = this.body;
    if (typeof b !== 'object' || b === null || !('reason' in b)) return null;
    return typeof b.reason === 'string' ? b.reason : null;
  }
  /** Offending request field of a 400 `validation_failed` body (API.md §1), if named. */
  get field(): string | null {
    const b = this.body;
    if (typeof b !== 'object' || b === null || !('field' in b)) return null;
    return typeof b.field === 'string' ? b.field : null;
  }
  /** 409 `reason: quarantined`: the clip's file failed the server's SHA-256 check (T2.9). */
  get isQuarantined(): boolean {
    return this.status === 409 && this.reason === 'quarantined';
  }
}

export const QUARANTINED_MESSAGE =
  "This clip is quarantined: its uploaded file didn't match the SHA-256 fingerprint the player's " +
  'app declared, so CSL Capture cloud deleted it. It cannot be played or downloaded.';

export function isApiError(e: unknown): e is ApiRequestError {
  return e instanceof ApiRequestError;
}

/** Human readable message for toasts and error states. */
export function describeError(e: unknown): string {
  if (e instanceof ApiRequestError) {
    // Refresh timeout or 408: the outcome is unknown, so the session is kept and retried later.
    if (e.status === 408 || e.code === 'timeout') {
      return 'Connection problem, retrying later.';
    }
    if (e.isQuarantined) return QUARANTINED_MESSAGE;
    switch (e.code) {
      case 'network':
        return 'Cannot reach the CSL Capture API. Check your connection and retry.';
      case 'forbidden':
        return 'You do not have permission to do that.';
      case 'reauth_required':
        return 'This action needs a recent sign-in. Sign in again, then retry.';
      case 'unauthorized':
        return 'Your session has expired. Please sign in again.';
      case 'rate_limited':
        return `Too many requests${e.retryAfterS ? `, retry in ${e.retryAfterS}s` : ''}.`;
      case 'duplicate_clip':
        return 'A clip with the same content is already registered.';
      case 'decode_error':
        return 'The server sent an unexpected response (API/contract mismatch).';
      default:
        return e.message || `Request failed (${e.status})`;
    }
  }
  return e instanceof Error ? e.message : 'Unexpected error';
}

export const NOT_SUPPORTED_MESSAGE =
  'This backend is older than the console and does not support this action yet. Update the CSL Capture API.';

/** Like {@link describeError}, but explains 404/405 from new endpoints (older backend). */
export function describeMutationError(e: unknown): string {
  if (e instanceof ApiRequestError && e.isUnsupported) {
    return NOT_SUPPORTED_MESSAGE;
  }
  return describeError(e);
}

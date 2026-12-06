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
  get isRateLimited(): boolean {
    return this.status === 429;
  }
}

export function isApiError(e: unknown): e is ApiRequestError {
  return e instanceof ApiRequestError;
}

/** Human readable message for toasts and error states. */
export function describeError(e: unknown): string {
  if (e instanceof ApiRequestError) {
    switch (e.code) {
      case 'network':
        return 'Cannot reach the CSL Capture API. Check your connection and retry.';
      case 'forbidden':
        return 'You do not have permission to do that.';
      case 'unauthorized':
        return 'Your session has expired. Please sign in again.';
      case 'rate_limited':
        return `Too many requests${e.retryAfterS ? `, retry in ${e.retryAfterS}s` : ''}.`;
      case 'decode_error':
        return 'The server sent an unexpected response (API/contract mismatch).';
      default:
        return e.message || `Request failed (${e.status})`;
    }
  }
  return e instanceof Error ? e.message : 'Unexpected error';
}

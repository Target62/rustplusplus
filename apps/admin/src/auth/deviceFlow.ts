import type { DeviceAuthStart, DeviceTokenResponse, TokenPair } from '../api/contracts';
import { ApiRequestError } from '../api/errors';

export type DeviceFlowResult =
  | { status: 'complete'; tokens: TokenPair }
  | { status: 'denied' }
  | { status: 'expired' }
  | { status: 'aborted' };

export interface DeviceFlowDeps {
  poll: (deviceCode: string, signal: AbortSignal) => Promise<DeviceTokenResponse>;
  /** Resolves after `ms`, or early (rejecting nothing) when aborted. */
  sleep: (ms: number, signal: AbortSignal) => Promise<void>;
  now: () => number;
  /** Called before each wait with the delay about to be applied (for UI hints/tests). */
  onWait?: (ms: number, reason: 'interval' | 'slow_down' | 'rate_limited' | 'network') => void;
}

const MAX_NETWORK_FAILURES = 8;
const MAX_INTERVAL_MS = 60_000;

export function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) return resolve();
    const t = setTimeout(done, ms);
    function done() {
      clearTimeout(t);
      signal.removeEventListener('abort', done);
      resolve();
    }
    signal.addEventListener('abort', done);
  });
}

/**
 * Polls `POST /v1/auth/device/token` until approval, denial, expiry or abort.
 *  - 200 `{status:"slow_down", interval_s}`: adopt `interval_s` permanently (ADR-0011).
 *  - legacy 429 `slow_down`: the NEW interval is in `Retry-After`; adopt it permanently.
 *  - 429 `rate_limited` (or any other 429): honour `Retry-After`, otherwise double (cap 60 s).
 *  - network errors: exponential backoff x1.5 (cap 30 s), give up after 8 consecutive failures.
 */
export async function pollDeviceFlow(
  start: DeviceAuthStart,
  deps: DeviceFlowDeps,
  signal: AbortSignal,
): Promise<DeviceFlowResult> {
  const isAborted = () => signal.aborted;
  const baseMs = Math.max(1, start.poll_interval_s) * 1000;
  let intervalMs = baseMs;
  const deadline = deps.now() + start.expires_in_s * 1000;
  let netFailures = 0;
  let nextDelay = intervalMs;
  let reason: 'interval' | 'slow_down' | 'rate_limited' | 'network' = 'interval';

  for (;;) {
    deps.onWait?.(nextDelay, reason);
    await deps.sleep(nextDelay, signal);
    if (isAborted()) return { status: 'aborted' };
    if (deps.now() >= deadline) return { status: 'expired' };
    try {
      const r = await deps.poll(start.device_code, signal);
      netFailures = 0;
      if (r.status === 'complete') return { status: 'complete', tokens: r.tokens };
      if (r.status === 'denied') return { status: 'denied' };
      if (r.status === 'expired') return { status: 'expired' };
      if (r.status === 'slow_down') {
        // HTTP 200 `{status:"slow_down", interval_s}`: adopt the server's interval permanently.
        intervalMs = Math.min(MAX_INTERVAL_MS, Math.max(intervalMs, r.interval_s * 1000));
        nextDelay = intervalMs;
        reason = 'slow_down';
        continue;
      }
      nextDelay = intervalMs;
      reason = 'interval';
    } catch (e) {
      if (isAborted()) return { status: 'aborted' };
      if (!(e instanceof ApiRequestError)) throw e;
      if (e.kind === 'aborted') return { status: 'aborted' };
      if (e.status === 429) {
        const ra = e.retryAfterS !== null ? e.retryAfterS * 1000 : null;
        if (e.code === 'slow_down') {
          intervalMs = Math.min(MAX_INTERVAL_MS, Math.max(ra ?? 0, intervalMs + 5000));
          nextDelay = intervalMs;
          reason = 'slow_down';
        } else {
          nextDelay = Math.min(MAX_INTERVAL_MS, Math.max(ra ?? 0, intervalMs * 2));
          reason = 'rate_limited';
        }
      } else if (e.kind === 'network' || e.status >= 500) {
        netFailures += 1;
        if (netFailures >= MAX_NETWORK_FAILURES) throw e;
        nextDelay = Math.min(30_000, Math.round(intervalMs * 1.5 ** netFailures));
        reason = 'network';
      } else {
        throw e;
      }
    }
  }
}

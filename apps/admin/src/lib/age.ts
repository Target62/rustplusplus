/** An unverified upload older than this means the SHA-256 verifier is not keeping up (T2.15). */
export const SHA256_PENDING_WARN_MS = 60 * 60 * 1000;

export function isPendingStale(
  oldestPendingAt: number | null | undefined,
  now = Date.now(),
): boolean {
  return oldestPendingAt != null && now - oldestPendingAt > SHA256_PENDING_WARN_MS;
}

/** `1h 05m`, `42m`, `3d 4h`; never negative. */
export function formatAge(ms: number): string {
  const m = Math.floor(Math.max(0, ms) / 60_000);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${String(m % 60).padStart(2, '0')}m`;
  return `${Math.floor(h / 24)}d ${h % 24}h`;
}

import type { TokenPair } from './contracts';

/**
 * Cross-tab refresh coordination (F-70, ADR-0017 client rules, RC-10).
 *
 * A duplicated browser tab copies `sessionStorage`, so two tabs hold the same single-use refresh
 * token; the second one to refresh would trip reuse detection and sign everyone out. The server's
 * retry window cannot cover this (ADR-0017 condition (g)), so the tabs coordinate:
 *  - Web Locks (`navigator.locks`), named by SHA-256 of the refresh token: one tab refreshes.
 *  - `BroadcastChannel('csl-admin-auth')`: the refreshing tab sends `{ key, pair }` where `key` is
 *    SHA-256 of the OLD token (never the token itself). Only a tab whose current refresh token
 *    hashes to `key` adopts the pair.
 *
 * Fallback: if Web Locks, BroadcastChannel or `crypto.subtle` is missing, {@link
 * browserCoordination} returns nothing and only in-tab single flight applies (a duplicated tab then
 * behaves as before this change). Locks are never enabled without a channel, because a waiting tab
 * could not receive the pair and would refresh with an already rotated token.
 */
export interface CrossTabLock {
  /**
   * Runs `fn` holding the named lock. `waited` is true when another holder had to finish first.
   * The returned promise settles when `fn` does, but the lock is kept for `holdAfterMs` more, so a
   * tab that asks just after a refresh is queued (waited = true) and sees the broadcast first.
   */
  run<T>(name: string, fn: (waited: boolean) => Promise<T>, holdAfterMs?: number): Promise<T>;
}

export interface CrossTabChannel {
  post(msg: { key: string; pair: TokenPair }): void;
  /** Returns an unsubscribe function. */
  subscribe(fn: (msg: unknown) => void): () => void;
}

export interface RefreshCoordination {
  locks?: CrossTabLock;
  channel?: CrossTabChannel;
  sha256hex?: (s: string) => Promise<string>;
  /** Pause after waiting on the lock so the holder's broadcast can arrive. Default 250 ms. */
  handoverWaitMs?: number;
  /** How long the refreshing tab keeps the lock after broadcasting. Default 500 ms. */
  handoverHoldMs?: number;
}

export const CHANNEL_NAME = 'csl-admin-auth';

export async function sha256hex(s: string): Promise<string> {
  const d = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(s));
  return Array.from(new Uint8Array(d), (b) => b.toString(16).padStart(2, '0')).join('');
}

/** Real browser wiring; empty (in-tab only) when the platform lacks the APIs. */
export function browserCoordination(): RefreshCoordination {
  // Optional on older browsers and non-secure contexts, whatever the DOM typings promise.
  const g = globalThis as {
    navigator?: { locks?: LockManager };
    BroadcastChannel?: typeof BroadcastChannel;
    crypto?: { subtle?: SubtleCrypto };
  };
  const lm = g.navigator?.locks;
  if (!lm || !g.BroadcastChannel || !g.crypto?.subtle) return {};
  const bc = new g.BroadcastChannel(CHANNEL_NAME);
  return {
    sha256hex,
    channel: {
      post: (m) => bc.postMessage(m),
      subscribe: (fn) => {
        const h = (e: MessageEvent<unknown>) => fn(e.data);
        bc.addEventListener('message', h);
        return () => bc.removeEventListener('message', h);
      },
    },
    locks: {
      run<T>(name: string, fn: (waited: boolean) => Promise<T>, holdAfterMs = 0): Promise<T> {
        return new Promise<T>((resolve, reject) => {
          const body = async (waited: boolean) => {
            try {
              resolve(await fn(waited));
            } catch (e) {
              reject(e instanceof Error ? e : new Error(String(e)));
            }
            if (holdAfterMs > 0) await new Promise<void>((r) => setTimeout(r, holdAfterMs));
          };
          // Try without waiting first so we know whether another tab held the lock.
          lm.request(name, { ifAvailable: true }, async (lock) => {
            if (!lock) return false;
            await body(false);
            return true;
          })
            .then((got) => (got ? undefined : lm.request(name, () => body(true))))
            .catch((e: unknown) => reject(e instanceof Error ? e : new Error(String(e))));
        });
      },
    },
  };
}

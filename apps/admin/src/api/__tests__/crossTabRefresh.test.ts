import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../client';
import type { TokenPair } from '../contracts';
import { describeError, ApiRequestError } from '../errors';
import {
  sha256hex,
  type CrossTabChannel,
  type CrossTabLock,
  type RefreshCoordination,
} from '../refreshCoordination';
import { Session } from '../session';
import { jsonResponse, makeFetch, memoryStorage } from '../../test/harness';

const pairN = (n: number): TokenPair => ({
  access_token: `at${n}`,
  access_expires_at: Date.now() + 900_000,
  refresh_token: `rt${n}`,
});

/** One fake Web Locks manager + BroadcastChannel hub shared by every "tab" of a test. */
function makeBrowser() {
  const tails = new Map<string, Promise<unknown>>();
  const subs = new Set<{ id: number; fn: (m: unknown) => void }>();
  const posted: unknown[] = [];
  let next = 0;
  const locks: CrossTabLock = {
    run<T>(name: string, fn: (waited: boolean) => Promise<T>, hold = 0): Promise<T> {
      const prev = tails.get(name);
      const result = (prev ?? Promise.resolve()).then(
        () => fn(prev !== undefined),
        () => fn(true),
      );
      const tail = result
        .then(
          () => undefined,
          () => undefined,
        )
        .then(() => new Promise<void>((r) => setTimeout(r, hold)));
      tails.set(name, tail);
      void tail.then(() => {
        if (tails.get(name) === tail) tails.delete(name);
      });
      return result;
    },
  };
  function tab(): RefreshCoordination {
    const id = next++;
    const channel: CrossTabChannel = {
      post: (m) => {
        posted.push(JSON.parse(JSON.stringify(m)));
        for (const s of subs) if (s.id !== id) setTimeout(() => s.fn(m), 0);
      },
      subscribe: (fn) => {
        const s = { id, fn };
        subs.add(s);
        return () => subs.delete(s);
      },
    };
    return { locks, channel, sha256hex, handoverWaitMs: 30, handoverHoldMs: 20 };
  }
  return { tab, posted };
}

/** A rotating server: a refresh token works once; reuse is recorded. */
function makeServer() {
  let n = 0;
  const used = new Set<string>();
  const state = { network: 0, reuse: 0 };
  const { fetchImpl } = makeFetch((c) => {
    if (c.path !== '/v1/auth/refresh') return undefined;
    state.network += 1;
    const rt = (c.body as { refresh_token: string }).refresh_token;
    if (used.has(rt)) {
      state.reuse += 1;
      return jsonResponse(401, { code: 'unauthorized', message: 'reuse' });
    }
    used.add(rt);
    n += 1;
    return jsonResponse(200, pairN(n));
  });
  return { fetchImpl, state };
}

function makeTab(
  rt: string,
  coordination: RefreshCoordination,
  fetchImpl: typeof fetch,
  clientOpts: Partial<ConstructorParameters<typeof ApiClient>[0]> = {},
) {
  const storage = memoryStorage();
  storage.setItem('csl.admin.refresh', rt);
  const session = new Session(storage, undefined, coordination);
  const client = new ApiClient({ session, fetchImpl, ...clientOpts });
  return { session, client, refresh: () => session.refresh((t) => client.refreshTokens(t)) };
}

afterEach(() => vi.useRealTimers());

describe('cross-tab refresh (F-70)', () => {
  it('two tabs with the same token: one network refresh, both end with the new pair', async () => {
    const browser = makeBrowser();
    const server = makeServer();
    const a = makeTab('rt0', browser.tab(), server.fetchImpl);
    const b = makeTab('rt0', browser.tab(), server.fetchImpl);
    await Promise.all([a.refresh(), b.refresh()]);
    expect(server.state.network).toBe(1);
    expect(server.state.reuse).toBe(0);
    expect(a.session.refreshToken).toBe('rt1');
    expect(b.session.refreshToken).toBe('rt1');
    expect(a.session.accessToken).toBe('at1');
    expect(b.session.accessToken).toBe('at1');
  });

  it('within a tab, concurrent refreshes share one flight', async () => {
    const browser = makeBrowser();
    const server = makeServer();
    const a = makeTab('rt0', browser.tab(), server.fetchImpl);
    await Promise.all([a.refresh(), a.refresh(), a.refresh()]);
    expect(server.state.network).toBe(1);
  });

  it('broadcast carries the hash of the old token, never the token itself', async () => {
    const browser = makeBrowser();
    const server = makeServer();
    const a = makeTab('rt0', browser.tab(), server.fetchImpl);
    makeTab('rt0', browser.tab(), server.fetchImpl);
    await a.refresh();
    expect(browser.posted).toHaveLength(1);
    const msg = browser.posted[0] as { key: string; pair: TokenPair };
    expect(msg.key).toBe(await sha256hex('rt0'));
    expect(msg.pair.refresh_token).toBe('rt1');
    expect(JSON.stringify(browser.posted)).not.toContain('rt0');
  });

  it('a tab holding another session ignores the broadcast and keeps its token', async () => {
    const browser = makeBrowser();
    const server = makeServer();
    const a = makeTab('rt0', browser.tab(), server.fetchImpl);
    const other = makeTab('someone-else', browser.tab(), server.fetchImpl);
    await a.refresh();
    await new Promise((r) => setTimeout(r, 30));
    expect(other.session.refreshToken).toBe('someone-else');
    expect(other.session.accessToken).toBeNull();
  });

  it('ignores a malformed or foreign message', async () => {
    let deliver: (m: unknown) => void = () => undefined;
    const channel: CrossTabChannel = {
      post: () => undefined,
      subscribe: (fn) => {
        deliver = fn;
        return () => undefined;
      },
    };
    const session = new Session(memoryStorage(), undefined, { channel, sha256hex });
    session.setTokens(pairN(0));
    deliver({ key: 'nope', pair: pairN(9) });
    deliver({ key: await sha256hex('rt0'), pair: { bogus: true } });
    deliver(null);
    await new Promise((r) => setTimeout(r, 10));
    expect(session.refreshToken).toBe('rt0');
    deliver({ key: await sha256hex('rt0'), pair: pairN(5) });
    await vi.waitFor(() => expect(session.refreshToken).toBe('rt5'));
  });

  it('a tab whose pair was replaced before it gets the lock does not refresh', async () => {
    const browser = makeBrowser();
    const server = makeServer();
    const a = makeTab('rt0', browser.tab(), server.fetchImpl);
    const first = a.refresh();
    // Simulate an adopted pair landing while the refresh waits for the lock.
    a.session.setTokens(pairN(7));
    await first;
    expect(a.session.refreshToken).toBe('rt7');
    expect(server.state.network).toBe(0);
  });

  it('without locks/channel it falls back to in-tab single flight', async () => {
    const server = makeServer();
    const a = makeTab('rt0', {}, server.fetchImpl);
    await Promise.all([a.refresh(), a.refresh()]);
    expect(server.state.network).toBe(1);
    expect(a.session.refreshToken).toBe('rt1');
  });
});

describe('refresh timeout and 408 (ADR-0017 client rules)', () => {
  function flaky(first: () => Response | Promise<Response>) {
    let calls = 0;
    const tokens: string[] = [];
    const fetchImpl = (async (_u: RequestInfo | URL, init?: RequestInit) => {
      calls += 1;
      tokens.push((JSON.parse(init?.body as string) as { refresh_token: string }).refresh_token);
      if (calls === 1) return first();
      return jsonResponse(200, pairN(1));
    }) as typeof fetch;
    return { fetchImpl, tokens, calls: () => calls };
  }
  const sleep = () => Promise.resolve();

  it('flag off (default): 408 surfaces, no retry, token kept', async () => {
    const f = flaky(() => jsonResponse(408, { code: 'timeout', message: 'slow' }));
    const t = makeTab('rt0', {}, f.fetchImpl, { sleep });
    const err = await t.refresh().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiRequestError);
    expect((err as ApiRequestError).status).toBe(408);
    expect(describeError(err)).toBe('Connection problem, retrying later.');
    expect(f.calls()).toBe(1);
    expect(t.session.refreshToken).toBe('rt0');
  });

  it('flag on: 408 is retried with the same token and succeeds', async () => {
    const f = flaky(() => jsonResponse(408, { code: 'timeout', message: 'slow' }));
    const t = makeTab('rt0', {}, f.fetchImpl, { sleep, retryRefreshWithSameToken: true });
    await expect(t.refresh()).resolves.toBe(true);
    expect(f.tokens).toEqual(['rt0', 'rt0']);
    expect(t.session.refreshToken).toBe('rt1');
  });

  it('flag on: gives up once the 30 s budget is spent and keeps the token', async () => {
    let now = 0;
    let attempts = 0;
    const counting = (() => {
      attempts += 1;
      return Promise.resolve(jsonResponse(408, { code: 'timeout', message: 'x' }));
    }) as typeof fetch;
    const t = makeTab('rt0', {}, counting, {
      retryRefreshWithSameToken: true,
      now: () => now,
      sleep: (ms) => {
        now += ms + 9_000;
        return Promise.resolve();
      },
    });
    await expect(t.refresh()).rejects.toMatchObject({ status: 408 });
    expect(attempts).toBeGreaterThan(1);
    expect(attempts).toBeLessThan(6);
    expect(t.session.refreshToken).toBe('rt0');
  });

  it('a hung refresh times out after 10 s as a transient error (flag off: no retry)', async () => {
    vi.useFakeTimers();
    let calls = 0;
    const hanging = ((_u: RequestInfo | URL, init?: RequestInit) => {
      calls += 1;
      return new Promise<Response>((_res, rej) => {
        init?.signal?.addEventListener('abort', () =>
          rej(new DOMException('aborted', 'AbortError')),
        );
      });
    }) as typeof fetch;
    const t = makeTab('rt0', {}, hanging);
    const p = t.refresh().catch((e: unknown) => e);
    await vi.advanceTimersByTimeAsync(10_001);
    const err = await p;
    expect(err).toMatchObject({ code: 'timeout', status: 0 });
    expect(describeError(err)).toBe('Connection problem, retrying later.');
    expect(calls).toBe(1);
    expect(t.session.refreshToken).toBe('rt0');
  });
});

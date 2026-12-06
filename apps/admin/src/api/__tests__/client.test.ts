import { describe, expect, it, vi } from 'vitest';
import { decodeMe } from '../decoders';
import { Session } from '../session';
import { ApiRequestError, describeError } from '../errors';
import { jsonResponse, makeClient, meFor, type Call } from '../../test/harness';

const pair = (n: number) => ({
  access_token: `at${n}`,
  access_expires_at: Date.now() + 900_000,
  refresh_token: `rt${n}`,
});

function seeded(
  handler: (c: Call) => Response | Promise<Response> | undefined,
  now?: () => number,
) {
  const h = makeClient(handler, now);
  h.session.setTokens({ ...pair(0), access_expires_at: (now ?? Date.now)() + 900_000 });
  return h;
}

async function caught(p: Promise<unknown>): Promise<ApiRequestError> {
  try {
    await p;
  } catch (e) {
    if (e instanceof ApiRequestError) return e;
    throw e;
  }
  throw new Error('expected rejection');
}

describe('request basics', () => {
  it('sends the bearer token and decodes the body', async () => {
    const { client, calls } = seeded(() => jsonResponse(200, meFor(['editor'])));
    const me = await client.get('/v1/me', decodeMe);
    expect(me.display_name).toBe('Test User');
    expect(calls[0]?.auth).toBe('Bearer at0');
  });

  it('omits empty query params and encodes the rest', async () => {
    const { client, calls } = seeded(() => jsonResponse(200, meFor([])));
    await client.get('/v1/me', decodeMe, { a: '', b: undefined, c: null, d: 'x y', e: 5 });
    expect(calls[0]?.query.toString()).toBe('d=x+y&e=5');
  });

  it('public calls carry no Authorization header', async () => {
    const { client, calls } = seeded(() => jsonResponse(200, { ok: true }));
    await client.request('POST', '/v1/auth/device', { auth: false });
    expect(calls[0]?.auth).toBeNull();
  });
});

describe('error mapping', () => {
  it.each([
    [400, 'validation_failed'],
    [403, 'forbidden'],
    [404, 'not_found'],
    [409, 'conflict'],
    [413, 'too_large'],
    [502, 'storage_error'],
  ])('%i maps the ApiError code', async (status, code) => {
    const { client } = seeded(() => jsonResponse(status, { code, message: `m-${code}` }));
    const e = await caught(client.get('/v1/x', decodeMe));
    expect(e).toMatchObject({ kind: 'http', status, code, message: `m-${code}` });
  });

  it('429 exposes Retry-After seconds', async () => {
    const { client } = seeded(() =>
      jsonResponse(429, { code: 'slow_down', message: 'slow' }, { 'Retry-After': '10' }),
    );
    const e = await caught(client.get('/v1/x', decodeMe));
    expect(e.isRateLimited).toBe(true);
    expect(e.retryAfterS).toBe(10);
    expect(describeError(e)).toContain('slow');
  });

  it('keeps extra body fields (409 existing)', async () => {
    const { client } = seeded(() =>
      jsonResponse(409, { code: 'conflict', message: 'dup', existing: { id: 'abc' } }),
    );
    const e = await caught(client.get('/v1/x', decodeMe));
    expect(e.body).toMatchObject({ existing: { id: 'abc' } });
  });

  it('non-JSON error pages (proxy 502) get a synthetic code', async () => {
    const { client } = seeded(() => new Response('<html>Bad gateway</html>', { status: 502 }));
    const e = await caught(client.get('/v1/x', decodeMe));
    expect(e).toMatchObject({ kind: 'http', status: 502, code: 'http_502' });
  });

  it('network failure becomes kind=network', async () => {
    const { client } = seeded(() => {
      throw new TypeError('Failed to fetch');
    });
    const e = await caught(client.get('/v1/x', decodeMe));
    expect(e).toMatchObject({ kind: 'network', code: 'network', status: 0 });
    expect(describeError(e)).toMatch(/Cannot reach/);
  });

  it('contract mismatch becomes decode_error', async () => {
    const { client } = seeded(() => jsonResponse(200, { nope: true }));
    const e = await caught(client.get('/v1/me', decodeMe));
    expect(e).toMatchObject({ kind: 'decode', code: 'decode_error' });
  });

  it('204 resolves without decoding', async () => {
    const { client } = seeded(() => jsonResponse(204, null));
    await expect(client.del('/v1/admin/servers/1')).resolves.toBeUndefined();
  });
});

describe('token refresh', () => {
  it('refreshes once (single-flight) for concurrent 401s, then retries each request', async () => {
    let refreshCalls = 0;
    const { client, session, calls } = seeded((c) => {
      if (c.path === '/v1/auth/refresh') {
        refreshCalls += 1;
        return jsonResponse(200, pair(1));
      }
      return c.auth === 'Bearer at1'
        ? jsonResponse(200, meFor(['editor']))
        : jsonResponse(401, { code: 'unauthorized', message: 'expired' });
    });
    const results = await Promise.all(
      Array.from({ length: 6 }, () => client.get('/v1/me', decodeMe)),
    );
    expect(results).toHaveLength(6);
    expect(refreshCalls).toBe(1);
    expect(session.accessToken).toBe('at1');
    expect(session.refreshToken).toBe('rt1'); // rotated refresh token stored
    // every request was retried exactly once with the new token
    const retried = calls.filter((c) => c.path === '/v1/me' && c.auth === 'Bearer at1');
    expect(retried).toHaveLength(6);
    // the refresh request itself is unauthenticated and carries the old refresh token
    const refresh = calls.find((c) => c.path === '/v1/auth/refresh');
    expect(refresh?.auth).toBeNull();
    expect(refresh?.body).toEqual({ refresh_token: 'rt0' });
  });

  it('proactively refreshes a stale (near-expiry) access token before sending', async () => {
    let t = 1_000_000;
    let refreshCalls = 0;
    const { client, calls } = seeded(
      (c) => {
        if (c.path === '/v1/auth/refresh') {
          refreshCalls += 1;
          return jsonResponse(200, { ...pair(1), access_expires_at: t + 900_000 });
        }
        return jsonResponse(200, meFor([]));
      },
      () => t,
    );
    t += 899_000; // within the 10 s skew window
    await Promise.all([client.get('/v1/me', decodeMe), client.get('/v1/me', decodeMe)]);
    expect(refreshCalls).toBe(1);
    expect(calls.filter((c) => c.path === '/v1/me').every((c) => c.auth === 'Bearer at1')).toBe(
      true,
    );
  });

  it('does not loop: a second 401 after refresh surfaces the error', async () => {
    const { client, calls } = seeded((c) =>
      c.path === '/v1/auth/refresh'
        ? jsonResponse(200, pair(1))
        : jsonResponse(401, { code: 'unauthorized', message: 'nope' }),
    );
    const e = await caught(client.get('/v1/me', decodeMe));
    expect(e.status).toBe(401);
    expect(calls.filter((c) => c.path === '/v1/auth/refresh')).toHaveLength(1);
    expect(calls.filter((c) => c.path === '/v1/me')).toHaveLength(2);
  });

  it('a rejected refresh token signs the session out and reports 401', async () => {
    const { client, session } = seeded((c) =>
      c.path === '/v1/auth/refresh'
        ? jsonResponse(401, { code: 'unauthorized', message: 'reuse detected' })
        : jsonResponse(401, { code: 'unauthorized', message: 'expired' }),
    );
    const out = vi.fn();
    session.onSignedOut(out);
    const e = await caught(client.get('/v1/me', decodeMe));
    expect(e.status).toBe(401);
    expect(out).toHaveBeenCalledTimes(1);
    expect(session.accessToken).toBeNull();
    expect(session.refreshToken).toBeNull();
  });

  it('a transient refresh failure keeps the refresh token (no forced sign-out)', async () => {
    const { client, session } = seeded((c) => {
      if (c.path === '/v1/auth/refresh') throw new TypeError('offline');
      return jsonResponse(401, { code: 'unauthorized', message: 'expired' });
    });
    const out = vi.fn();
    session.onSignedOut(out);
    await caught(client.get('/v1/me', decodeMe));
    expect(out).not.toHaveBeenCalled();
    expect(session.refreshToken).toBe('rt0');
  });

  it('keeps the access token out of storage; only the refresh token is persisted', () => {
    const store = new Map<string, string>();
    const session = new Session({
      getItem: (k) => store.get(k) ?? null,
      setItem: (k, v) => void store.set(k, v),
      removeItem: (k) => void store.delete(k),
    });
    session.setTokens(pair(7));
    expect([...store.values()]).toEqual(['rt7']);
    expect(session.accessToken).toBe('at7');
    session.clear();
    expect(store.size).toBe(0);
  });
});

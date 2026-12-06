import { describe, expect, it } from 'vitest';
import type { DeviceAuthStart, DeviceTokenResponse } from '../../api/contracts';
import { ApiRequestError } from '../../api/errors';
import { pollDeviceFlow, type DeviceFlowDeps } from '../deviceFlow';
import { safeHttpUrl } from '../SignInPage';

const start: DeviceAuthStart = {
  device_code: 'dc',
  user_code: 'WXYZ-1234',
  verification_url: 'https://api.example.test/auth/steam/start?user_code=WXYZ-1234',
  expires_in_s: 600,
  poll_interval_s: 5,
};
const tokens = { access_token: 'a', access_expires_at: 1, refresh_token: 'r' };

type Step = DeviceTokenResponse | Error;

function harness(steps: Step[]) {
  let clock = 0;
  const waits: { ms: number; reason: string }[] = [];
  const queue = [...steps];
  const deps: DeviceFlowDeps = {
    now: () => clock,
    sleep: (ms) => {
      clock += ms;
      return Promise.resolve();
    },
    onWait: (ms, reason) => waits.push({ ms, reason }),
    poll: () => {
      const s = queue.shift();
      if (!s) throw new Error('script exhausted');
      return s instanceof Error ? Promise.reject(s) : Promise.resolve(s);
    },
  };
  return { deps, waits };
}

const http429 = (code: string, retry: number | null) =>
  new ApiRequestError('http', 429, code, code, retry);
const net = () => new ApiRequestError('network', 0, 'network', 'offline');

describe('pollDeviceFlow', () => {
  it('waits the server interval between pending polls then returns tokens', async () => {
    const { deps, waits } = harness([
      { status: 'pending' },
      { status: 'pending' },
      { status: 'complete', tokens },
    ]);
    const r = await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(r).toEqual({ status: 'complete', tokens });
    expect(waits.map((w) => w.ms)).toEqual([5000, 5000, 5000]);
  });

  it('adopts the slow_down interval from Retry-After permanently', async () => {
    const { deps, waits } = harness([
      http429('slow_down', 10),
      { status: 'pending' },
      { status: 'complete', tokens },
    ]);
    await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(waits.map((w) => [w.ms, w.reason])).toEqual([
      [5000, 'interval'],
      [10000, 'slow_down'],
      [10000, 'interval'],
    ]);
  });

  it('adopts interval_s from a 200 slow_down body (ADR-0011) permanently', async () => {
    const { deps, waits } = harness([
      { status: 'slow_down', interval_s: 10 },
      { status: 'pending' },
      { status: 'complete', tokens },
    ]);
    const r = await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(r.status).toBe('complete');
    expect(waits.map((w) => [w.ms, w.reason])).toEqual([
      [5000, 'interval'],
      [10000, 'slow_down'],
      [10000, 'interval'],
    ]);
  });

  it('never shortens the interval on slow_down', async () => {
    const { deps, waits } = harness([
      { status: 'slow_down', interval_s: 1 },
      { status: 'complete', tokens },
    ]);
    await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(waits[1]).toEqual({ ms: 5000, reason: 'slow_down' });
  });

  it('slow_down without a usable Retry-After still grows by 5 s', async () => {
    const { deps, waits } = harness([http429('slow_down', null), { status: 'complete', tokens }]);
    await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(waits[1]).toEqual({ ms: 10000, reason: 'slow_down' });
  });

  it('honours Retry-After on a generic rate limit and caps the backoff at 60 s', async () => {
    const { deps, waits } = harness([
      http429('rate_limited', 30),
      http429('rate_limited', 120),
      { status: 'complete', tokens },
    ]);
    await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(waits[1]).toEqual({ ms: 30000, reason: 'rate_limited' });
    expect(waits[2]).toEqual({ ms: 60000, reason: 'rate_limited' });
  });

  it('backs off exponentially on network errors and recovers', async () => {
    const { deps, waits } = harness([net(), net(), { status: 'complete', tokens }]);
    const r = await pollDeviceFlow(start, deps, new AbortController().signal);
    expect(r.status).toBe('complete');
    const [, a, b] = waits.map((w) => w.ms);
    expect(a).toBeGreaterThan(5000);
    expect(b).toBeGreaterThan(a ?? 0);
  });

  it('gives up after repeated network failures', async () => {
    const { deps } = harness(Array.from({ length: 12 }, net));
    await expect(pollDeviceFlow(start, deps, new AbortController().signal)).rejects.toMatchObject({
      kind: 'network',
    });
  });

  it('surfaces non-retryable HTTP errors', async () => {
    const { deps } = harness([new ApiRequestError('http', 400, 'validation_failed', 'bad')]);
    await expect(pollDeviceFlow(start, deps, new AbortController().signal)).rejects.toMatchObject({
      status: 400,
    });
  });

  it('maps denied / expired responses and the local deadline', async () => {
    expect(
      await pollDeviceFlow(
        start,
        harness([{ status: 'denied' }]).deps,
        new AbortController().signal,
      ),
    ).toEqual({ status: 'denied' });
    expect(
      await pollDeviceFlow(
        start,
        harness([{ status: 'expired' }]).deps,
        new AbortController().signal,
      ),
    ).toEqual({ status: 'expired' });
    const short = { ...start, expires_in_s: 8, poll_interval_s: 5 };
    const pending = harness([{ status: 'pending' }, { status: 'pending' }]);
    expect(await pollDeviceFlow(short, pending.deps, new AbortController().signal)).toEqual({
      status: 'expired',
    });
  });

  it('stops when aborted', async () => {
    const ctrl = new AbortController();
    const { deps } = harness([{ status: 'pending' }]);
    const sleeping: DeviceFlowDeps = {
      ...deps,
      sleep: () => {
        ctrl.abort();
        return Promise.resolve();
      },
    };
    expect(await pollDeviceFlow(start, sleeping, ctrl.signal)).toEqual({ status: 'aborted' });
  });
});

describe('safeHttpUrl', () => {
  it('only allows http(s) verification URLs', () => {
    expect(safeHttpUrl('https://api.example.test/x?y=1')).toBe('https://api.example.test/x?y=1');
    expect(safeHttpUrl('javascript:alert(1)')).toBeNull();
    expect(safeHttpUrl('data:text/html,hi')).toBeNull();
    expect(safeHttpUrl('not a url')).toBeNull();
  });
});

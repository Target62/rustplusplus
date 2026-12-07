/**
 * T2.19: decoders for `TelemetryEngineStats` and the additive `StorageAnalytics` fields.
 * csl-contracts has no golden fixtures for these types yet, so the shapes are pinned here from
 * `crates/csl-contracts/src/api.rs` (`HighlightEngineCounters` is `#[serde(default)]`).
 */
import { describe, expect, it } from 'vitest';
import { DecodeError } from '../decode';
import { decodeAdminClipItem, decodeStorage, decodeTelemetryStats } from '../decoders';
import adminItemJson from '../__fixtures__/contracts/api/admin_clip_item_verified.json';
import storageJson from '../__fixtures__/admin/storage.json';

const SERVER = '01920000-0000-7000-8000-0000000000e1';
const counters = {
  received: 100,
  accepted: 90,
  ignored_clock: 2,
  ignored_stale: 3,
  ignored_late: 1,
  ignored_duplicate: 4,
  ignored_outside_match: 0,
  pending: 5,
};

describe('decodeTelemetryStats expired_matches/state (T2.25)', () => {
  const stats = { max_event_age_ms: 1, totals: counters, servers: [] };
  const state = {
    servers: 1,
    matches: 2,
    ended_matches: 3,
    scrims: 4,
    players: 5,
    pending: 6,
    buffered: 7,
    dedupe_ids: 8,
    bound_match_ids: 9,
    floors: 10,
  };
  it('decodes present fields', () => {
    const v = decodeTelemetryStats({ ...stats, expired_matches: 2, state });
    expect(v.expired_matches).toBe(2);
    expect(v.state).toEqual(state);
  });
  it('absent fields stay absent (older servers)', () => {
    const v = decodeTelemetryStats(stats);
    expect(v.expired_matches).toBeUndefined();
    expect(v.state).toBeUndefined();
  });
  it('missing state members read as 0', () => {
    expect(decodeTelemetryStats({ ...stats, state: { matches: 2 } }).state?.matches).toBe(2);
    expect(decodeTelemetryStats({ ...stats, state: {} }).state?.floors).toBe(0);
  });
  it('wrong types are decode errors', () => {
    expect(() => decodeTelemetryStats({ ...stats, expired_matches: '2' })).toThrow(DecodeError);
    expect(() => decodeTelemetryStats({ ...stats, state: 5 })).toThrow(DecodeError);
    expect(() => decodeTelemetryStats({ ...stats, state: { ...state, players: 'x' } })).toThrow(
      DecodeError,
    );
  });
});

describe('decodeTelemetryStats', () => {
  it('decodes totals and the flattened per-server counters', () => {
    const v = decodeTelemetryStats({
      max_event_age_ms: 600000,
      totals: counters,
      servers: [{ server_id: SERVER, ...counters }],
    });
    expect(v.max_event_age_ms).toBe(600000);
    expect(v.totals).toEqual(counters);
    expect(v.servers[0]).toEqual({ server_id: SERVER, ...counters });
  });

  it('missing counters read as 0 and a missing servers list as empty (serde default)', () => {
    const v = decodeTelemetryStats({ max_event_age_ms: 1, totals: { received: 7 } });
    expect(v.totals).toEqual({
      ...Object.fromEntries(Object.keys(counters).map((k) => [k, 0])),
      received: 7,
    });
    expect(v.servers).toEqual([]);
  });

  it('ignores unknown fields (forward compatible)', () => {
    const v = decodeTelemetryStats({
      max_event_age_ms: 1,
      totals: { ...counters, ignored_future: 9 },
      servers: [],
      extra: true,
    });
    expect(v.totals).not.toHaveProperty('ignored_future');
  });

  it('is strict about types and required fields', () => {
    expect(() => decodeTelemetryStats({ totals: counters })).toThrow(DecodeError);
    expect(() => decodeTelemetryStats({ max_event_age_ms: '600000', totals: counters })).toThrow(
      DecodeError,
    );
    expect(() => decodeTelemetryStats({ max_event_age_ms: 1 })).toThrow(DecodeError);
    expect(() =>
      decodeTelemetryStats({ max_event_age_ms: 1, totals: { ...counters, ignored_stale: '3' } }),
    ).toThrow(/totals\.ignored_stale/);
    expect(() =>
      decodeTelemetryStats({
        max_event_age_ms: 1,
        totals: counters,
        servers: [{ ...counters }],
      }),
    ).toThrow(/servers\[0\]\.server_id/);
    expect(() => decodeTelemetryStats(null)).toThrow(DecodeError);
  });
});

describe('decodeStorage: sha256 backlog fields', () => {
  it('older backends (no fields) read as 0 pending and no oldest', () => {
    const v = decodeStorage(storageJson);
    expect(v.sha256_pending).toBe(0);
    expect(v.sha256_oldest_pending_at).toBeUndefined();
  });

  it('decodes the new fields, accepting a null oldest', () => {
    const v = decodeStorage({ ...storageJson, sha256_pending: 4, sha256_oldest_pending_at: 1234 });
    expect(v.sha256_pending).toBe(4);
    expect(v.sha256_oldest_pending_at).toBe(1234);
    expect(
      decodeStorage({ ...storageJson, sha256_oldest_pending_at: null }).sha256_oldest_pending_at,
    ).toBeNull();
  });

  it('rejects wrong types', () => {
    expect(() => decodeStorage({ ...storageJson, sha256_pending: 'many' })).toThrow(DecodeError);
    expect(() => decodeStorage({ ...storageJson, sha256_oldest_pending_at: 'yesterday' })).toThrow(
      DecodeError,
    );
  });
});

describe('T2.17 additive fields', () => {
  it('admin item contains_private_audio defaults to false, decodes true, rejects non-bool', () => {
    const base = adminItemJson as Record<string, unknown>;
    expect(decodeAdminClipItem(base).contains_private_audio).toBe(false);
    expect(
      decodeAdminClipItem({ ...base, contains_private_audio: true }).contains_private_audio,
    ).toBe(true);
    expect(() => decodeAdminClipItem({ ...base, contains_private_audio: 'yes' })).toThrow(
      DecodeError,
    );
  });

  it('storage maintenance_job_panics defaults to 0 and rejects non-numbers', () => {
    expect(decodeStorage(storageJson).maintenance_job_panics).toBe(0);
    expect(
      decodeStorage({ ...storageJson, maintenance_job_panics: 2 }).maintenance_job_panics,
    ).toBe(2);
    expect(() => decodeStorage({ ...storageJson, maintenance_job_panics: 'x' })).toThrow(
      DecodeError,
    );
  });
});

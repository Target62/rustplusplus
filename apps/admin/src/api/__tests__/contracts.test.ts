import { describe, expect, it } from 'vitest';
import { API_ERROR_CODES, apiErrorCode } from '../contracts';
import { DecodeError, page, type Decoder } from '../decode';
import { kindLabel } from '../../lib/format';
import {
  decodeAdminClipItem,
  decodeAdminUser,
  decodeApiError,
  decodeClip,
  decodeCollection,
  decodeCollectionDetail,
  decodeCollectionPage,
  decodeDeviceAuthStart,
  decodeDeviceToken,
  decodeDownloadUrl,
  decodeHighlight,
  decodeHighlightKind,
  decodeHighlightSource,
  decodeLiveTeam,
  decodeMatchContext,
  decodeMatchPage,
  decodeMe,
  decodeMonitoringCredential,
  decodeMonitoringCredentialCreated,
  decodeMonitoringCredentialStatus,
  decodeQueuePage,
  decodeServerSecret,
  decodeServers,
  decodeSha256Verification,
  decodeStorage,
  decodeTokenPair,
  decodeTournamentPage,
  decodeUploadStatus,
} from '../decoders';

// QA golden fixtures copied from tests/integration/fixtures/contracts (Rust-serialised) and the
// AGENT-08 report examples (src/api/__fixtures__/admin).
const files = import.meta.glob<unknown>('../__fixtures__/**/*.json', {
  eager: true,
  import: 'default',
});

function byDir(dir: string): [string, unknown][] {
  return Object.entries(files)
    .filter(([p]) => p.includes(`/${dir}/`))
    .map(([p, v]) => [p.split('/').pop() ?? p, v]);
}

function expectAll(dir: string, prefix: string, d: Decoder<unknown>) {
  const matching = byDir(dir).filter(([n]) => n.startsWith(prefix));
  expect(matching.length, `fixtures ${dir}/${prefix}*`).toBeGreaterThan(0);
  for (const [name, json] of matching) {
    expect(() => d(json), name).not.toThrow();
  }
}

describe('contract fixtures are accepted by the hand-mirrored decoders', () => {
  it('found the golden fixtures', () => {
    expect(Object.keys(files).length).toBeGreaterThan(50);
  });

  it('highlight kinds, sources, highlights', () => {
    expectAll('highlight', 'kind_', decodeHighlightKind);
    expectAll('highlight', 'source_', decodeHighlightSource);
    expectAll('highlight', 'highlight_', decodeHighlight);
  });

  it('clip metadata, match context, upload status', () => {
    expectAll('clip', 'clip_metadata_', decodeClip);
    expectAll('clip', 'match_context', decodeMatchContext);
    expectAll('clip', 'upload_status_', decodeUploadStatus);
  });

  it('auth DTOs', () => {
    expectAll('api', 'token_pair', decodeTokenPair);
    expectAll('api', 'device_auth_start', decodeDeviceAuthStart);
    expectAll('api', 'device_token_response_', decodeDeviceToken);
    expectAll('api', 'me_', decodeMe);
    expectAll('api', 'api_error', decodeApiError);
    expectAll('api', 'clip_conflict', decodeApiError);
  });

  it('every ApiErrorCode fixture maps onto the known union (unknown fallback)', () => {
    const codes = byDir('api')
      .filter(([n]) => n.startsWith('error_code_'))
      .map(([, v]) => v as string);
    expect(codes).toContain('duplicate_clip');
    for (const c of codes) expect(API_ERROR_CODES).toContain(apiErrorCode(c));
    expect(apiErrorCode('brand_new_code')).toBe('unknown');
  });

  it('sha256 verification (T2.9, F-40): golden admin items and every state', () => {
    expectAll('api', 'admin_clip_item_', decodeAdminClipItem);
    const verified = decodeAdminClipItem(
      files['../__fixtures__/contracts/api/admin_clip_item_verified.json'],
    );
    expect(verified.sha256_verification).toBe('verified');
    expect(verified.quarantined_at).toBeUndefined();
    const quarantined = decodeAdminClipItem(
      files['../__fixtures__/contracts/api/admin_clip_item_quarantined.json'],
    );
    expect(quarantined.sha256_verification).toBe('mismatch');
    expect(quarantined.quarantined_at).toBe(1796515800000);
    expect(quarantined.clip.upload).toEqual({ type: 'not_uploaded' });

    const states = byDir('api')
      .filter(([n]) => n.startsWith('sha256_verification_'))
      .map(([, v]) => decodeSha256Verification(v));
    expect(states.sort()).toEqual(['error', 'mismatch', 'pending', 'unknown', 'verified']);
    expect(decodeSha256Verification('rehashing')).toBe('unknown');
    expect(() => decodeSha256Verification(3)).toThrow(DecodeError);
  });

  it('monitoring credentials (ADR-0016, F-64): every golden fixture is validated', () => {
    expectAll('api', 'monitoring_credential_summary_', decodeMonitoringCredential);
    expectAll('api', 'monitoring_credential_created', decodeMonitoringCredentialCreated);
    expectAll('api', 'monitoring_credential_status_', decodeMonitoringCredentialStatus);
    const states = byDir('api')
      .filter(([n]) => n.startsWith('monitoring_credential_status_'))
      .map(([, v]) => decodeMonitoringCredentialStatus(v));
    expect(states.sort()).toEqual(['active', 'expired', 'revoked', 'unknown']);
    const revoked = decodeMonitoringCredential(
      files['../__fixtures__/contracts/api/monitoring_credential_summary_revoked.json'],
    );
    expect(revoked.status).toBe('revoked');
    expect(revoked.created_by).toBeNull();
    expect(revoked.last_used_ip).toBe('2001:db8::7');
    const created = decodeMonitoringCredentialCreated(
      files['../__fixtures__/contracts/api/monitoring_credential_created.json'],
    );
    expect(created.token).toMatch(/^csl_mon_[0-9a-f]{32}\./);
    expect(created.credential.status).toBe('active');
    // Requests are encoded by this console: the default-lifetime fixture has no days field.
    const dflt = files[
      '../__fixtures__/contracts/api/monitoring_credential_create_request_default_lifetime.json'
    ] as Record<string, unknown>;
    expect(dflt.expires_in_days).toBeUndefined();
  });

  it('monitoring status: unknown strings never throw; wrong types still do', () => {
    expect(decodeMonitoringCredentialStatus('suspended')).toBe('unknown');
    expect(() => decodeMonitoringCredentialStatus(7)).toThrow(DecodeError);
    const c = decodeMonitoringCredential({
      id: 'x',
      name: 'n',
      status: 'from-the-future',
      created_at: 1,
      expires_at: 2,
    });
    expect(c.status).toBe('unknown');
    expect(() => decodeMonitoringCredential({ id: 'x' })).toThrow(DecodeError);
  });

  it('pages', () => {
    expectAll('api', 'page_clips', page(decodeClip));
    expectAll('api', 'page_empty', page(decodeClip));
  });

  it('admin DTOs from the AGENT-08 report', () => {
    expectAll('admin', 'admin_clip_item', decodeAdminClipItem);
    expectAll('admin', 'page_admin_clip_item', decodeQueuePage);
    expectAll('admin', 'download_url', decodeDownloadUrl);
    expectAll('admin', 'collection.json', decodeCollection);
    expectAll('admin', 'page_collection', decodeCollectionPage);
    expectAll('admin', 'collection_detail', decodeCollectionDetail);
    expectAll('admin', 'storage', decodeStorage);
    expectAll('admin', 'server_secret', decodeServerSecret);
    expectAll('admin', 'servers', decodeServers);
    expectAll('admin', 'admin_user', decodeAdminUser);
    expectAll('admin', 'page_matches', decodeMatchPage);
    expectAll('admin', 'page_tournaments', decodeTournamentPage);
    expectAll('admin', 'api_error_slow_down', decodeApiError);
  });
});

describe('forward compatibility (ADR-0011)', () => {
  it('slow_down is a 200 body with interval_s', () => {
    expect(decodeDeviceToken({ status: 'slow_down', interval_s: 10 })).toEqual({
      status: 'slow_down',
      interval_s: 10,
    });
    expect(() => decodeDeviceToken({ status: 'slow_down' })).toThrow(DecodeError);
  });
  it('unknown region / team format map to other', () => {
    const json = structuredClone(files['../__fixtures__/contracts/clip/match_context.json']) as {
      format: string;
      region: string;
    };
    json.format = '16v16';
    json.region = 'apac';
    const mc = decodeMatchContext(json);
    expect(mc.format).toBe('other');
    expect(mc.region).toBe('other');
  });
  it('unknown highlight kinds degrade to {type:"unknown"}', () => {
    expect(decodeHighlightKind({ type: 'teleport', n: 3 })).toEqual({ type: 'unknown' });
    expect(kindLabel({ type: 'unknown' })).toBe('Highlight');
  });
  it('LiveTeam.alive is optional (ADR-0012: omitted for players)', () => {
    const t = { team_key: 'a', name: 'Alpha', score: 3, size: 5 };
    expect(decodeLiveTeam(t).alive).toBeUndefined();
    expect(decodeLiveTeam({ ...t, alive: 2 }).alive).toBe(2);
  });
  it('known kinds with bad payloads still fail', () => {
    expect(() => decodeHighlightKind({ type: 'multi_kill' })).toThrow(DecodeError);
  });
  it('LiveTeam-style optional fields and new AdminClipItem fields are optional', () => {
    const base = structuredClone(files['../__fixtures__/admin/admin_clip_item.json']) as Record<
      string,
      unknown
    >;
    const plain = decodeAdminClipItem(base);
    expect(plain.thumbnail_url).toBeUndefined();
    base.thumbnail_url = 'https://cdn.example/t.jpg';
    base.assigned_editor_name = 'Jonas Keil';
    const full = decodeAdminClipItem(base);
    expect(full.thumbnail_url).toBe('https://cdn.example/t.jpg');
    expect(full.assigned_editor_name).toBe('Jonas Keil');
    // Older backends omit the T2.9 fields (= pending, not quarantined).
    expect(plain.sha256_verification).toBeUndefined();
    expect(plain.quarantined_at).toBeUndefined();
  });
});

describe('decoded values keep the wire shape', () => {
  it('keeps SteamIDs as strings and tagged unions intact', () => {
    const h = decodeHighlight(files['../__fixtures__/contracts/highlight/highlight_full.json']);
    expect(h.player).toBe('76561198012345678');
    expect(h.kinds.map((k) => k.type)).toEqual(['multi_kill', 'clutch', 'long_shot']);
    expect(h.source).toEqual({ type: 'telemetry', verified: true });
  });

  it('defaults absent optional collections like serde', () => {
    const c = decodeClip(files['../__fixtures__/contracts/clip/clip_metadata_minimal_manual.json']);
    expect(c.audio_tracks).toEqual([]);
    expect(c.tags).toEqual([]);
    expect(c.favorite).toBe(false);
  });

  it('tolerates unknown extra fields (forward compatible)', () => {
    const json = structuredClone(files['../__fixtures__/admin/admin_clip_item.json']) as Record<
      string,
      unknown
    >;
    json.future_field = 1;
    expect(() => decodeAdminClipItem(json)).not.toThrow();
  });
});

describe('decoders reject contract violations with a useful path', () => {
  it('unknown union tag on a non-forward-compatible union', () => {
    expect(() => decodeHighlightSource({ type: 'teleport' })).toThrow(DecodeError);
  });
  it('wrong primitive type with the field path', () => {
    const json = structuredClone(files['../__fixtures__/admin/admin_clip_item.json']) as {
      clip: { duration_ms: unknown };
    };
    json.clip.duration_ms = '20000';
    expect(() => decodeAdminClipItem(json)).toThrow(/clip\.duration_ms/);
  });
  it('invalid review status', () => {
    const json = structuredClone(files['../__fixtures__/admin/admin_clip_item.json']) as Record<
      string,
      unknown
    >;
    json.review_status = 'maybe';
    expect(() => decodeAdminClipItem(json)).toThrow(/review_status/);
  });
  it('device token status tag', () => {
    expect(() => decodeDeviceToken({ status: 'complete' })).toThrow(DecodeError);
    expect(decodeDeviceToken({ status: 'pending' })).toEqual({ status: 'pending' });
  });
});

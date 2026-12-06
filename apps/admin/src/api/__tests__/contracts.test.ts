import { describe, expect, it } from 'vitest';
import { DecodeError, page, type Decoder } from '../decode';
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
  decodeMatchContext,
  decodeMatchPage,
  decodeMe,
  decodeQueuePage,
  decodeServerSecret,
  decodeServers,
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
  });

  it('pages', () => {
    expectAll('api', 'page_', page(decodeClip));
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
  it('unknown union tag', () => {
    expect(() => decodeHighlightKind({ type: 'teleport' })).toThrow(DecodeError);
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

/**
 * Golden-fixture drift guard (code review M-4). `tests/integration/fixtures/contracts` holds the
 * JSON written by the `csl-contracts` types and is the cross-language source of truth. The
 * desktop's own fixtures are generated from the same Rust types (`pnpm fixtures`, guarded by
 * `src-tauri/tests/fixtures_up_to_date.rs`), but nothing checked the golden set against the
 * hand-mirrored `contracts.ts`. This test does:
 *
 *  - every golden file the desktop mirrors must match its strict schema (no missing or unknown
 *    keys, no unknown enum variants), and the schemas are type-identical to `contracts.ts`
 *    (compile-time checks in `contracts.test.ts`);
 *  - every golden file must be classified: either mapped to a schema here, or listed as not
 *    mirrored by the desktop with the reason. A new golden file therefore fails until someone
 *    decides whether the desktop has to understand it.
 *
 * The desktop reads the golden files in place (no copy to keep in sync).
 */
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { describe, expect, it } from 'vitest';
import * as S from '../test/contractSchemas';

interface Validator {
  validate(value: unknown, path: string): string[];
}

// `pnpm test` runs in apps/desktop.
const GOLDEN = join(process.cwd(), '..', '..', 'tests', 'integration', 'fixtures', 'contracts');

/** First matching rule wins. Paths are relative to GOLDEN, with `/` separators. */
const MIRRORED: [RegExp, Validator][] = [
  // desktop/ (csl-contracts `desktop` module)
  [/^desktop\/app_status_\w+\.json$/, S.appStatus],
  [/^desktop\/audio_device_info_\w+\.json$/, S.audioDeviceS],
  [/^desktop\/clip_list\.json$/, S.clipListS],
  [/^desktop\/clip_query_\w+\.json$/, S.clipQueryS],
  [/^desktop\/clip_saved_notice\.json$/, S.clipSavedS],
  [/^desktop\/clip_sort_\w+\.json$/, S.clipSort],
  [/^desktop\/delete_clip_request\.json$/, S.deleteClipRequestS],
  [/^desktop\/encoder_info_\w+\.json$/, S.encoderS],
  [/^desktop\/notice_\w+\.json$/, S.noticeS],
  [/^desktop\/update_clip_request_\w+\.json$/, S.updateClipRequestS],
  [/^desktop\/upload_progress\.json$/, S.uploadProgressS],
  // clip/
  [/^clip\/audio_codec_\w+\.json$/, S.audioCodec],
  [/^clip\/audio_role_\w+\.json$/, S.audioRole],
  [/^clip\/audio_track_info(_\w+)?\.json$/, S.audioTrackS],
  [/^clip\/clip_metadata_\w+\.json$/, S.clipMetadata],
  [/^clip\/match_context(_\w+)?\.json$/, S.matchContextS],
  [/^clip\/upload_status_\w+\.json$/, S.uploadStatus],
  [/^clip\/video_codec_\w+\.json$/, S.videoCodec],
  [/^clip\/video_info\.json$/, S.videoInfoS],
  // highlight/
  [/^highlight\/highlight_\w+\.json$/, S.highlightS],
  [/^highlight\/kind_\w+\.json$/, S.highlightKind],
  [/^highlight\/source_\w+\.json$/, S.highlightSource],
  [/^highlight\/time_window\.json$/, S.timeWindow],
  // realtime/ (the core consumes these; the UI gets derived app:// events)
  [/^realtime\/live_match(_\w+)?\.json$/, S.liveMatchS],
  [/^realtime\/server_\w+\.json$/, S.serverMessageS],
  [/^realtime\/client_(ping|highlight_ack_\w+)\.json$/, S.clientMessageS],
  // settings/
  [/^settings\/app_settings_\w+\.json$/, S.appSettingsS],
  [/^settings\/audio_settings_\w+\.json$/, S.audioSettingsS],
  [/^settings\/audio_source_settings\.json$/, S.audioSource],
  [/^settings\/capture_target_\w+\.json$/, S.captureTargetS],
  [/^settings\/clip_settings_\w+\.json$/, S.clipSettingsS],
  [/^settings\/encoder_preference_\w+\.json$/, S.encoderPreference],
  [/^settings\/hotkey_settings_\w+\.json$/, S.hotkeySettingsS],
  [/^settings\/rate_control_\w+\.json$/, S.rateControlS],
  [/^settings\/replay_settings_\w+\.json$/, S.replaySettingsS],
  [/^settings\/resolution_\w+\.json$/, S.resolutionS],
  [/^settings\/settings_error\.json$/, S.fieldErrorS],
  [/^settings\/upload_settings_\w+\.json$/, S.uploadSettingsS],
  [/^settings\/video_settings_\w+\.json$/, S.videoSettingsS],
  // api/ types mirrored in contracts.ts
  [/^api\/api_error\.json$/, S.apiErrorS],
  [/^api\/clip_conflict\.json$/, S.clipConflictS],
  [/^api\/csl_account_link\.json$/, S.cslAccountS],
  [/^api\/device_auth_start\.json$/, S.deviceAuthS],
  [/^api\/device_token_response_\w+\.json$/, S.deviceTokenResponseS],
  [/^api\/error_code_\w+\.json$/, S.apiErrorCode],
  [/^api\/health\.json$/, S.healthS],
  [/^api\/me_\w+\.json$/, S.meS],
  [/^api\/page_query(_\w+)?\.json$/, S.pageQueryS],
  [/^api\/register_clip_request(_\w+)?\.json$/, S.registerClipRequestS],
  [/^api\/role_\w+\.json$/, S.role],
  [/^api\/token_pair\.json$/, S.tokenPairS],
  // recorder/ types the desktop mirrors inside AppStatus.recorder (not the IPC envelopes)
  [/^recorder\/status_\w+\.json$/, S.recorderStatusS],
  [/^recorder\/latency_histogram\.json$/, S.latencyHistogramS],
  [/^recorder\/audio_source_status\.json$/, S.audioSourceStatusS],
  [/^recorder\/game_audio_mode_\w+\.json$/, S.gameAudioMode],
  [/^recorder\/state_\w+\.json$/, S.recorderState],
  // telemetry/ enums the desktop mirrors
  [/^telemetry\/region_\w+\.json$/, S.region],
  [/^telemetry\/team_format_\w+\.json$/, S.teamFormat],
];

/** Golden files the desktop UI deliberately has no TypeScript mirror for. */
const NOT_MIRRORED: [RegExp, string][] = [
  [/^recorder\//, 'recorder IPC envelopes: core <-> csl-recorder only (Rust on both ends)'],
  [/^time\//, 'clock mapping: recorder/core only'],
  [/^telemetry\//, 'game-server telemetry: backend only (ADR-0012)'],
  [
    /^api\/(complete_upload_request|completed_part|create_upload_\w+|presign\w*|presigned_part|refresh_request|device_token_request|server_time|telemetry_ack|page_clips_with_cursor|page_empty_last)\.json$/,
    'upload / auth / paging plumbing used only by the Rust core (csl-uploader, csl-api-client)',
  ],
  [
    /^api\/(admin_clip_item_\w+|sha256_verification_\w+|file_audio_check_\w+|monitoring_\w+)\.json$/,
    'staff / ops API: apps/admin and monitoring only (file_audio_check SEC-305; monitoring ADR-0016)',
  ],
  [/^realtime\/client_unknown\.json$/, 'the desktop never receives client messages'],
];

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = join(dir, name);
    return statSync(full).isDirectory() ? walk(full) : name.endsWith('.json') ? [full] : [];
  });
}

const files = walk(GOLDEN)
  .map((f) => relative(GOLDEN, f).split('\\').join('/'))
  .sort();

function classify(rel: string): Validator | string | null {
  const mirrored = MIRRORED.find(([re]) => re.test(rel));
  if (mirrored) return mirrored[1];
  const skipped = NOT_MIRRORED.find(([re]) => re.test(rel));
  return skipped ? skipped[1] : null;
}

const mirroredFiles = files.filter((f) => typeof classify(f) === 'object' && classify(f) !== null);

describe('golden contract fixtures (tests/integration/fixtures/contracts, M-4)', () => {
  it('finds the golden set', () => {
    expect(files.length).toBeGreaterThan(100);
    expect(mirroredFiles.length).toBeGreaterThan(100);
  });

  it('every golden file is either mirrored or explicitly not needed by the desktop', () => {
    expect(files.filter((f) => classify(f) === null)).toEqual([]);
  });

  it('every mirrored rule still matches a golden file (no stale rules)', () => {
    const unused = MIRRORED.filter(([re]) => !files.some((f) => re.test(f))).map(([re]) =>
      String(re),
    );
    expect(unused).toEqual([]);
  });

  it.each(mirroredFiles)('%s matches the TypeScript contract', (rel) => {
    const v = classify(rel);
    if (v === null || typeof v === 'string') throw new Error(`${rel} is not mirrored`);
    const json: unknown = JSON.parse(readFileSync(join(GOLDEN, rel), 'utf8'));
    expect(v.validate(json, '$')).toEqual([]);
  });

  it('covers every ServerMessage variant the core handles, including clip_quarantined', () => {
    const types = files
      .filter((f) => f.startsWith('realtime/server_'))
      .map((f) => (JSON.parse(readFileSync(join(GOLDEN, f), 'utf8')) as { type: string }).type);
    expect(new Set(types)).toEqual(
      new Set([
        'hello',
        'pong',
        'match_update',
        'match_ended',
        'highlight_detected',
        'round_ended',
        'feed_event',
        'error',
        'goodbye',
        'clip_quarantined',
        'unknown',
      ]),
    );
  });
});

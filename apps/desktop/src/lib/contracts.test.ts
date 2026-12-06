/**
 * Contract drift guard. The JSON fixtures in `__fixtures__/` are written by the Rust contract
 * types (`cargo run --example gen_fixtures`; `tests/fixtures_up_to_date.rs` fails when they are
 * stale). Here every fixture is validated against a strict schema whose TypeScript type must be
 * identical to the hand-mirrored type in `contracts.ts`, so a serde rename, a new field or a new
 * enum variant on either side fails CI.
 */
import { describe, expect, it } from 'vitest';
import appInfo from './__fixtures__/app_info.json';
import appSettings from './__fixtures__/app_settings.default.json';
import authEvents from './__fixtures__/auth_events.json';
import statusDisconnected from './__fixtures__/app_status.disconnected.json';
import statusLive from './__fixtures__/app_status.live.json';
import audioDevices from './__fixtures__/audio_devices.json';
import clipList from './__fixtures__/clip_list.json';
import clipQuery from './__fixtures__/clip_query.json';
import clipSaved from './__fixtures__/clip_saved_notice.json';
import commandErrors from './__fixtures__/command_errors.json';
import deviceAuth from './__fixtures__/device_auth_start.json';
import encoders from './__fixtures__/encoders.json';
import exportResult from './__fixtures__/export_result.json';
import feedItems from './__fixtures__/feed_items.json';
import firstRun from './__fixtures__/first_run.json';
import highlight from './__fixtures__/highlight.json';
import liveMatch from './__fixtures__/live_match.json';
import me from './__fixtures__/me.json';
import notices from './__fixtures__/notices.json';
import recorderHealth from './__fixtures__/recorder_health.json';
import uploadProgress from './__fixtures__/upload_progress.json';
import type * as C from './contracts';
import {
  arr,
  bool,
  int,
  lit,
  nullable,
  num,
  obj,
  opt,
  str,
  tagged,
  taggedOn,
  type Infer,
  type Same,
} from '../test/schema';

// ---------------------------------------------------------------- schemas

const teamFormat = lit('1v1', '2v2', '5v5', '8v8', 'other');
const region = lit('na', 'eu', 'other');
const videoCodec = lit('h264', 'hevc', 'av1');
const audioRole = lit('mix', 'game', 'voice', 'microphone');

const highlightKind = tagged({
  kill: {},
  multi_kill: { count: int },
  kill_streak: { count: int },
  clutch: { opponents: int },
  team_wipe: { team_size: int },
  round_win: {},
  match_win: {},
  headshot: {},
  long_shot: { distance_m: num },
  manual: {},
  unknown: {},
});

const highlightS = obj({
  id: str,
  player: str,
  kinds: arr(highlightKind),
  score: num,
  window: obj({ start_ms: int, end_ms: int }),
  peak_ms: int,
  event_ids: arr(str),
  match_id: nullable(str),
  round: nullable(int),
  source: tagged({ telemetry: { verified: bool }, manual: {} }),
  title: str,
});

const uploadStatus = tagged({
  not_uploaded: {},
  queued: {},
  uploading: { bytes_sent: int, bytes_total: int },
  paused: {},
  uploaded: { uploaded_at: int },
  failed: { error: str, retryable: bool },
});

const clipMetadata = obj({
  id: str,
  owner: nullable(str),
  created_at: int,
  title: str,
  duration_ms: int,
  video: obj({
    codec: videoCodec,
    width: int,
    height: int,
    fps: num,
    bitrate_kbps: int,
    encoder: nullable(str),
  }),
  audio_tracks: arr(
    obj({
      index: int,
      role: audioRole,
      codec: lit('aac', 'opus'),
      sample_rate: int,
      channels: int,
      bitrate_kbps: int,
    }),
  ),
  size_bytes: int,
  sha256: nullable(str),
  highlight: nullable(highlightS),
  match_context: nullable(
    obj({
      match_id: str,
      tournament_id: nullable(str),
      tournament_name: nullable(str),
      format: teamFormat,
      region,
      round: nullable(int),
      teams: arr(str),
      map: opt(nullable(str)),
    }),
  ),
  local_path: opt(str),
  upload: uploadStatus,
  favorite: bool,
  tags: arr(str),
});

const liveMatchS = obj({
  match_id: str,
  format: teamFormat,
  region,
  tournament_name: nullable(str),
  // ADR-0012: `alive` is withheld from players during live rounds (absent in fixtures).
  teams: arr(obj({ team_key: str, name: str, score: int, alive: opt(int), size: int })),
  round: nullable(int),
  started_at: int,
  own_team_key: nullable(str),
  map: opt(nullable(str)),
});

const appStatus = obj({
  recorder: obj({
    state: lit('idle', 'waiting_for_target', 'buffering', 'error'),
    encoder: nullable(str),
    capture_width: int,
    capture_height: int,
    fps_actual: num,
    frames_dropped: int,
    buffered_ms: int,
    buffered_bytes: int,
    encode_latency_us: int,
    target_process: nullable(str),
    audio: arr(
      obj({ role: audioRole, level_db: num, peak_db: num, drift_ppm: num, connected: bool }),
    ),
  }),
  recorder_connected: bool,
  signed_in: bool,
  realtime_connected: bool,
  live_match: nullable(liveMatchS),
  uploads_active: int,
  uploads_queued: int,
});

const audioSource = obj({ enabled: bool, volume: num, device_id: nullable(str) });

const appSettingsS = obj({
  video: obj({
    fps: int,
    resolution: tagged({ native: {}, fit: { width: int, height: int } }),
    codec: videoCodec,
    encoder: lit('auto', 'nvidia', 'amd', 'intel', 'software'),
    rate_control: tagged({
      cbr: { kbps: int },
      vbr: { target_kbps: int, max_kbps: int },
      cqp: { qp: int },
    }),
    keyframe_interval_ms: int,
    capture_target: tagged({ game_window: { exe_name: str }, monitor: { index: int } }),
    capture_cursor: bool,
  }),
  audio: obj({
    game: audioSource,
    voice: audioSource,
    voice_process_names: arr(str),
    microphone: audioSource,
    separate_tracks: bool,
    include_voice_in_mix: bool,
    sample_rate: int,
    bitrate_kbps: int,
  }),
  replay: obj({ enabled: bool, buffer_seconds: int, max_memory_mb: int }),
  clips: obj({
    auto_clip: bool,
    min_score: num,
    pre_roll_ms: int,
    post_roll_ms: int,
    manual_clip_seconds: int,
    output_dir: nullable(str),
  }),
  upload: obj({
    auto_upload: bool,
    max_upload_kbps: int,
    throttle_during_match: bool,
    in_match_max_upload_kbps: int,
    upload_voice_tracks: bool,
  }),
  hotkeys: obj({ save_clip: str, toggle_buffer: str }),
  launch_on_startup: bool,
  start_minimized: bool,
});

const meS = obj({
  user_id: str,
  steam_id: str,
  display_name: str,
  avatar_url: nullable(str),
  roles: arr(lit('player', 'editor', 'admin')),
  csl_account: nullable(
    obj({ csl_player_id: str, display_name: str, team_name: nullable(str), linked_at: int }),
  ),
});

const clipQueryS = obj({
  search: nullable(str),
  favorites_only: bool,
  match_only: bool,
  min_score: nullable(num),
  sort: lit('newest', 'oldest', 'score', 'size'),
  limit: int,
  offset: int,
});

const commandErrorS = obj({
  code: lit(
    'recorder_unavailable',
    'recorder_error',
    'not_integrated',
    'not_signed_in',
    'not_found',
    'validation_failed',
    'network',
    'io',
    'internal',
  ),
  message: str,
  fields: opt(arr(obj({ field: str, message: str }))),
});

const clipListS = obj({ items: arr(clipMetadata), total: int });
const clipSavedS = obj({ clip: clipMetadata });
const uploadProgressS = obj({
  clip_id: str,
  bytes_sent: int,
  bytes_total: int,
  bytes_per_sec: num,
});
const noticeS = obj({ level: lit('info', 'success', 'warning', 'error'), title: str, body: str });
const deviceAuthS = obj({
  device_code: str,
  user_code: str,
  verification_url: str,
  expires_in_s: int,
  poll_interval_s: int,
});
const audioDeviceS = obj({ id: str, name: str, kind: lit('input', 'output'), is_default: bool });
const encoderS = obj({
  id: str,
  name: str,
  vendor: lit('nvidia', 'amd', 'intel', 'microsoft', 'other'),
  codecs: arr(videoCodec),
  hardware: bool,
});
const appInfoS = obj({
  name: str,
  version: str,
  identifier: str,
  tauri_version: str,
  protocol_version: int,
  config_dir: str,
  data_dir: str,
  logs_dir: str,
  clips_dir: str,
  api_base_url: nullable(str),
});
const feedItemS = obj({ event_id: str, text: str, occurred_at: int });
const recorderHealthS = obj({
  state: lit('starting', 'running', 'restarting', 'stopped'),
  crash_count: int,
  last_error: nullable(str),
  build: nullable(str),
  pid: nullable(int),
  restart_in_ms: nullable(int),
});
const authEventS = taggedOn('state', {
  pending: { user_code: str },
  complete: {},
  denied: {},
  expired: {},
  failed: { message: str },
});
const firstRunS = obj({ privacy_acknowledged: bool });
const exportResultS = obj({ path: str, bytes: int });

// ---------------------------------------------------------------- compile-time: schema ≡ contract

const typeChecks: [
  Same<Infer<typeof highlightKind>, C.HighlightKind>,
  Same<Infer<typeof highlightS>, C.Highlight>,
  Same<Infer<typeof uploadStatus>, C.UploadStatus>,
  Same<Infer<typeof clipMetadata>, C.ClipMetadata>,
  Same<Infer<typeof liveMatchS>, C.LiveMatch>,
  Same<Infer<typeof appStatus>, C.AppStatus>,
  Same<Infer<typeof appSettingsS>, C.AppSettings>,
  Same<Infer<typeof meS>, C.Me>,
  Same<Infer<typeof clipQueryS>, C.ClipQuery>,
  Same<Infer<typeof clipListS>, C.ClipList>,
  Same<Infer<typeof clipSavedS>, C.ClipSavedNotice>,
  Same<Infer<typeof uploadProgressS>, C.UploadProgress>,
  Same<Infer<typeof noticeS>, C.Notice>,
  Same<Infer<typeof deviceAuthS>, C.DeviceAuthStart>,
  Same<Infer<typeof commandErrorS>, C.CommandErrorBody>,
  Same<Infer<typeof audioDeviceS>, C.AudioDeviceInfo>,
  Same<Infer<typeof encoderS>, C.EncoderInfo>,
  Same<Infer<typeof appInfoS>, C.AppInfo>,
  Same<Infer<typeof feedItemS>, C.FeedItem>,
  Same<Infer<typeof recorderHealthS>, C.RecorderHealth>,
  Same<Infer<typeof authEventS>, C.AuthEvent>,
  Same<Infer<typeof firstRunS>, C.FirstRunState>,
  Same<Infer<typeof exportResultS>, C.ExportResult>,
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
];

// The comparison is not vacuous: a wrong field type, a missing key or an optional/required
// mismatch all make `Same` false.
const wrongField = obj({ a: str });
const missingKey = obj({ a: str });
const optionalMismatch = obj({ a: opt(str) });
const negativeChecks: [
  Same<Infer<typeof wrongField>, { a: number }>,
  Same<Infer<typeof missingKey>, { a: string; b: string }>,
  Same<Infer<typeof optionalMismatch>, { a: string }>,
] = [false, false, false];

// ---------------------------------------------------------------- run-time: fixtures match

const FIXTURES: [string, unknown, { validate: (v: unknown, p: string) => string[] }][] = [
  ['app_info', appInfo, appInfoS],
  ['app_settings.default', appSettings, appSettingsS],
  ['auth_events', authEvents, arr(authEventS)],
  ['app_status.disconnected', statusDisconnected, appStatus],
  ['app_status.live', statusLive, appStatus],
  ['audio_devices', audioDevices, arr(audioDeviceS)],
  ['clip_list', clipList, clipListS],
  ['clip_query', clipQuery, clipQueryS],
  ['clip_saved_notice', clipSaved, clipSavedS],
  ['command_errors', commandErrors, arr(commandErrorS)],
  ['device_auth_start', deviceAuth, deviceAuthS],
  ['encoders', encoders, arr(encoderS)],
  ['export_result', exportResult, exportResultS],
  ['feed_items', feedItems, arr(feedItemS)],
  ['first_run', firstRun, firstRunS],
  ['highlight', highlight, highlightS],
  ['live_match', liveMatch, liveMatchS],
  ['me', me, meS],
  ['notices', notices, arr(noticeS)],
  ['recorder_health', recorderHealth, arr(recorderHealthS)],
  ['upload_progress', uploadProgress, arr(uploadProgressS)],
];

describe('contract fixtures generated by csl-contracts', () => {
  it('schemas are type-identical to contracts.ts', () => {
    expect(typeChecks.every(Boolean)).toBe(true);
    expect(negativeChecks.some(Boolean)).toBe(false);
    for (const s of [wrongField, missingKey, optionalMismatch]) {
      expect(s.validate({ a: 'x' }, '$')).toEqual([]);
    }
  });

  it.each(FIXTURES)('%s matches the TypeScript contract', (_name, json, s) => {
    expect(s.validate(json, '$')).toEqual([]);
  });

  it('exercises every UploadStatus and HighlightKind variant (except forward-compat unknown)', () => {
    const clips = (clipList as unknown as C.ClipList).items;
    const uploads = new Set(clips.map((c) => c.upload.type));
    expect([...uploads].sort()).toEqual([
      'failed',
      'not_uploaded',
      'paused',
      'queued',
      'uploaded',
      'uploading',
    ]);
    const kinds = new Set(clips.flatMap((c) => c.highlight?.kinds.map((k) => k.type) ?? []));
    expect([...kinds].sort()).toEqual(
      [
        'clutch',
        'headshot',
        'kill',
        'kill_streak',
        'long_shot',
        'manual',
        'match_win',
        'multi_kill',
        'round_win',
        'team_wipe',
      ].sort(),
    );
  });

  it('every command error code round-trips', () => {
    const codes = (commandErrors as unknown as C.CommandErrorBody[]).map((e) => e.code);
    expect(new Set(codes).size).toBe(9);
  });

  it('ADR-0012/0013: no alive counts, voice and mic off by default', () => {
    expect(JSON.stringify(liveMatch)).not.toContain('alive');
    expect(JSON.stringify(statusLive)).not.toContain('alive');
    const s = appSettings as unknown as C.AppSettings;
    expect(s.audio.voice.enabled).toBe(false);
    expect(s.audio.microphone.enabled).toBe(false);
    expect(s.audio.include_voice_in_mix).toBe(false);
    expect(s.upload.upload_voice_tracks).toBe(false);
  });

  it('every AuthEvent variant is covered', () => {
    const states = (authEvents as unknown as C.AuthEvent[]).map((e) => e.state);
    expect(states.sort()).toEqual(['complete', 'denied', 'expired', 'failed', 'pending']);
  });
});

describe('schema DSL is strict', () => {
  it('rejects unknown keys, missing keys and wrong literals', () => {
    const s = obj({ a: str, b: opt(int), kind: lit('x', 'y') });
    expect(s.validate({ a: 'ok', kind: 'x' }, '$')).toEqual([]);
    expect(s.validate({ a: 'ok', kind: 'x', extra: 1 }, '$')).toEqual(['$.extra: unknown key']);
    expect(s.validate({ kind: 'z' }, '$')).toEqual([
      '$.a: missing',
      '$.kind: expected one of x|y, got "z"',
    ]);
  });

  it('rejects unknown enum variants', () => {
    expect(uploadStatus.validate({ type: 'exploded' }, '$')).toEqual([
      '$.type: unknown variant "exploded"',
    ]);
    expect(uploadStatus.validate({ type: 'uploading', bytes_sent: 1 }, '$')).toEqual([
      '$.bytes_total: missing',
    ]);
  });
});

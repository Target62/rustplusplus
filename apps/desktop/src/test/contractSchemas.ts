/**
 * Strict runtime schemas for the hand-mirrored contract types in `src/lib/contracts.ts`.
 * `contracts.test.ts` proves at compile time that each schema's type is identical to its contract
 * type; the tests then validate JSON written by the Rust types against them:
 *  - `contracts.test.ts`: the desktop's own fixtures (`src/lib/__fixtures__`, `pnpm fixtures`);
 *  - `goldenContracts.node.test.ts`: the repository's golden fixtures
 *    (`tests/integration/fixtures/contracts`, code review M-4).
 */
import { arr, bool, int, lit, nullable, num, obj, opt, str, tagged, taggedOn } from './schema';

// ---------------------------------------------------------------- primitives

export const teamFormat = lit('1v1', '2v2', '5v5', '8v8', 'other');
export const region = lit('na', 'eu', 'other');
export const videoCodec = lit('h264', 'hevc', 'av1');
export const audioCodec = lit('aac', 'opus');
export const audioRole = lit('mix', 'game', 'voice', 'microphone');
export const role = lit('player', 'editor', 'admin');
export const clipSort = lit('newest', 'oldest', 'score', 'size');
export const encoderPreference = lit('auto', 'nvidia', 'amd', 'intel', 'software');
export const goodbyeReason = lit(
  'session_revoked',
  'token_expired',
  'idle_timeout',
  'protocol_violation',
  'server_shutdown',
  'other',
);
export const apiErrorCode = lit(
  'validation_failed',
  'unauthorized',
  'forbidden',
  'reauth_required',
  'not_found',
  'conflict',
  'duplicate_clip',
  'too_large',
  'rate_limited',
  'slow_down',
  'storage_error',
  'internal',
  'unknown',
);

// ---------------------------------------------------------------- highlight

export const highlightKind = tagged({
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

export const highlightSource = tagged({ telemetry: { verified: bool }, manual: {} });
export const timeWindow = obj({ start_ms: int, end_ms: int });

export const highlightS = obj({
  id: str,
  player: str,
  kinds: arr(highlightKind),
  score: num,
  window: timeWindow,
  peak_ms: int,
  event_ids: arr(str),
  match_id: nullable(str),
  round: nullable(int),
  source: highlightSource,
  title: str,
});

// ---------------------------------------------------------------- clip

export const uploadStatus = tagged({
  not_uploaded: {},
  queued: {},
  uploading: { bytes_sent: int, bytes_total: int },
  paused: {},
  uploaded: { uploaded_at: int },
  failed: { error: str, retryable: bool },
});

export const videoInfoS = obj({
  codec: videoCodec,
  width: int,
  height: int,
  fps: num,
  bitrate_kbps: int,
  encoder: nullable(str),
});

export const audioTrackS = obj({
  index: int,
  role: audioRole,
  codec: audioCodec,
  sample_rate: int,
  channels: int,
  bitrate_kbps: int,
  sources: opt(nullable(arr(audioRole))),
});

export const matchContextS = obj({
  match_id: str,
  tournament_id: nullable(str),
  tournament_name: nullable(str),
  format: teamFormat,
  region,
  round: nullable(int),
  teams: arr(str),
  map: opt(nullable(str)),
});

export const clipMetadata = obj({
  id: str,
  owner: nullable(str),
  created_at: int,
  title: str,
  duration_ms: int,
  video: videoInfoS,
  audio_tracks: arr(audioTrackS),
  size_bytes: int,
  sha256: nullable(str),
  highlight: nullable(highlightS),
  match_context: nullable(matchContextS),
  local_path: opt(str),
  upload: uploadStatus,
  favorite: bool,
  tags: arr(str),
});

// ---------------------------------------------------------------- realtime

export const liveMatchS = obj({
  match_id: str,
  format: teamFormat,
  region,
  tournament_name: nullable(str),
  // ADR-0012: `alive` is withheld from players during live rounds (absent in desktop fixtures).
  teams: arr(obj({ team_key: str, name: str, score: int, alive: opt(int), size: int })),
  round: nullable(int),
  started_at: int,
  own_team_key: nullable(str),
  map: opt(nullable(str)),
});

export const serverMessageS = tagged({
  hello: { protocol: int, server_time_ms: int },
  pong: { client_time_ms: int, server_time_ms: int },
  match_update: { live: liveMatchS },
  match_ended: { match_id: str, winner_team_key: nullable(str) },
  highlight_detected: { highlight: highlightS },
  round_ended: { match_id: str, round: int, winner_team_key: nullable(str) },
  feed_event: { event_id: str, text: str, occurred_at: int },
  error: { code: str, message: str },
  goodbye: { reason: goodbyeReason },
  clip_quarantined: { clip_id: str, reason: str },
  unknown: {},
});

export const clientMessageS = tagged({
  ping: { client_time_ms: int },
  highlight_ack: { highlight_id: str, saved: bool },
});

// ---------------------------------------------------------------- recorder / status

export const recorderState = lit('idle', 'waiting_for_target', 'buffering', 'error');
export const gameAudioMode = lit('process_loopback', 'system_loopback', 'unavailable', 'unknown');
export const audioSourceStatusS = obj({
  role: audioRole,
  level_db: num,
  peak_db: num,
  drift_ppm: num,
  connected: bool,
});
export const latencyHistogramS = obj({
  p50_us: int,
  p95_us: int,
  p99_us: int,
  max_us: int,
  samples: int,
});

export const recorderStatusS = obj({
  state: recorderState,
  encoder: nullable(str),
  capture_width: int,
  capture_height: int,
  fps_actual: num,
  frames_dropped: int,
  buffered_ms: int,
  buffered_bytes: int,
  encode_latency_us: int,
  target_process: nullable(str),
  audio: arr(audioSourceStatusS),
  game_audio_mode: opt(nullable(gameAudioMode)),
  encode_latency_histogram: opt(nullable(latencyHistogramS)),
});

export const appStatus = obj({
  recorder: recorderStatusS,
  recorder_connected: bool,
  signed_in: bool,
  realtime_connected: bool,
  live_match: nullable(liveMatchS),
  uploads_active: int,
  uploads_queued: int,
});

// ---------------------------------------------------------------- settings

export const audioSource = obj({ enabled: bool, volume: num, device_id: nullable(str) });
export const resolutionS = tagged({ native: {}, fit: { width: int, height: int } });
export const rateControlS = tagged({
  cbr: { kbps: int },
  vbr: { target_kbps: int, max_kbps: int },
  cqp: { qp: int },
});
export const captureTargetS = tagged({
  game_window: { exe_name: str },
  monitor: { index: int },
});

export const videoSettingsS = obj({
  fps: int,
  resolution: resolutionS,
  codec: videoCodec,
  encoder: encoderPreference,
  rate_control: rateControlS,
  keyframe_interval_ms: int,
  capture_target: captureTargetS,
  capture_cursor: bool,
});
export const audioSettingsS = obj({
  game: audioSource,
  voice: audioSource,
  voice_process_names: arr(str),
  microphone: audioSource,
  separate_tracks: bool,
  include_voice_in_mix: bool,
  sample_rate: int,
  bitrate_kbps: int,
  allow_system_loopback_fallback: bool,
});
export const replaySettingsS = obj({ enabled: bool, buffer_seconds: int, max_memory_mb: int });
export const clipSettingsS = obj({
  auto_clip: bool,
  min_score: num,
  pre_roll_ms: int,
  post_roll_ms: int,
  manual_clip_seconds: int,
  output_dir: nullable(str),
});
export const uploadSettingsS = obj({
  auto_upload: bool,
  max_upload_kbps: int,
  throttle_during_match: bool,
  in_match_max_upload_kbps: int,
  upload_voice_tracks: bool,
});
export const hotkeySettingsS = obj({ save_clip: str, toggle_buffer: str });

export const appSettingsS = obj({
  video: videoSettingsS,
  audio: audioSettingsS,
  replay: replaySettingsS,
  clips: clipSettingsS,
  upload: uploadSettingsS,
  hotkeys: hotkeySettingsS,
  launch_on_startup: bool,
  start_minimized: bool,
});

export const fieldErrorS = obj({ field: str, message: str });

// ---------------------------------------------------------------- api

export const cslAccountS = obj({
  csl_player_id: str,
  display_name: str,
  team_name: nullable(str),
  linked_at: int,
});

export const meS = obj({
  user_id: str,
  steam_id: str,
  display_name: str,
  avatar_url: nullable(str),
  roles: arr(role),
  csl_account: nullable(cslAccountS),
});

export const apiErrorS = obj({ code: str, message: str });
export const clipConflictS = obj({
  code: str,
  message: str,
  existing_clip_id: str,
  existing: opt(clipMetadata),
});
export const tokenPairS = obj({ access_token: str, access_expires_at: int, refresh_token: str });
export const deviceTokenResponseS = taggedOn('status', {
  pending: {},
  slow_down: { interval_s: int },
  expired: {},
  denied: {},
  complete: { tokens: tokenPairS },
});
export const pageQueryS = obj({ cursor: opt(str), limit: opt(int) });
export const healthS = obj({ status: str });
export const registerClipRequestS = obj({
  id: str,
  created_at: int,
  title: str,
  duration_ms: int,
  video: videoInfoS,
  audio_tracks: arr(audioTrackS),
  size_bytes: int,
  sha256: str,
  highlight_id: opt(str),
  manual_highlight: opt(highlightS),
  match_context: nullable(matchContextS),
  tags: arr(str),
});

export const deviceAuthS = obj({
  device_code: str,
  user_code: str,
  verification_url: str,
  expires_in_s: int,
  poll_interval_s: int,
});

// ---------------------------------------------------------------- desktop commands and events

export const clipQueryS = obj({
  search: nullable(str),
  favorites_only: bool,
  match_only: bool,
  min_score: nullable(num),
  sort: clipSort,
  limit: int,
  offset: int,
});

export const commandErrorS = obj({
  code: lit(
    'recorder_unavailable',
    'recorder_error',
    'not_integrated',
    'not_signed_in',
    'reauth_required',
    'not_found',
    'validation_failed',
    'network',
    'io',
    'internal',
  ),
  message: str,
  fields: opt(arr(fieldErrorS)),
});

export const clipListS = obj({ items: arr(clipMetadata), total: int });
export const clipSavedS = obj({ clip: clipMetadata });
export const updateClipRequestS = obj({
  id: str,
  title: opt(str),
  favorite: opt(bool),
  tags: opt(arr(str)),
});
export const deleteClipRequestS = obj({ id: str, delete_file: bool });
export const uploadProgressS = obj({
  clip_id: str,
  bytes_sent: int,
  bytes_total: int,
  bytes_per_sec: num,
});
export const noticeS = obj({
  level: lit('info', 'success', 'warning', 'error'),
  title: str,
  body: str,
});
export const audioDeviceS = obj({
  id: str,
  name: str,
  kind: lit('input', 'output'),
  is_default: bool,
});
export const encoderS = obj({
  id: str,
  name: str,
  vendor: lit('nvidia', 'amd', 'intel', 'microsoft', 'other'),
  codecs: arr(videoCodec),
  hardware: bool,
});
export const appInfoS = obj({
  name: str,
  version: str,
  identifier: str,
  tauri_version: str,
  protocol_version: int,
  config_dir: str,
  data_dir: str,
  logs_dir: str,
  clips_dir: str,
  crash_dir: str,
  api_base_url: nullable(str),
  total_memory_bytes: nullable(int),
});

// Desktop-local (contracts_ext.rs).
export const feedItemS = obj({ event_id: str, text: str, occurred_at: int });
export const recorderHealthS = obj({
  state: lit('starting', 'running', 'restarting', 'stopped'),
  crash_count: int,
  last_error: nullable(str),
  build: nullable(str),
  pid: nullable(int),
  restart_in_ms: nullable(int),
});
export const authEventS = taggedOn('state', {
  pending: { user_code: str },
  complete: {},
  denied: {},
  expired: {},
  failed: { message: str },
});
export const firstRunS = obj({ privacy_acknowledged: bool });
export const exportResultS = obj({ path: str, bytes: int });
export const uploadDetailS = obj({
  clip_id: str,
  waiting_for_capacity: bool,
  reason: nullable(str),
  http_status: nullable(int),
  retryable: bool,
  retry_after_at: nullable(int),
  next_retry_at: nullable(int),
  limit_bytes: nullable(int),
  tier: nullable(str),
});

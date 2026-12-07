/**
 * Hand-mirrored TypeScript view of the `csl-contracts` crate (serde JSON, snake_case).
 *
 * Source of truth: `crates/csl-contracts/src/{desktop,clip,settings,highlight,realtime,recorder,api,ids,time}.rs`
 * plus desktop-local types in `apps/desktop/src-tauri/src/contracts_ext.rs` (pending contract
 * change requests). Kept honest by `contracts.test.ts`, which validates JSON fixtures produced
 * from the Rust types (`pnpm fixtures`) against strict runtime schemas that are themselves
 * type-checked against these declarations.
 *
 * Conventions mirrored from Rust:
 *  - `Option<T>` with `#[serde(default)]` → `T | null` (always serialized; may be absent on input).
 *  - `skip_serializing_if = "Option::is_none"` → optional property (`local_path?`).
 *  - Internally tagged enums (`#[serde(tag = "type")]`) → discriminated unions on `type`.
 *  - UUID ids and SteamID64 → string.
 */

// ---------------------------------------------------------------- ids & time

/** UUIDv7 string. */
export type Uuid = string;
export type ClipId = Uuid;
export type UserId = Uuid;
export type HighlightId = Uuid;
export type MatchId = Uuid;
export type EventId = Uuid;
export type TournamentId = Uuid;
/** Individual SteamID64 serialized as a decimal string. */
export type SteamId = string;
/** Server-assigned multipart upload id (UUID). */
export type UploadId = Uuid;
/** Unix epoch milliseconds (UTC). */
export type UnixMillis = number;

// ---------------------------------------------------------------- telemetry enums

/** Unknown strings from a newer peer deserialize as `'other'` (forward compatible). */
export type TeamFormat = '1v1' | '2v2' | '5v5' | '8v8' | 'other';
/** Unknown strings from a newer peer deserialize as `'other'` (forward compatible). */
export type Region = 'na' | 'eu' | 'other';

// ---------------------------------------------------------------- highlight

export type HighlightKind =
  | { type: 'kill' }
  | { type: 'multi_kill'; count: number }
  | { type: 'kill_streak'; count: number }
  | { type: 'clutch'; opponents: number }
  | { type: 'team_wipe'; team_size: number }
  | { type: 'round_win' }
  | { type: 'match_win' }
  | { type: 'headshot' }
  | { type: 'long_shot'; distance_m: number }
  | { type: 'manual' }
  /** A kind this build does not know (newer backend): render a generic "Highlight". */
  | { type: 'unknown' };

export type HighlightSource = { type: 'telemetry'; verified: boolean } | { type: 'manual' };

/** Invariant: `end_ms > start_ms` (server wall clock). */
export interface TimeWindow {
  start_ms: UnixMillis;
  end_ms: UnixMillis;
}

export interface Highlight {
  id: HighlightId;
  player: SteamId;
  kinds: HighlightKind[];
  /** 0..=100 */
  score: number;
  window: TimeWindow;
  peak_ms: UnixMillis;
  event_ids: EventId[];
  match_id: MatchId | null;
  round: number | null;
  source: HighlightSource;
  title: string;
}

// ---------------------------------------------------------------- clip

export type VideoCodec = 'h264' | 'hevc' | 'av1';
export type AudioCodec = 'aac' | 'opus';
export type AudioRole = 'mix' | 'game' | 'voice' | 'microphone';

export interface VideoInfo {
  codec: VideoCodec;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  encoder: string | null;
}

export interface AudioTrackInfo {
  index: number;
  role: AudioRole;
  codec: AudioCodec;
  sample_rate: number;
  channels: number;
  bitrate_kbps: number;
  /**
   * What was mixed into this track (SEC-201, ADR-0013 amendment). Absent on
   * older clips: a `mix` track without it may contain voice or microphone.
   */
  sources?: AudioRole[] | null;
}

export interface MatchContext {
  match_id: MatchId;
  tournament_id: TournamentId | null;
  tournament_name: string | null;
  format: TeamFormat;
  region: Region;
  round: number | null;
  /** Own team first when known. */
  teams: string[];
  /**
   * Map / level name reported by the game server's telemetry plugin (F-19). Omitted when
   * unknown; never inferred. The UI shows map art only for a name it has art for.
   */
  map?: string | null;
}

export type UploadStatus =
  | { type: 'not_uploaded' }
  | { type: 'queued' }
  | { type: 'uploading'; bytes_sent: number; bytes_total: number }
  | { type: 'paused' }
  | { type: 'uploaded'; uploaded_at: UnixMillis }
  | { type: 'failed'; error: string; retryable: boolean };

export interface ClipMetadata {
  id: ClipId;
  owner: UserId | null;
  created_at: UnixMillis;
  title: string;
  duration_ms: number;
  video: VideoInfo;
  audio_tracks: AudioTrackInfo[];
  size_bytes: number;
  sha256: string | null;
  highlight: Highlight | null;
  match_context: MatchContext | null;
  /** Absolute local path; omitted when unknown. */
  local_path?: string;
  upload: UploadStatus;
  favorite: boolean;
  tags: string[];
}

// ---------------------------------------------------------------- recorder

export type RecorderState = 'idle' | 'waiting_for_target' | 'buffering' | 'error';

/** Per-source audio meter. dB values are >= the -120 dBFS floor (never -inf). */
export interface AudioSourceStatus {
  role: AudioRole;
  level_db: number;
  peak_db: number;
  drift_ppm: number;
  connected: boolean;
}

export interface RecorderStatus {
  state: RecorderState;
  encoder: string | null;
  capture_width: number;
  capture_height: number;
  fps_actual: number;
  frames_dropped: number;
  buffered_ms: number;
  buffered_bytes: number;
  encode_latency_us: number;
  target_process: string | null;
  /** Empty when audio is off or not reported. */
  audio: AudioSourceStatus[];
  /**
   * SEC-301: how the Game source is captured. `system_loopback` means the Game track may carry
   * every app's sound (voice chat included). Null when no Game source runs or the recorder is
   * older; `unknown` is a mode from a newer recorder.
   */
  game_audio_mode?: GameAudioMode | null;
  /**
   * P-H4: per-frame encode latency distribution over the rolling 10 s window (same measurement
   * as `encode_latency_us`, which stays the smoothed mean). Omitted when no frame was encoded in
   * the window or the recorder is older.
   */
  encode_latency_histogram?: LatencyHistogram | null;
}

/**
 * P-H4: a latency distribution in microseconds. Percentiles are nearest-rank, possibly rounded up
 * to the producer's bucket bound; `max_us` is exact. Producers guarantee
 * `p50_us <= p95_us <= p99_us <= max_us` and `samples >= 1`; anything else is shown as
 * unavailable.
 */
export interface LatencyHistogram {
  p50_us: number;
  p95_us: number;
  p99_us: number;
  max_us: number;
  /** Encoded frames in the rolling 10 s window. */
  samples: number;
}

export type GameAudioMode = 'process_loopback' | 'system_loopback' | 'unavailable' | 'unknown';

// ---------------------------------------------------------------- realtime

export interface LiveTeam {
  team_key: string;
  name: string;
  score: number;
  /**
   * Players alive. Withheld (omitted) for players while a round is live (ADR-0012): the
   * desktop UI never shows it.
   */
  alive?: number;
  size: number;
}

export interface LiveMatch {
  match_id: MatchId;
  format: TeamFormat;
  region: Region;
  tournament_name: string | null;
  teams: LiveTeam[];
  round: number | null;
  started_at: UnixMillis;
  own_team_key: string | null;
  /** Map / level name reported by the game server (F-19); omitted when unknown. */
  map?: string | null;
}

// ---------------------------------------------------------------- realtime messages
// Consumed by the Rust core only (the UI gets the derived `app://…` events); mirrored so the
// wire protocol is documented in one place for TypeScript readers.

export type GoodbyeReason =
  | 'session_revoked'
  | 'token_expired'
  | 'idle_timeout'
  | 'protocol_violation'
  | 'server_shutdown'
  /** Also any reason this build does not know. */
  | 'other';

export type ServerMessage =
  | { type: 'hello'; protocol: number; server_time_ms: UnixMillis }
  | { type: 'pong'; client_time_ms: UnixMillis; server_time_ms: UnixMillis }
  | { type: 'match_update'; live: LiveMatch }
  | { type: 'match_ended'; match_id: MatchId; winner_team_key: string | null }
  | { type: 'highlight_detected'; highlight: Highlight }
  | { type: 'round_ended'; match_id: MatchId; round: number; winner_team_key: string | null }
  /** ADR-0012: only for rounds that have ended; the desktop does not show a kill feed. */
  | { type: 'feed_event'; event_id: EventId; text: string; occurred_at: UnixMillis }
  | { type: 'error'; code: string; message: string }
  | { type: 'goodbye'; reason: GoodbyeReason }
  /**
   * F-27/F-41: one of the user's uploaded clips failed the server's sha256 check and its object
   * was deleted. `reason` today only `sha256_mismatch`. The core marks the clip failed
   * (reason `quarantined`) and never retries it.
   */
  | { type: 'clip_quarantined'; clip_id: ClipId; reason: string }
  /** Unknown `type` from a newer server: ignored. */
  | { type: 'unknown' };

export type ClientMessage =
  | { type: 'ping'; client_time_ms: UnixMillis }
  | { type: 'highlight_ack'; highlight_id: HighlightId; saved: boolean };

// ---------------------------------------------------------------- api

/** `ApiError.code` / realtime `error.code`; kept `string` on the wire (unknown → `'unknown'`). */
export type ApiErrorCode =
  | 'validation_failed'
  | 'unauthorized'
  | 'forbidden'
  /** 403: a sensitive staff action needs a recent login (T2.8, F-25). */
  | 'reauth_required'
  | 'not_found'
  | 'conflict'
  | 'duplicate_clip'
  | 'too_large'
  | 'rate_limited'
  | 'slow_down'
  | 'storage_error'
  | 'internal'
  | 'unknown';

export interface ApiError {
  code: string;
  message: string;
}

/**
 * `POST /v1/clips` body (sent by the core's uploader, never by the UI). No `owner`,
 * `local_path`, `upload` or `favorite`; a telemetry highlight is referenced by `highlight_id`
 * (ADR-0014), a hotkey clip carries a `manual_highlight` (kinds `manual`, source `manual`).
 */
export interface RegisterClipRequest {
  id: ClipId;
  created_at: UnixMillis;
  title: string;
  duration_ms: number;
  video: VideoInfo;
  audio_tracks: AudioTrackInfo[];
  size_bytes: number;
  /** Lowercase hex SHA-256 (64 chars). */
  sha256: string;
  highlight_id?: HighlightId;
  manual_highlight?: Highlight;
  match_context: MatchContext | null;
  tags: string[];
}

/** 409 `duplicate_clip` body of `POST /v1/clips`. */
export interface ClipConflict {
  code: string;
  message: string;
  existing_clip_id: ClipId;
  existing?: ClipMetadata;
}

export interface TokenPair {
  access_token: string;
  access_expires_at: UnixMillis;
  refresh_token: string;
}

/** `POST /v1/auth/device/token` (HTTP 200 for every state, including `slow_down`). */
export type DeviceTokenResponse =
  | { status: 'pending' }
  | { status: 'slow_down'; interval_s: number }
  | { status: 'expired' }
  | { status: 'denied' }
  | { status: 'complete'; tokens: TokenPair };

/** Cursor pagination query (`?cursor=&limit=`; limit default 50, max 200). */
export interface PageQuery {
  cursor?: string;
  limit?: number;
}

export interface Health {
  status: string;
}

export type Role = 'player' | 'editor' | 'admin';

export interface CslAccountLink {
  csl_player_id: string;
  display_name: string;
  team_name: string | null;
  linked_at: UnixMillis;
}

export interface Me {
  user_id: UserId;
  steam_id: SteamId;
  display_name: string;
  avatar_url: string | null;
  roles: Role[];
  csl_account: CslAccountLink | null;
}

export interface DeviceAuthStart {
  device_code: string;
  user_code: string;
  verification_url: string;
  expires_in_s: number;
  poll_interval_s: number;
}

// ---------------------------------------------------------------- settings

export type EncoderPreference = 'auto' | 'nvidia' | 'amd' | 'intel' | 'software';

export type Resolution = { type: 'native' } | { type: 'fit'; width: number; height: number };

export type RateControl =
  | { type: 'cbr'; kbps: number }
  | { type: 'vbr'; target_kbps: number; max_kbps: number }
  | { type: 'cqp'; qp: number };

export type CaptureTarget =
  { type: 'game_window'; exe_name: string } | { type: 'monitor'; index: number };

export interface VideoSettings {
  fps: number;
  resolution: Resolution;
  codec: VideoCodec;
  encoder: EncoderPreference;
  rate_control: RateControl;
  keyframe_interval_ms: number;
  capture_target: CaptureTarget;
  capture_cursor: boolean;
}

export interface AudioSourceSettings {
  enabled: boolean;
  /** Linear gain 0..=2. */
  volume: number;
  device_id: string | null;
}

export interface AudioSettings {
  game: AudioSourceSettings;
  voice: AudioSourceSettings;
  voice_process_names: string[];
  microphone: AudioSourceSettings;
  separate_tracks: boolean;
  /**
   * ADR-0013: also mix enabled voice/mic into the Mix track. Default false (Mix = game only).
   */
  include_voice_in_mix: boolean;
  sample_rate: number;
  bitrate_kbps: number;
  /**
   * SEC-301 (opt-in, default false): when per-process game capture is unsupported, capture the
   * whole output device instead. Such audio is labelled as possibly containing voice.
   */
  allow_system_loopback_fallback: boolean;
}

export interface ReplaySettings {
  enabled: boolean;
  buffer_seconds: number;
  max_memory_mb: number;
}

export interface ClipSettings {
  auto_clip: boolean;
  min_score: number;
  pre_roll_ms: number;
  post_roll_ms: number;
  manual_clip_seconds: number;
  output_dir: string | null;
}

export interface UploadSettings {
  auto_upload: boolean;
  /** 0 = unlimited. */
  max_upload_kbps: number;
  throttle_during_match: boolean;
  in_match_max_upload_kbps: number;
  /** ADR-0013: upload Voice/Microphone tracks. Default false (stripped before upload). */
  upload_voice_tracks: boolean;
}

export interface HotkeySettings {
  save_clip: string;
  toggle_buffer: string;
}

export interface AppSettings {
  video: VideoSettings;
  audio: AudioSettings;
  replay: ReplaySettings;
  clips: ClipSettings;
  upload: UploadSettings;
  hotkeys: HotkeySettings;
  launch_on_startup: boolean;
  start_minimized: boolean;
}

// ---------------------------------------------------------------- desktop

export interface AppStatus {
  recorder: RecorderStatus;
  recorder_connected: boolean;
  signed_in: boolean;
  realtime_connected: boolean;
  live_match: LiveMatch | null;
  uploads_active: number;
  uploads_queued: number;
}

export type ClipSort = 'newest' | 'oldest' | 'score' | 'size';

/**
 * `list_clips` query as serialized by Rust. Every field is optional on input
 * ([`ClipQueryInput`]): `{}` = newest first, `limit` 50 (0 = default, capped at 200).
 */
export interface ClipQuery {
  search: string | null;
  favorites_only: boolean;
  match_only: boolean;
  min_score: number | null;
  sort: ClipSort;
  limit: number;
  offset: number;
}

export type ClipQueryInput = Partial<ClipQuery>;

export interface ClipList {
  items: ClipMetadata[];
  total: number;
}

/** `update_clip` patch: absent fields are left unchanged; `tags` replaces the whole list. */
export interface UpdateClipRequest {
  id: ClipId;
  title?: string;
  favorite?: boolean;
  tags?: string[];
}

export interface DeleteClipRequest {
  id: ClipId;
  /** Also delete the `.mp4` from disk. */
  delete_file: boolean;
}

export interface ClipSavedNotice {
  clip: ClipMetadata;
}

export interface UploadProgress {
  clip_id: ClipId;
  bytes_sent: number;
  bytes_total: number;
  bytes_per_sec: number;
}

export type NoticeLevel = 'info' | 'success' | 'warning' | 'error';

export interface Notice {
  level: NoticeLevel;
  title: string;
  body: string;
}

// ---------------------------------------------------------------- desktop commands

export type ErrorCode =
  | 'recorder_unavailable'
  | 'recorder_error'
  | 'not_integrated'
  | 'not_signed_in'
  /** SEC-204: sign in again (fresh login), then retry (e.g. account deletion). */
  | 'reauth_required'
  | 'not_found'
  | 'validation_failed'
  | 'network'
  | 'io'
  | 'internal';

/** `SettingsError` in csl-contracts (`save_settings` validation errors). */
export interface FieldError {
  /** Dotted path, e.g. `video.fps`. */
  field: string;
  message: string;
}
export type SettingsError = FieldError;

export interface CommandErrorBody {
  code: ErrorCode;
  message: string;
  fields?: FieldError[];
}

export type AudioDeviceKind = 'input' | 'output';

export interface AudioDeviceInfo {
  id: string;
  name: string;
  kind: AudioDeviceKind;
  is_default: boolean;
}

export type EncoderVendor = 'nvidia' | 'amd' | 'intel' | 'microsoft' | 'other';

export interface EncoderInfo {
  id: string;
  name: string;
  vendor: EncoderVendor;
  codecs: VideoCodec[];
  hardware: boolean;
}

export interface AppInfo {
  name: string;
  version: string;
  identifier: string;
  tauri_version: string;
  protocol_version: number;
  config_dir: string;
  data_dir: string;
  logs_dir: string;
  clips_dir: string;
  /** F-81: recorder crash reports and minidumps (`csl_capture::crash::crash_dir()`). */
  crash_dir: string;
  /** CSL Capture cloud origin; `null` when this build has no endpoint configured. */
  api_base_url: string | null;
  /**
   * T77-11: installed physical memory, bytes (Windows `GlobalMemoryStatusEx`); `null` when the
   * OS does not report it. Settings → Replay compares memory-limit suggestions against it.
   */
  total_memory_bytes: number | null;
}

export type FolderKind = 'clips' | 'logs' | 'data' | 'crashes';

// ---------------------------------------------------------------- desktop-local (contracts_ext.rs)

/**
 * `app://feed`. ADR-0012: only information that is public once a round is over (round and
 * match results). Kill-feed events are never shown to players.
 */
export interface FeedItem {
  event_id: EventId;
  text: string;
  occurred_at: UnixMillis;
}

export type RecorderProcessState = 'starting' | 'running' | 'restarting' | 'stopped';

/** `app://recorder` / `get_recorder_health`: the supervisor's view of `csl-recorder`. */
export interface RecorderHealth {
  state: RecorderProcessState;
  /** Unexpected exits since the app started. */
  crash_count: number;
  last_error: string | null;
  build: string | null;
  pid: number | null;
  /** While restarting: delay before the next launch. */
  restart_in_ms: number | null;
}

/** `app://auth`: outcome of the device-code sign-in started by `sign_in`. */
export type AuthEvent =
  | { state: 'pending'; user_code: string }
  | { state: 'complete' }
  | { state: 'denied' }
  | { state: 'expired' }
  | { state: 'failed'; message: string };

/** First-run privacy step (ADR-0013). */
export interface FirstRunState {
  privacy_acknowledged: boolean;
}

/** `export_account_data`: where the JSON export was saved. */
export interface ExportResult {
  path: string;
  bytes: number;
}

/**
 * API `reason` values the desktop maps to player-facing text (API.md §1, F-35/F-41). The wire
 * keeps a plain string: any other value is a reason this build does not know.
 */
export type ApiReason =
  'not_mp4' | 'quota_exceeded' | 'daily_upload_cap' | 'upload_capacity' | 'quarantined';

/**
 * `app://upload-detail` / `get_upload_details` (desktop addition, F-35/F-41): what the upload
 * queue knows beyond `UploadStatus`.
 */
export interface UploadDetail {
  clip_id: ClipId;
  /** Queued/uploading but the server is at upload capacity: a wait, not a failure. */
  waiting_for_capacity: boolean;
  /** API `reason` of the last failure, verbatim (see {@link ApiReason}; others are unknown). */
  reason: string | null;
  http_status: number | null;
  retryable: boolean;
  /** Server `Retry-After` as an absolute time (Unix ms). */
  retry_after_at: UnixMillis | null;
  /**
   * When the queue itself tries again (F-59): the end of the current capacity wait, or the
   * scheduled automatic retry of a failed upload. `null`: nothing is scheduled (automatic
   * retries used up); only a manual retry starts it again.
   */
  next_retry_at: UnixMillis | null;
  /** `limit_bytes` the server sent with `quota_exceeded` / `daily_upload_cap` (F-59). */
  limit_bytes: number | null;
  /** The account's upload `tier` the server sent with those reasons, verbatim (F-59). */
  tier: string | null;
}

/** `set_clip_thumbnail` argument (JPEG ≤ 512 KiB, base64). */
export interface ClipThumbnail {
  id: ClipId;
  jpeg_base64: string;
}

export const MAX_THUMBNAIL_BYTES = 512 * 1024;

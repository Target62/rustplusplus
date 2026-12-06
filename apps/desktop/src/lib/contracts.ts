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
/** SteamID64 serialized as a decimal string. */
export type SteamId = string;
/** Unix epoch milliseconds (UTC). */
export type UnixMillis = number;

// ---------------------------------------------------------------- telemetry enums

export type TeamFormat = '1v1' | '2v2' | '5v5' | '8v8' | 'other';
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
  | { type: 'manual' };

export type HighlightSource = { type: 'telemetry'; verified: boolean } | { type: 'manual' };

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
}

// ---------------------------------------------------------------- realtime

export interface LiveTeam {
  team_key: string;
  name: string;
  score: number;
  alive: number;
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
}

// ---------------------------------------------------------------- api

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
  sample_rate: number;
  bitrate_kbps: number;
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

export interface ClipQuery {
  search: string | null;
  favorites_only: boolean;
  match_only: boolean;
  min_score: number | null;
  sort: ClipSort;
  limit: number;
  offset: number;
}

export interface ClipList {
  items: ClipMetadata[];
  total: number;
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

// ---------------------------------------------------------------- desktop-local (contracts_ext.rs)

export type ErrorCode =
  | 'recorder_unavailable'
  | 'not_integrated'
  | 'not_signed_in'
  | 'not_found'
  | 'validation_failed'
  | 'io'
  | 'internal';

export interface FieldError {
  /** Dotted path, e.g. `video.fps`. */
  field: string;
  message: string;
}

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

export interface EncoderInfo {
  id: string;
  name: string;
  vendor: string;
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
}

export type FolderKind = 'clips' | 'logs' | 'data';

export interface FeedItem {
  event_id: EventId;
  text: string;
  occurred_at: UnixMillis;
}

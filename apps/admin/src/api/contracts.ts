/**
 * Hand-mirrored wire types of `crates/csl-contracts` (api, clip, highlight, telemetry, ids).
 * JSON is snake_case, enums are snake_case strings, tagged unions use `"type"` (or `"status"`
 * for DeviceTokenResponse), SteamIDs are strings, timestamps are Unix milliseconds (numbers).
 * Rust is authoritative; `__tests__/contracts.test.ts` parses golden JSON from
 * `tests/integration/fixtures/contracts` to keep this file honest.
 */

export type Uuid = string;
export type UnixMillis = number;
/** SteamID64 as a decimal string. */
export type SteamId = string;

// -- telemetry ------------------------------------------------------------------------------
export type TeamFormat = '1v1' | '2v2' | '5v5' | '8v8' | 'other';
export type Region = 'na' | 'eu' | 'other';
export const TEAM_FORMATS: readonly TeamFormat[] = ['1v1', '2v2', '5v5', '8v8', 'other'];
export const REGIONS: readonly Region[] = ['na', 'eu', 'other'];

// -- highlight ------------------------------------------------------------------------------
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
  /** Forward-compat fallback for kinds this build does not know (render generic "Highlight"). */
  | { type: 'unknown' };

export type HighlightKindTag = HighlightKind['type'];
/** Kinds an operator can filter by (`unknown` is only a display fallback). */
export const HIGHLIGHT_FILTER_TAGS: readonly HighlightKindTag[] = [
  'kill',
  'multi_kill',
  'kill_streak',
  'clutch',
  'team_wipe',
  'round_win',
  'match_win',
  'headshot',
  'long_shot',
  'manual',
];
export const HIGHLIGHT_KIND_TAGS: readonly HighlightKindTag[] = [
  ...HIGHLIGHT_FILTER_TAGS,
  'unknown',
];

export type HighlightSource = { type: 'telemetry'; verified: boolean } | { type: 'manual' };

export interface TimeWindow {
  start_ms: UnixMillis;
  end_ms: UnixMillis;
}

export interface Highlight {
  id: Uuid;
  player: SteamId;
  kinds: HighlightKind[];
  /** 0..=100 */
  score: number;
  window: TimeWindow;
  peak_ms: UnixMillis;
  event_ids: Uuid[];
  match_id?: Uuid | null;
  round?: number | null;
  source: HighlightSource;
  title: string;
}

// -- clip -----------------------------------------------------------------------------------
export type VideoCodec = 'h264' | 'hevc' | 'av1';
export type AudioCodec = 'aac' | 'opus';
export type AudioRole = 'mix' | 'game' | 'voice' | 'microphone';

export interface VideoInfo {
  codec: VideoCodec;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  encoder?: string | null;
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
  match_id: Uuid;
  tournament_id?: Uuid | null;
  tournament_name?: string | null;
  format: TeamFormat;
  region: Region;
  round?: number | null;
  teams: string[];
  /** Server-reported map name (F-19); null/absent when unknown — never inferred. */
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
  id: Uuid;
  owner?: Uuid | null;
  created_at: UnixMillis;
  title: string;
  duration_ms: number;
  video: VideoInfo;
  audio_tracks: AudioTrackInfo[];
  size_bytes: number;
  sha256?: string | null;
  highlight?: Highlight | null;
  match_context?: MatchContext | null;
  /** Never sent to the backend / admin; present only for desktop. */
  local_path?: string | null;
  upload: UploadStatus;
  favorite: boolean;
  tags: string[];
}

// -- api: auth ------------------------------------------------------------------------------
export interface ApiErrorBody {
  code: string;
  message: string;
}

/** `ApiError.code` values the console knows; anything else is `unknown`. */
export const API_ERROR_CODES = [
  'unauthorized',
  'forbidden',
  'reauth_required',
  'not_found',
  'conflict',
  'duplicate_clip',
  'validation_failed',
  'too_large',
  'rate_limited',
  'slow_down',
  'storage_error',
  'internal',
  'unknown',
] as const;
export type ApiErrorCode = (typeof API_ERROR_CODES)[number];
/** Maps any wire code string onto the known union (unknown codes become `unknown`). */
export function apiErrorCode(code: string): ApiErrorCode {
  return (API_ERROR_CODES as readonly string[]).includes(code) ? (code as ApiErrorCode) : 'unknown';
}

/** 409 body of `POST /v1/clips` (`duplicate_clip`). */
export interface ClipConflict extends ApiErrorBody {
  existing_clip_id: Uuid;
  existing?: ClipMetadata | null;
}

export interface DeviceAuthStart {
  device_code: string;
  user_code: string;
  verification_url: string;
  expires_in_s: number;
  poll_interval_s: number;
}

export interface TokenPair {
  access_token: string;
  access_expires_at: UnixMillis;
  refresh_token: string;
}

export type DeviceTokenResponse =
  | { status: 'pending' }
  | { status: 'expired' }
  | { status: 'denied' }
  /** HTTP 200 (not 429): adopt `interval_s` as the new poll interval. */
  | { status: 'slow_down'; interval_s: number }
  | { status: 'complete'; tokens: TokenPair };

export type Role = 'player' | 'editor' | 'admin';

export interface CslAccountLink {
  csl_player_id: string;
  display_name: string;
  team_name?: string | null;
  linked_at: UnixMillis;
}

export interface Me {
  user_id: Uuid;
  steam_id: SteamId;
  display_name: string;
  avatar_url?: string | null;
  roles: Role[];
  csl_account?: CslAccountLink | null;
}

export interface Page<T> {
  items: T[];
  next_cursor?: string | null;
}

// -- api: admin -----------------------------------------------------------------------------
export type ReviewStatus = 'pending' | 'approved' | 'rejected' | 'needs_edit';
export const REVIEW_STATUSES: readonly ReviewStatus[] = [
  'pending',
  'approved',
  'rejected',
  'needs_edit',
];

/**
 * Server-side SHA-256 check of the uploaded object (T2.9, F-27, API.md "Upload integrity").
 * Until `verified`, `clip.sha256` is only what the client declared. `mismatch` = quarantined
 * (object deleted). Absent on older backends = `pending`; an unknown value is `unknown`.
 */
export const SHA256_VERIFICATIONS = [
  'pending',
  'verified',
  'mismatch',
  'error',
  'unknown',
] as const;
export type Sha256Verification = (typeof SHA256_VERIFICATIONS)[number];
/**
 * Values the queue's `sha256_verification` filter offers: the contract's serde names except
 * `unknown` (a placeholder for states this build cannot name, never a server-side state).
 */
export const SHA256_FILTER_VALUES = ['pending', 'verified', 'mismatch', 'error'] as const;
export type Sha256FilterValue = (typeof SHA256_FILTER_VALUES)[number];
/** Maps any wire value onto the known union (ADR-0011 forward compatibility). */
export function sha256Verification(v: string): Sha256Verification {
  return (SHA256_VERIFICATIONS as readonly string[]).includes(v)
    ? (v as Sha256Verification)
    : 'unknown';
}

/** SEC-305: how the server's own read of the uploaded MP4's audio track names ended. */
export const FILE_AUDIO_CHECK_OUTCOMES = [
  'checked',
  'beyond_scan_limit',
  'no_moov',
  'truncated',
  'malformed',
  'unknown',
] as const;
export type FileAudioCheckOutcome = (typeof FILE_AUDIO_CHECK_OUTCOMES)[number];
/** Maps any wire value onto the known union; a newer backend's outcome becomes `unknown`. */
export function fileAudioCheckOutcome(v: string): FileAudioCheckOutcome {
  return (FILE_AUDIO_CHECK_OUTCOMES as readonly string[]).includes(v)
    ? (v as FileAudioCheckOutcome)
    : 'unknown';
}

/**
 * SEC-305 (T2.32, additive, staff-only): the server's own check of an uploaded clip's audio
 * tracks, read from the stored MP4, as opposed to what the desktop declared.
 */
export interface FileAudioCheck {
  outcome: FileAudioCheckOutcome;
  /** What the file says; `null` = could not tell (any outcome other than `checked`). */
  contains_private_audio: boolean | null;
  /** The file may carry private audio but the declaration said it does not. */
  declared_understates: boolean;
  /** Audio tracks whose name is not in the recorder's vocabulary (each counts as private). */
  unrecognised_tracks: number;
}

export interface AdminClipItem {
  clip: ClipMetadata;
  owner_steam_id: SteamId;
  owner_display_name: string;
  verified: boolean;
  review_status: ReviewStatus;
  review_note?: string | null;
  assigned_editor?: Uuid | null;
  tournament_name?: string | null;
  /** Short-lived presigned GET of a small JPEG poster. Absent on older backends / no thumbnail yet. */
  thumbnail_url?: string | null;
  /** Display name of `assigned_editor` (readable by editors, unlike `/v1/admin/users`). */
  assigned_editor_name?: string | null;
  /** T2.9 (additive): absent from older backends, which means `pending`. */
  sha256_verification?: Sha256Verification | null;
  /** Unix ms; present only when the clip was quarantined (`sha256_verification: mismatch`). */
  quarantined_at?: UnixMillis | null;
  /**
   * T2.17 (SEC-201, additive): a track may carry voice chat or microphone audio. Derived by the
   * server from stored metadata; omitted when false and on older backends.
   */
  contains_private_audio?: boolean;
  /** T2.32 (SEC-305, additive): absent = not checked (not uploaded, pending, or older backend). */
  file_audio_check?: FileAudioCheck | null;
}

export interface ReviewRequest {
  status: ReviewStatus;
  note?: string | null;
}

export interface AssignRequest {
  editor_user_id: Uuid;
}

export interface DownloadUrl {
  url: string;
  expires_at: UnixMillis;
}

export interface Collection {
  id: Uuid;
  name: string;
  description?: string | null;
  created_by?: Uuid | null;
  created_at: UnixMillis;
  item_count: number;
}

export interface CreateCollectionRequest {
  name: string;
  description?: string | null;
}

export interface UpdateCollectionRequest {
  name?: string | null;
  description?: string | null;
}

export interface ReorderCollectionRequest {
  clip_ids: Uuid[];
}

export interface AddCollectionItemRequest {
  clip_id: Uuid;
  position?: number | null;
}

export interface CollectionDetail {
  collection: Collection;
  items: AdminClipItem[];
}

export interface StorageByUser {
  user_id: Uuid;
  display_name: string;
  clips: number;
  bytes: number;
}

export interface StorageByDay {
  /** `YYYY-MM-DD` UTC */
  day: string;
  clips: number;
  bytes: number;
}

export interface StorageByStatus {
  review_status: ReviewStatus;
  clips: number;
  bytes: number;
}

export interface StorageAnalytics {
  total_clips: number;
  uploaded_clips: number;
  total_bytes: number;
  verified_clips: number;
  uploads_in_progress: number;
  uploads_aborted: number;
  by_review_status: StorageByStatus[];
  top_users: StorageByUser[];
  by_day: StorageByDay[];
  /** Uploaded clips whose declared sha256 is still `pending` (T2.15). Missing on older backends = 0. */
  sha256_pending: number;
  /** `uploaded_at` (Unix ms) of the oldest of those clips; absent when there is none. */
  sha256_oldest_pending_at?: number | null;
  /** Maintenance job panics since this API process started (T2.17). Missing = 0. Alert on increase. */
  maintenance_job_panics?: number;
}

/** Highlight-engine ingest counters (T2.15, F-34). Missing fields read as 0. */
export interface HighlightEngineCounters {
  received: number;
  accepted: number;
  ignored_clock: number;
  ignored_stale: number;
  ignored_late: number;
  ignored_duplicate: number;
  ignored_outside_match: number;
  pending: number;
}

export interface ServerEngineCounters extends HighlightEngineCounters {
  server_id: Uuid;
}

/** `GET /v1/admin/stats/telemetry` (admin). 404 `not_found` when no engine is attached. */
export interface TelemetryEngineStats {
  max_event_age_ms: number;
  totals: HighlightEngineCounters;
  servers: ServerEngineCounters[];
  /** Matches closed after 6 h without events. Absent on older servers. */
  expired_matches?: number | null;
  /** Summed engine state sizes. Absent on older servers. */
  state?: EngineStateSummary | null;
}

/** Mirror of `EngineStateSummary` (all `u64`, serde default). */
export interface EngineStateSummary {
  servers: number;
  matches: number;
  ended_matches: number;
  scrims: number;
  players: number;
  pending: number;
  buffered: number;
  dedupe_ids: number;
  bound_match_ids: number;
  floors: number;
}

export interface RegisterServerRequest {
  name: string;
  region: Region;
}

export interface ServerSecret {
  server_id: Uuid;
  /** Shown exactly once. */
  secret: string;
}

export interface GameServerInfo {
  server_id: Uuid;
  name: string;
  region: Region;
  active: boolean;
  created_at: UnixMillis;
  rotated_at?: UnixMillis | null;
  last_seen_at?: UnixMillis | null;
}

export interface AdminUser {
  user_id: Uuid;
  steam_id: SteamId;
  display_name: string;
  avatar_url?: string | null;
  roles: Role[];
  created_at: UnixMillis;
  last_login_at: UnixMillis;
}

export interface SetRolesRequest {
  roles: Role[];
}

export interface AdminTournament {
  id: Uuid;
  name: string;
  match_count: number;
  created_at: UnixMillis;
}

export interface AdminMatchTeam {
  team_key: string;
  name: string;
  score: number;
}

/**
 * Mirror of `realtime::LiveTeam`. `alive` is omitted for players (ADR-0012); this staff console
 * may receive it, but must tolerate its absence. Live data is staff-only: never shown to players.
 */
export interface LiveTeam {
  team_key: string;
  name: string;
  score: number;
  alive?: number;
  size: number;
}

export interface AdminMatch {
  id: Uuid;
  server_id: Uuid;
  format: TeamFormat;
  region: Region;
  tournament_id?: Uuid | null;
  tournament_name?: string | null;
  external_ref?: string | null;
  /** `live` | `ended` */
  status: string;
  started_at: UnixMillis;
  ended_at?: UnixMillis | null;
  teams: AdminMatchTeam[];
  clip_count: number;
}

// ---- monitoring credentials (ADR-0016, F-64) ------------------------------------------------

export const MONITORING_CREDENTIAL_STATUSES = ['active', 'expired', 'revoked', 'unknown'] as const;
export type MonitoringCredentialStatus = (typeof MONITORING_CREDENTIAL_STATUSES)[number];
/** Maps any wire status onto the known union (a newer backend's status becomes `unknown`). */
export function monitoringCredentialStatus(s: string): MonitoringCredentialStatus {
  return (MONITORING_CREDENTIAL_STATUSES as readonly string[]).includes(s)
    ? (s as MonitoringCredentialStatus)
    : 'unknown';
}

/** Limits mirrored from `csl_contracts::monitoring`. */
export const MONITORING_NAME_MAX = 64;
export const MONITORING_DAYS_MAX = 90;
export const MONITORING_DAYS_DEFAULT = 90;
export const MONITORING_ACTIVE_MAX = 5;

/** `MonitoringCredentialSummary`: never carries the secret or its hash. */
export interface MonitoringCredentialSummary {
  id: Uuid;
  name: string;
  status: MonitoringCredentialStatus;
  created_at: UnixMillis;
  /** `null` after the creating account was deleted. */
  created_by?: Uuid | null;
  created_by_name?: string | null;
  expires_at: UnixMillis;
  last_used_at?: UnixMillis | null;
  last_used_ip?: string | null;
  revoked_at?: UnixMillis | null;
}

export interface MonitoringCredentialCreateRequest {
  /** 1..=64 characters after trimming. */
  name: string;
  /** 1..=90; omitted = 90. */
  expires_in_days?: number;
}

/** 201 body of the create call. `token` is shown once and must never be stored. */
export interface MonitoringCredentialCreated {
  credential: MonitoringCredentialSummary;
  token: string;
}

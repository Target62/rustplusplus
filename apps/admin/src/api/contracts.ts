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
  | { type: 'manual' };

export type HighlightKindTag = HighlightKind['type'];
export const HIGHLIGHT_KIND_TAGS: readonly HighlightKindTag[] = [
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
}

export interface MatchContext {
  match_id: Uuid;
  tournament_id?: Uuid | null;
  tournament_name?: string | null;
  format: TeamFormat;
  region: Region;
  round?: number | null;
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

export interface AdminClipItem {
  clip: ClipMetadata;
  owner_steam_id: SteamId;
  owner_display_name: string;
  verified: boolean;
  review_status: ReviewStatus;
  review_note?: string | null;
  assigned_editor?: Uuid | null;
  tournament_name?: string | null;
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

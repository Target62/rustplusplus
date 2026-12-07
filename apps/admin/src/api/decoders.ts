import {
  DecodeError,
  arr,
  bool,
  literal,
  num,
  obj,
  opt,
  page,
  str,
  tagged,
  type Decoder,
} from './decode';
import {
  HIGHLIGHT_KIND_TAGS,
  monitoringCredentialStatus,
  fileAudioCheckOutcome,
  sha256Verification as toSha256Verification,
} from './contracts';
import type {
  MonitoringCredentialCreated,
  MonitoringCredentialSummary,
  AdminClipItem,
  AdminMatch,
  AdminMatchTeam,
  AdminTournament,
  AdminUser,
  ApiErrorBody,
  AudioTrackInfo,
  ClipMetadata,
  Collection,
  CollectionDetail,
  DeviceAuthStart,
  DeviceTokenResponse,
  DownloadUrl,
  FileAudioCheck,
  GameServerInfo,
  Highlight,
  HighlightKind,
  HighlightSource,
  LiveTeam,
  Me,
  MatchContext,
  Region,
  ReviewStatus,
  Role,
  ServerSecret,
  Sha256Verification,
  HighlightEngineCounters,
  StorageAnalytics,
  EngineStateSummary,
  TelemetryEngineStats,
  TeamFormat,
  TokenPair,
  UploadStatus,
  VideoInfo,
} from './contracts';

/** Forward compatible: unknown strings map to `other` (ADR-0011). */
function lenientLiteral<const T extends string>(fallback: T, ...known: readonly T[]): Decoder<T> {
  return (v, p = '') => {
    if (typeof v !== 'string') throw new DecodeError(p, 'string');
    return (known as readonly string[]).includes(v) ? (v as T) : fallback;
  };
}
const region: Decoder<Region> = lenientLiteral<Region>('other', 'na', 'eu', 'other');
const teamFormat: Decoder<TeamFormat> = lenientLiteral<TeamFormat>(
  'other',
  '1v1',
  '2v2',
  '5v5',
  '8v8',
  'other',
);
const role: Decoder<Role> = literal('player', 'editor', 'admin');
const reviewStatus: Decoder<ReviewStatus> = literal(
  'pending',
  'approved',
  'rejected',
  'needs_edit',
);

const decodeKnownHighlightKind: Decoder<HighlightKind> = tagged<HighlightKind>('type', {
  kill: obj({ type: literal('kill') }),
  multi_kill: obj({ type: literal('multi_kill'), count: num }),
  kill_streak: obj({ type: literal('kill_streak'), count: num }),
  clutch: obj({ type: literal('clutch'), opponents: num }),
  team_wipe: obj({ type: literal('team_wipe'), team_size: num }),
  round_win: obj({ type: literal('round_win') }),
  match_win: obj({ type: literal('match_win') }),
  headshot: obj({ type: literal('headshot') }),
  long_shot: obj({ type: literal('long_shot'), distance_m: num }),
  manual: obj({ type: literal('manual') }),
  unknown: obj({ type: literal('unknown') }),
});

/** Unknown `type` tags (newer backend) degrade to `{type:'unknown'}`; known tags stay strict. */
export const decodeHighlightKind: Decoder<HighlightKind> = (v, p = '') => {
  if (typeof v === 'object' && v !== null && !Array.isArray(v)) {
    const t = (v as { type?: unknown }).type;
    if (typeof t === 'string' && !HIGHLIGHT_KIND_TAGS.includes(t as HighlightKind['type'])) {
      return { type: 'unknown' };
    }
  }
  return decodeKnownHighlightKind(v, p);
};

export const decodeHighlightSource: Decoder<HighlightSource> = tagged<HighlightSource>('type', {
  telemetry: obj({ type: literal('telemetry'), verified: bool }),
  manual: obj({ type: literal('manual') }),
});

export const decodeHighlight: Decoder<Highlight> = obj<Highlight>({
  id: str,
  player: str,
  kinds: arr(decodeHighlightKind),
  score: num,
  window: obj({ start_ms: num, end_ms: num }),
  peak_ms: num,
  event_ids: arr(str),
  match_id: opt(str),
  round: opt(num),
  source: decodeHighlightSource,
  title: str,
});

const videoInfo: Decoder<VideoInfo> = obj<VideoInfo>({
  codec: literal('h264', 'hevc', 'av1'),
  width: num,
  height: num,
  fps: num,
  bitrate_kbps: num,
  encoder: opt(str),
});

const audioTrack: Decoder<AudioTrackInfo> = obj<AudioTrackInfo>({
  index: num,
  role: literal('mix', 'game', 'voice', 'microphone'),
  codec: literal('aac', 'opus'),
  sample_rate: num,
  channels: num,
  bitrate_kbps: num,
  sources: opt(arr(literal('mix', 'game', 'voice', 'microphone'))),
});

export const decodeMatchContext: Decoder<MatchContext> = obj<MatchContext>({
  match_id: str,
  tournament_id: opt(str),
  tournament_name: opt(str),
  format: teamFormat,
  region,
  round: opt(num),
  teams: arr(str, true),
  map: opt(str),
});

export const decodeUploadStatus: Decoder<UploadStatus> = tagged<UploadStatus>('type', {
  not_uploaded: obj({ type: literal('not_uploaded') }),
  queued: obj({ type: literal('queued') }),
  uploading: obj({ type: literal('uploading'), bytes_sent: num, bytes_total: num }),
  paused: obj({ type: literal('paused') }),
  uploaded: obj({ type: literal('uploaded'), uploaded_at: num }),
  failed: obj({ type: literal('failed'), error: str, retryable: bool }),
});

const boolDefault =
  (def: boolean): Decoder<boolean> =>
  (v, p) =>
    v === undefined ? def : bool(v, p);

export const decodeClip: Decoder<ClipMetadata> = obj<ClipMetadata>({
  id: str,
  owner: opt(str),
  created_at: num,
  title: str,
  duration_ms: num,
  video: videoInfo,
  audio_tracks: arr(audioTrack, true),
  size_bytes: num,
  sha256: opt(str),
  highlight: opt(decodeHighlight),
  match_context: opt(decodeMatchContext),
  local_path: opt(str),
  upload: decodeUploadStatus,
  favorite: boolDefault(false),
  tags: arr(str, true),
});

/** Forward compatible: an unknown verification state decodes as `unknown`. */
export const decodeSha256Verification: Decoder<Sha256Verification> = (v, p = '') =>
  toSha256Verification(str(v, p));

/** Absent or unknown outcome decodes to `unknown` (never throws); a wrong type still does. */
const fileAudioOutcome: Decoder<FileAudioCheck['outcome']> = (v, p = '') =>
  v === undefined ? 'unknown' : fileAudioCheckOutcome(str(v, p));

const nullableBool: Decoder<boolean | null> = (v, p = '') =>
  v === undefined || v === null ? null : bool(v, p);

export const decodeFileAudioCheck: Decoder<FileAudioCheck> = obj<FileAudioCheck>({
  outcome: fileAudioOutcome,
  contains_private_audio: nullableBool,
  declared_understates: boolDefault(false),
  unrecognised_tracks: (v, p = '') => (v === undefined ? 0 : num(v, p)),
});

export const decodeAdminClipItem: Decoder<AdminClipItem> = obj<AdminClipItem>({
  clip: decodeClip,
  owner_steam_id: str,
  owner_display_name: str,
  verified: bool,
  review_status: reviewStatus,
  review_note: opt(str),
  assigned_editor: opt(str),
  tournament_name: opt(str),
  thumbnail_url: opt(str),
  assigned_editor_name: opt(str),
  sha256_verification: opt(decodeSha256Verification),
  quarantined_at: opt(num),
  contains_private_audio: boolDefault(false),
  file_audio_check: opt(decodeFileAudioCheck),
});

export const decodeQueuePage = page(decodeAdminClipItem);

const collection: Decoder<Collection> = obj<Collection>({
  id: str,
  name: str,
  description: opt(str),
  created_by: opt(str),
  created_at: num,
  item_count: num,
});
export const decodeCollection = collection;
export const decodeCollectionPage = page(collection);
export const decodeCollectionDetail: Decoder<CollectionDetail> = obj<CollectionDetail>({
  collection,
  items: arr(decodeAdminClipItem),
});

export const decodeDownloadUrl: Decoder<DownloadUrl> = obj({ url: str, expires_at: num });

/** serde `#[serde(default)] u64`: absent reads as 0; a wrong type is still a decode error. */
const num0: Decoder<number> = (v, p = '') => (v === undefined ? 0 : num(v, p));

export const decodeStorage: Decoder<StorageAnalytics> = obj<StorageAnalytics>({
  total_clips: num,
  uploaded_clips: num,
  total_bytes: num,
  verified_clips: num,
  uploads_in_progress: num,
  uploads_aborted: num,
  by_review_status: arr(obj({ review_status: reviewStatus, clips: num, bytes: num })),
  top_users: arr(obj({ user_id: str, display_name: str, clips: num, bytes: num })),
  by_day: arr(obj({ day: str, clips: num, bytes: num })),
  sha256_pending: num0,
  sha256_oldest_pending_at: opt(num),
  maintenance_job_panics: num0,
});

const engineCounters = {
  received: num0,
  accepted: num0,
  ignored_clock: num0,
  ignored_stale: num0,
  ignored_late: num0,
  ignored_duplicate: num0,
  ignored_outside_match: num0,
  pending: num0,
};
export const decodeTelemetryStats: Decoder<TelemetryEngineStats> = obj<TelemetryEngineStats>({
  max_event_age_ms: num,
  totals: obj<HighlightEngineCounters>(engineCounters),
  servers: arr(obj({ server_id: str, ...engineCounters }), true),
  expired_matches: opt(num),
  state: opt(
    obj<EngineStateSummary>({
      servers: num0,
      matches: num0,
      ended_matches: num0,
      scrims: num0,
      players: num0,
      pending: num0,
      buffered: num0,
      dedupe_ids: num0,
      bound_match_ids: num0,
      floors: num0,
    }),
  ),
});

export const decodeServerSecret: Decoder<ServerSecret> = obj({ server_id: str, secret: str });
export const decodeServers: Decoder<GameServerInfo[]> = arr(
  obj<GameServerInfo>({
    server_id: str,
    name: str,
    region,
    active: bool,
    created_at: num,
    rotated_at: opt(num),
    last_seen_at: opt(num),
  }),
);

export const decodeAdminUser: Decoder<AdminUser> = obj<AdminUser>({
  user_id: str,
  steam_id: str,
  display_name: str,
  avatar_url: opt(str),
  roles: arr(role),
  created_at: num,
  last_login_at: num,
});
export const decodeUserPage = page(decodeAdminUser);

export const decodeLiveTeam: Decoder<LiveTeam> = obj<LiveTeam>({
  team_key: str,
  name: str,
  score: num,
  alive: opt(num) as Decoder<number | undefined>,
  size: num,
});

export const decodeTournamentPage = page(
  obj<AdminTournament>({ id: str, name: str, match_count: num, created_at: num }),
);

const matchTeam: Decoder<AdminMatchTeam> = obj({ team_key: str, name: str, score: num });
export const decodeMatchPage = page(
  obj<AdminMatch>({
    id: str,
    server_id: str,
    format: teamFormat,
    region,
    tournament_id: opt(str),
    tournament_name: opt(str),
    external_ref: opt(str),
    status: str,
    started_at: num,
    ended_at: opt(num),
    teams: arr(matchTeam),
    clip_count: num,
  }),
);

// auth
export const decodeDeviceAuthStart: Decoder<DeviceAuthStart> = obj({
  device_code: str,
  user_code: str,
  verification_url: str,
  expires_in_s: num,
  poll_interval_s: num,
});
export const decodeTokenPair: Decoder<TokenPair> = obj({
  access_token: str,
  access_expires_at: num,
  refresh_token: str,
});
export const decodeDeviceToken: Decoder<DeviceTokenResponse> = tagged<DeviceTokenResponse>(
  'status',
  {
    pending: obj({ status: literal('pending') }),
    expired: obj({ status: literal('expired') }),
    denied: obj({ status: literal('denied') }),
    slow_down: obj({ status: literal('slow_down'), interval_s: num }),
    complete: obj({ status: literal('complete'), tokens: decodeTokenPair }),
  },
);
export const decodeMe: Decoder<Me> = obj<Me>({
  user_id: str,
  steam_id: str,
  display_name: str,
  avatar_url: opt(str),
  roles: arr(role),
  csl_account: opt(
    obj({ csl_player_id: str, display_name: str, team_name: opt(str), linked_at: num }),
  ),
});
export const decodeApiError: Decoder<ApiErrorBody> = obj({ code: str, message: str });

// ---- monitoring credentials (ADR-0016) ---------------------------------------------------

/** Unknown statuses decode as `unknown` (never throws); a non-string still does. */
export const decodeMonitoringCredentialStatus: Decoder<MonitoringCredentialSummary['status']> = (
  v,
  p = '',
) => monitoringCredentialStatus(str(v, p));

export const decodeMonitoringCredential: Decoder<MonitoringCredentialSummary> =
  obj<MonitoringCredentialSummary>({
    id: str,
    name: str,
    status: decodeMonitoringCredentialStatus,
    created_at: num,
    created_by: opt(str),
    created_by_name: opt(str),
    expires_at: num,
    last_used_at: opt(num),
    last_used_ip: opt(str),
    revoked_at: opt(num),
  });

export const decodeMonitoringCredentials: Decoder<MonitoringCredentialSummary[]> = arr(
  decodeMonitoringCredential,
);

export const decodeMonitoringCredentialCreated: Decoder<MonitoringCredentialCreated> =
  obj<MonitoringCredentialCreated>({
    credential: decodeMonitoringCredential,
    token: str,
  });

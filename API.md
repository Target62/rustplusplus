# API Contracts

Types referenced here are defined in `crates/csl-contracts` (module in brackets). That crate is
authoritative; this file is the endpoint/command index. Changes: see CLAUDE.md. Wire changes
and their before/after JSON: DECISIONS.md ADR-0011 (and ADR-0012/0013/0014).

General wire rules (ADR-0011): JSON, `snake_case`; tagged enums use `"type"` (or `"status"`
for `DeviceTokenResponse`). `SteamId` is a decimal **string** of an individual SteamID64
(`76561197960265729..=76561202255233023`; numbers in range are still accepted). Floats are
always finite on the wire; readers accept `null` for a float and use its documented fallback.
Clients ignore unknown fields; message/event/kind enums have an `unknown`/`other` catch-all
(ignored by receivers); command/authority enums (`Role`, `RecorderCommand`,
`DeviceTokenResponse`, `RegisterServerRequest.region`) stay strict.

## 1. Backend REST (`services/api`), base `https://api.<domain>/v1`

Auth: `Authorization: Bearer <access_token>` unless **public**. Errors: `ApiError` [api]
`{code, message}`; `code` is a plain string from `ApiErrorCode` (unknown codes →
`ApiErrorCode::Unknown`, treat by HTTP status): 400 `validation_failed`, 401 `unauthorized`,
403 `forbidden`, 404 `not_found`, 409 `conflict` / `duplicate_clip`, 413 `too_large`,
429 `rate_limited` (`Retry-After`), 502 `storage_error`, 5xx `internal`. Error bodies may carry
extra fields (e.g. `ClipConflict`). T2.2b: 403 `reauth_required` (+`reauth_window_s`; since
T2.8 the typed `ApiErrorCode::ReauthRequired`, older clients decode it as `Unknown` → treat as
403, sign in again and retry) for role changes and server secret operations from a session older
than 10 min, and (T2.13a, SEC-204) for `DELETE /v1/me` from any user's session older than 10 min;
quota errors carry `reason`
(`quota_exceeded` → 413, `daily_upload_cap` → 429), `tier`, `limit_bytes`, `used_bytes`.
T2.8 (F-25) `reason` values: `upload_capacity` (429 + `Retry-After: 60`, global in-flight upload
cap), `not_mp4` (400 on upload complete). With `CSL_TLS_TERMINATED_UPSTREAM=true` every response
carries `Strict-Transport-Security: max-age=31536000; includeSubDomains`.
T2.9 (F-27) `reason: quarantined` (409 on `POST /v1/clips/{id}/upload` and on the admin
download of a quarantined clip).
T2.15 (m-25): the `reason` vocabulary is the shared enum `csl_contracts::api::ApiReason` (decode
it next to `ApiError` with `ApiErrorReason`); unknown strings decode as `unknown`, so adding a
reason is additive. The server emits reasons only through that enum.

**Deployment modes (ADR-0018; phases 0–2 implemented).** `CSL_CLUSTER_MODE` decides how
`services/api` shares state between processes. The wire is the same in both modes:
`PROTOCOL_VERSION` is unchanged, and the only additions are the `postgres`-only fields marked
below (additive, ADR-0003).
* `single` (the default): one process. Realtime pushes (`goodbye{session_revoked}`,
  `highlight_detected`, `clip_quarantined`, the match fan-out) go through the in-process hub, the
  highlight engine and the maintenance jobs run in that process, and every counter is the
  process's own.
* `postgres` (starts since phase 2): revocations, highlights, quarantine notices and the match
  fan-out reach every instance through a PostgreSQL `LISTEN/NOTIFY` bus (internal to
  `services/api`, not a contract; a lost notification is recovered by catch-up, §3). The
  highlight engine runs on one elected engine leader and the maintenance jobs on one maintenance
  leader. The telemetry stats and `maintenance_job_panics` are cluster-wide, and
  `/health/ready`, `GET /v1/admin/storage` and `GET /v1/monitor/storage` gain the
  `postgres`-only behaviour their rows describe. `CSL_WS_REVALIDATE_S` above 60 is a startup
  error.
* **Exactly one instance until ADR-0018 phase 3, in either mode.** The deploy files run one
  machine. More than one instance is unsupported until phase 3 is done: the two-instance test
  suite in CI, Agent 10's measurements, Agent 11's reviews, the alerts and the documented
  deployment prerequisites. The mode is changed only while one instance runs.
* **Rate limits and socket caps are per instance in both modes.** Every `429` budget in this
  file (the `CSL_RL_*` classes, the realtime upgrade limits, the socket caps, the
  monitoring-credential limit) is counted by the instance that serves the request. With N
  instances, a client whose requests reach all of them gets up to N × each budget. That is the
  accepted bound for N ≤ 3 (ADR-0018 Decision 3), and an honest client is unaffected. The
  upload capacity cap and the storage quotas are enforced in the database and are cluster-wide.
  The ADR-0017 refresh retry window is per instance too (Decision 6): a retry that reaches
  another instance counts as reuse.

Cursor pagination: `PageQuery` `?cursor=&limit=` (default 50, max 200) → `Page<T>`.

| Method & path | Auth | Request → Response |
|---|---|---|
| `GET /health`, `GET /health/ready` | public | `Health` `{status:"ok"}` (ready checks DB; 503 with `Retry-After: 5` and `{code:"unavailable", message:"database unavailable"}` otherwise; no `/v1`). Additive, `CSL_CLUSTER_MODE=postgres` only (ADR-0018 Decision 2, Readiness; never in the default `single` mode): ready also answers 503 with `Retry-After: 5` and `{code:"unavailable", message:"cluster bus unavailable"}` while this instance's cluster listener has failed for 15 s (its own heartbeat gets no echo, or the listener has not been listening) **and** another instance's bus worked after this one's stopped, so the fault is local; a cluster-wide bus fault always leaves the instance with the latest heartbeat echo at 200, and every instance when the fault hits all at once (T2.99). `/health` is unchanged |
| `GET /v1/time` | public | → `ServerTime` |
| `POST /v1/auth/device` | public, IP-limited | → `DeviceAuthStart` |
| `GET /auth/steam/start?user_code=` (also `GET /auth/steam/deny`) | public (browser) | HTML confirmation page (code, request age, requester IP/app, different-network warning); sets the `__Host-csl_csrf` cookie. Never changes state |
| `POST /auth/steam/start` form `user_code, csrf[, confirm=1]` | public (browser), CSRF + same-origin | 303 → Steam OpenID; sets `__Host-csl_login` (Secure, HttpOnly, SameSite=Lax, Path=/, 15 min) whose hash binds the request to this browser (SEC-001). 403 bad CSRF, 409 bound to another browser |
| `POST /auth/steam/deny` form `user_code, csrf` | public (browser), CSRF + same-origin | marks the request `denied`; HTML |
| `GET /auth/steam/callback?user_code=&state=&openid.*` | public (browser) + `__Host-csl_login` cookie | 400 without the confirming browser's cookie; verifies the assertion (`check_authentication`), approves device; HTML; clears the cookie |
| `POST /v1/auth/device/token` | public | `DeviceTokenRequest` → `DeviceTokenResponse` (`pending` / `slow_down{interval_s}` / `approved` / `denied` / `expired`; **200** for all, ADR-0011). `Cache-Control: no-store` and `Pragma: no-cache` (T2.48, ADR-0017 D17-11; also `POST /v1/auth/device`, the server-secret routes and `/v1/admin/monitoring-credentials`) |
| `POST /v1/auth/refresh` | public, IP-limited | `RefreshRequest` → `TokenPair` (rotates; reuse → 401 + family revoked; that family's open sockets get `Goodbye{session_revoked}` at once, F-31). Responses (200 and errors) carry `Cache-Control: no-store` and `Pragma: no-cache` (T2.48). A refresh that waited on the token row lock re-reads the family after the lock, so a family revoked meanwhile gives 401 and no new pair (T2.48, D17-04 (i)). **ADR-0017, implemented (T2.55), off by default (amends ADR-0010; `CSL_REFRESH_GRACE_S=0` until the deployment's client-IP resolution is verified, then 30..=120 and below `CSL_ACCESS_TTL_S`, recommended 60; `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP`, default false, is for tests and LAN only; see `services/api/README.md`):** within G seconds of a token's use, the same token presented again from the same IP bucket (window armed only for a global unicast, non-proxy client address), while its successor is unused, the successor's access token has never been used, and the window was not used on the previous rotation, gets the **identical** `TokenPair` again instead of a revocation (idempotent retry after a lost response). Anything else for a used token revokes as today. A retry that straddles a server restart or reaches another instance is reuse (today's behaviour). No wire change. Clients retry a failed refresh (transport error, timeout, **408** from the server's 30 s request timeout, 5xx, 429) with the same token, 10 s per attempt, for at most 30 s, then report offline (not signed out); 401 is never retried. A replayed token inside the window answers 200 with the same body as its first use; the first replay writes audit `auth.refresh_grace {seconds_since_use}` (later replays are only counted). Reuse audit rows carry `{reason}`: `outside_window`, `successor_used`, `not_armed`, `no_nonce`, `key_unavailable`, `ip_mismatch`, `consecutive_replay`, `derivation_mismatch`, `access_used`; with the window off every reuse is `outside_window`. The first authenticated request made with each access token (the realtime upgrade counts) sets its `first_used_at` (one conditional UPDATE per token; if that write fails the request fails) |
| `GET /v1/monitor/storage` | monitoring credential or admin (ADR-0016) | → `MonitoringStorageHealth` [monitoring]: aggregate subset of `StorageAnalytics` (no `top_users`, no `by_day`; same field names); includes the optional `cluster` object as in `GET /v1/admin/storage` |
| `GET /v1/monitor/telemetry` | monitoring credential or admin (ADR-0016) | → `TelemetryEngineStats` (the same ≥ 60 s delayed snapshot as `GET /v1/admin/stats/telemetry`; 404 without an engine) |
| `POST /v1/auth/logout` | user | 204, revokes the refresh family (its open sockets get `Goodbye{session_revoked}` at once, F-31) |
| `GET /v1/me` | user | → `Me` |
| `GET /v1/me/export` | user, 2/min | → `AccountExport` (`format_version` 2; profile, clips, sessions, highlights; SEC-208, additive: `clip_states` (review status/note/time, `has_thumbnail`, `sha256_verification`, `quarantined_at` per clip), `audit` (own actions with their IP; actions others took on the account, `by_me: false`, without actor or IP; ≤ 10 000), `matches` (rosters naming the caller's SteamID: own team, teams and scores, round winners; ≤ 5 000), `telemetry_events_count`; `Content-Disposition: attachment`) |
| `DELETE /v1/me` | user, **recent login** (session ≤ 10 min old, else 403 `reauth_required`, SEC-204) | 204: revokes sessions (open sockets get `Goodbye{session_revoked}` at once, F-31), deletes clips/objects/rows and the highlights detected for the SteamID (SEC-207), anonymises audit (actor, IP, `steam_id`/`owner`/`editor` details; SEC-009/207); tournament telemetry and match rosters are kept (see SECURITY.md); object deletion runs for at most 10 s inside the request (T2.15, m-8), the rest is finished by the maintenance job (the account and its rows are gone either way); 409 for the last admin |
| `POST /v1/clips` | user | `RegisterClipRequest` → 201 `ClipMetadata` / 200 (same id, same owner) / 409 `ClipConflict` (`duplicate_clip`, same sha256 among the owner's clips whose hash is not disproven: pending, verified or error count, `mismatch` does not, F-27) / 409 `ApiError` `conflict` (id owned by another user) / 400 (manual highlight with non-manual kinds). `match_context` is rebuilt from the server's match row (roster members only), incl. `map` (F-19; absent when the server did not report one; a client-sent `map` is discarded) |
| `GET /v1/clips?cursor=&limit=` | user | → `Page<ClipMetadata>` (own clips) |
| `GET /v1/clips/{id}` | owner/editor | → `ClipMetadata` |
| `DELETE /v1/clips/{id}` | owner/admin | 204 (object + thumbnail + row) |
| `POST /v1/clips/{id}/thumbnail` | owner | `ThumbnailUploadRequest {content_type:"image/jpeg", size_bytes 128..=524288}` → `DownloadUrl` (presigned PUT of `thumbs/{user}/{clip}.jpg`, type and length signed, ≤ 15 min); 409 for a quarantined clip (SEC-209) |
| `POST /v1/clips/{id}/thumbnail/complete` | owner | 204 (HEAD: present, `image/jpeg`, 128 B..512 KiB; SEC-209: a ranged read of the first 16 bytes must be a JPEG SOI + JFIF (APP0) or Exif (APP1) header → `has_thumbnail`); 409 not uploaded or quarantined; 400 wrong object (deleted) |
| `POST /v1/clips/{id}/upload` | owner, per-user limited | `CreateUploadRequest` → `CreateUploadResponse` (409 `reason: quarantined` for a quarantined clip, F-27; resumes an active upload; `completed_parts` lists only parts stored with the planned size). Quota tiers (SEC-007): player 5 GiB stored / 5 GiB per 24 h, rostered (on a CSL match roster) 50 GiB / 20 GiB, staff unlimited → 413 / 429. Global cap on the declared bytes of all active uploads (`CSL_UPLOAD_INFLIGHT_MAX_BYTES`, F-25) → 429 `rate_limited`, `reason: upload_capacity`, `Retry-After: 60` (a resume is never refused). T2.13a (M-1): two-phase; the checks reserve the upload (`uploads.state = 'creating'`, counted by every cap) in a short transaction, the provider session is created with no lock or connection held, then recorded; a provider failure releases the reservation (502 `storage_error`); a clip deleted meanwhile → 409; orphaned reservations are aborted by the maintenance prune after 10 min |
| `POST /v1/uploads/{id}/parts` | owner, per-user limited | `PresignPartsRequest` → `PresignPartsResponse` (each URL signs `content-length` = planned part size: all parts `part_size` ≥ 5 MiB, the last the remainder) |
| `POST /v1/uploads/{id}/complete` | owner, per-user limited | `CompleteUploadRequest` → `ClipMetadata` (idempotent, also after a provider-side completion; part sizes/ETags checked against `ListParts` first, 400 + `part_number` on a mismatch; resolves a pending `highlight_id`). F-25: `HEAD` size must equal `size_bytes`, then a ranged read of the first KiB must be an MP4 (`ftyp` with an MP4 brand + a plausible next box); otherwise the object is deleted, the upload aborted and 400 `validation_failed` `reason: not_mp4`. 409 `conflict` if the upload was aborted (also by a concurrent abort, m-2). `sha256` is **not** hashed here: it stays client-declared until the asynchronous verifier (F-27, see "Upload integrity" below) checks it |
| `DELETE /v1/uploads/{id}` | owner | 204 abort (idempotent); 409 once completed. T2.15 (m-2): complete and abort race safely: each only changes an upload that is still active, so whichever commits first wins and the other gets 409 (complete of an aborted upload) or 409 (abort of a completed one). The server also aborts uploads still `created`/`uploading` after `CSL_UPLOAD_REAP_AFTER_S` (default 3 days, the bucket's multipart lifecycle), with the same effect as this call (audit `upload.reaped`); a later `complete` gets 409 (T2.64, F-77) The stuck-upload reaper never aborts an upload the storage provider has already assembled: after a NoSuchUpload it HEADs the object, which counts as assembled only if its size matches the declared size and its `Last-Modified` is not older than the upload's creation minus 5 minutes (a stale object is ignored and the upload reaped); a matching object never pins an upload beyond the reap age plus 7 days, after which the upload is reaped, the object kept and the audit row records `assembled_object_kept`. A provider failure backs that upload off 15 min doubling up to 24 h, and a run stops after 10 provider failures or 10 minutes (T2.80, T2.85). |
| `GET /v1/realtime` | user (WS) | `ClientMessage` ⇄ `ServerMessage` [realtime]; token in `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (or `Authorization: Bearer`); **`?access_token=` is refused with 400** (SEC-013). 429 `rate_limited` + `Retry-After` over the upgrade rate or socket caps (SEC-021, §3). A plain GET without the WebSocket upgrade headers answers `400` (plain-text body) before authentication is checked, with or without a token; `401` applies only to an upgrade request without a valid token (T2.64) |
| `GET /v1/matches/live` | user | → `Option<LiveMatch>` (`null` when the caller is on no live roster, staff included; `LiveTeam.alive` always omitted, ADR-0012/0012a; `map` when the server reported one, F-19) |
| `POST /v1/telemetry/batch` | HMAC (server) | `TelemetryBatch` [telemetry] → `TelemetryAck {accepted, duplicates, ignored}` (≤ 1 MiB). `match_started.map` (F-19) optional; when present it must satisfy `is_valid_map_name` (1–64 printable chars) else 400; stored on the match, a later start without `map` keeps it |

`POST /v1/clips` trust model (ADR-0011 C-5, ADR-0014): the owner comes from the token;
`RegisterClipRequest` has no `owner`/`local_path`/`upload`/`favorite`. A highlight is sent as
`highlight_id` (the id from `HighlightDetected`); the backend copies kinds/score/window/match
from its own row and sets `verified` only if that highlight belongs to the caller's SteamID.
Hotkey clips send `manual_highlight` (`source: manual`, kinds all `manual`), never verified.
The deprecated `highlight` field (full client highlight) is accepted for one release: only its
`id` is used.

**Upload integrity (T2.9, F-27).** A clip's `sha256` is **client-declared until verified**: the
API never sees the bytes (they go straight to R2), so `complete` checks only the part plan, the
size and the MP4 header. A background job (`CSL_MAINT_SHA256_INTERVAL_S`, default 60 s; batch
`CSL_MAINT_SHA256_BATCH` 20, `CSL_MAINT_SHA256_MAX_BYTES` 20 GiB per run,
`CSL_MAINT_SHA256_CONCURRENCY` 2, `CSL_MAINT_SHA256_MAX_ATTEMPTS` 5) streams each uploaded object
once through SHA-256 and sets the clip's state (`AdminClipItem.sha256_verification`):
`pending` → `verified`, or `mismatch` (quarantine), or `error` (storage failures after the
retries, or object missing; the clip stays available but unverified). Quarantine: the object is
deleted, the clip becomes `not_uploaded` with `quarantined_at` (hidden from the queue,
collections, review/assign and downloads; `GET /v1/admin/clips/{id}` still shows it), uploading
it again is refused (409 `reason: quarantined`; delete and re-register), an audit entry
`clip.quarantine` records the declared and actual hashes, and the owner's open sockets get
`clip_quarantined{clip_id, reason:"sha256_mismatch"}`. Consumers must not treat `sha256` as
proof of content unless `sha256_verification` is `verified`.
Verifier liveness (T2.15, m-3/m-4): a claimed clip's lease accounts for its place in the batch;
a panicking run is logged and retried at the next interval; `GET /v1/admin/storage` reports the
backlog (`sha256_pending`, `sha256_oldest_pending_at`) so a verifier that is not running is
visible (alert when the oldest pending clip is more than a few minutes old).

**Server file audio check (SEC-305, ADR-0013 amendment 3).** The client's `audio_tracks[].sources`
are only a declaration. After upload the backend reads the stored MP4's audio track `hdlr` names
(during the SHA-256 verification stream; `moov` is found wherever it is and buffered up to 16 MiB) and classifies them
with `csl_contracts::audio_names::classify_audio_handler_name` (fail closed: unrecognised names
count as private). The result is `AdminClipItem.file_audio_check` (staff-only; never in a player
response or the account export):

| Field | Meaning |
|---|---|
| `outcome` | `checked` (all tracks read), `beyond_scan_limit` (`moov` larger than 16 MiB or of unknown length), `no_moov` (no top-level `moov`), `truncated` (the file ends inside a box), `malformed`; `unknown` = newer backend. The server reads `moov` wherever it is in the file: boxes before it are skipped by length while the SHA-256 stream passes (T2.39) |
| `contains_private_audio` | `true`/`false` from the file when `checked`; `null` = could not tell |
| `declared_understates` | the file may carry Voice/Microphone audio but the declaration said it does not (logged at warn; show "declared vs found") |
| `unrecognised_tracks` | audio tracks whose name the recorder never writes (each counts as private) |

The field is absent when the file was not checked (not uploaded, check pending, object gone,
checked before T2.32, or an older backend). `AdminClipItem.contains_private_audio` stays the
effective flag: declared OR found (`FileAudioCheck::effective_contains_private_audio`). Nothing
is rejected on this.

**Monitoring credentials (ADR-0016, F-64; backend T2.46, admin page T2.53).** These are read-only,
admin-issued bearer secrets for alert pollers. Types are in `csl_contracts::monitoring`; golden
fixtures are `api/monitoring_*`.
* **Token:** `csl_mon_<id: 32 lowercase hex>.<secret: 43 base64url>`, 84 characters, shown once.
  The server stores SHA-256 of the secret only. Send it as `Authorization: Bearer <token>`.
* **Limits:** 30 requests per credential per minute on `/v1/monitor/*`
  (`CSL_RL_MONITOR_PER_MIN`; 429 with `Retry-After`; per instance, see "Deployment modes" in
  §1). Failed credential authentications count against the per-IP auth limit (429 once over
  it); a `monitoring_credential.rejected` audit row (at most once per credential per hour)
  carries `details.reason`. Responses to a credential carry
  `X-CSL-Credential-Expires-At`.
* **Where it works:** it is accepted only by `GET /v1/monitor/storage` and
  `GET /v1/monitor/telemetry` (above). Every other bearer route and the realtime upgrade answer
  `403 forbidden` before any lookup.
* **Failures:** an invalid, unknown, revoked or expired credential gets `401 unauthorized`, the
  same body for every case. The limit is 30 requests/min per credential, then `429` with
  `Retry-After`.
* **Expiry header:** responses to a credential carry `X-CSL-Credential-Expires-At` (Unix ms).
* **Lifetime:** 1–90 days (default 90), with no renewal. To rotate, create a new credential and
  revoke the old one. At most 5 can be active. Audit actions: `monitoring_credential.create`,
  `.revoke`, `.use` (daily), `.rejected`.

Admin (`editor` or `admin` role):

| Method & path | Role | Request → Response |
|---|---|---|
| `GET /v1/admin/highlights?tournament=&match=&team=&player=&kind=&min_score=&status=&verified=&sha256_verification=&assigned_to=&created_from=&created_to=&sort=newest\|oldest\|score&cursor=&limit=` | editor | → `Page<AdminClipItem>` (uploaded clips; quarantined ones are excluded; `created_from` inclusive / `created_to` exclusive, Unix ms). Items carry `thumbnail_url` (presigned GET ≤ 10 min, when a thumbnail exists), `assigned_editor_name`, and (T2.9, additive) `sha256_verification` (`pending`/`verified`/`mismatch`/`error`; absent from older backends = `pending`) and `quarantined_at` (omitted unless quarantined). F-51: `sha256_verification=pending\|verified\|mismatch\|error` filters on the verification state (the `Sha256Verification` serde names; any other value, including `unknown`, is 400 `validation_failed` with `field: "sha256_verification"`; `mismatch` is always empty here because quarantined clips are excluded). F-53 (additive, ADR-0013 amendment): `clip.audio_tracks[].sources` is stored and returned unchanged (absent = unknown), and `contains_private_audio` is `true` (omitted when `false`) when any registered track may carry Voice or Microphone audio (`tracks_may_contain_private_audio`: a Voice/Microphone track, or a Mix whose `sources` are unknown or include them). Registration is never rejected for this (the user's opt-in to upload voice tracks is not visible to the server); it is logged at warn and flagged for staff. SEC-305 (T2.32, additive, staff-only): `file_audio_check` (omitted when not checked; see "Server file audio check" below), and `contains_private_audio` is then the effective flag, declared OR found |
| `GET /v1/admin/clips/{id}` | editor | → `AdminClipItem` (any upload/review state, including quarantined) |
| `GET /v1/admin/clips/{id}/download` | editor | → `DownloadUrl` (presigned GET, 10 min); 409 not uploaded, 409 `reason: quarantined` |
| `POST /v1/admin/clips/{id}/review` | editor | `ReviewRequest` → `AdminClipItem` |
| `POST /v1/admin/clips/{id}/assign` | admin | `AssignRequest` → `AdminClipItem` |
| `GET /v1/admin/collections`, `POST /v1/admin/collections` | editor | → `Page<Collection>`; `CreateCollectionRequest` → 201 `Collection` |
| `GET /v1/admin/collections/{id}` | editor | → `CollectionDetail` (quarantined clips are removed from collections and never listed) |
| `PATCH /v1/admin/collections/{id}` | editor | `UpdateCollectionRequest {name?, description?}` (`""` clears the description) → `Collection` |
| `DELETE /v1/admin/collections/{id}` | editor | 204 (items removed, clips kept) |
| `POST /v1/admin/collections/{id}/items` | editor | `AddCollectionItemRequest` → 201 `Collection` (409 duplicate; 404 unknown or quarantined clip) |
| `PUT /v1/admin/collections/{id}/items` | editor | `ReorderCollectionRequest {clip_ids}` (a permutation of the current items, else 400) → `CollectionDetail` |
| `DELETE /v1/admin/collections/{id}/items/{clip_id}` | editor | 204 (positions renumbered, order kept); 404 not in collection |
| `GET /v1/admin/storage` | admin | → `StorageAnalytics` (T2.15, additive: `sha256_pending` = uploaded clips awaiting sha256 verification, `sha256_oldest_pending_at` = the oldest one's `uploaded_at`, Unix ms, omitted when none; F-58: `maintenance_job_panics` = maintenance job runs that panicked since the process started: in `single` mode this process's count; in `postgres` mode the sum over live instances (`api_instances` rows seen within 60 s, ADR-0018 Decision 7), so a restarted or departed instance's count drops out. In both modes treat a decrease as a restart, not a recovery). Optional `cluster` object (`ClusterHealth`, ADR-0018 Decision 7, T2.101): **postgres mode only (ADR-0018 phase 2), absent in single mode** (`single`-mode payloads are byte-identical to before; additive, ADR-0003). Aggregate only, every value cluster-wide on the database clock: `live_instances` (u32, `api_instances` rows seen within 60 s), `engine_leader_present` / `maintenance_leader_present` (bool, a live row lists the role and its `leader_pid` holds the role's lock; a squatter does not count), `oldest_job_age_s` (u64 s, oldest enabled maintenance-leader job since its last success, or the leader's tenure for a job without a row; omitted when no enabled job has an age), `stale_jobs` (u32, enabled jobs older than 3 × their own interval), `disabled_jobs` (u32, interval 0), `engine_stats_age_s` (u64 s since the engine stats row was written; omitted when there is none), `notify_queue_ppm` (u32, `pg_notification_queue_usage()` in parts per million, rounded up; server-wide: PostgreSQL's single notification queue is shared by every database on the server, so other databases' traffic counts too, ADR-0018 T2.110), `config_mismatch` (bool, `config_fp` or `key_check` differs between live instances) |
| `GET /v1/admin/stats/telemetry` | admin | → `TelemetryEngineStats` (T2.15, F-34): highlight-engine counters per game server and totals (`received`, `accepted`, `ignored_clock`, `ignored_stale`, `ignored_late`, `ignored_duplicate`, `ignored_outside_match`, `pending`) and the engine's `max_event_age_ms` (`CSL_HIGHLIGHT_MAX_EVENT_AGE_MS`); T2.21, additive and optional: `expired_matches` (matches and scrim sessions closed after `match_idle_timeout_ms` without an event, summed over engines) and `state` (retained engine state summed over engines: `servers`, `matches`, `ended_matches`, `scrims`, `players`, `pending`, `buffered`, `dedupe_ids`, `bound_match_ids`, `floors`; unbounded growth with no traffic means a leak). `ignored_stale` counts events older than that window at receive time (their highlights are lost; a dropped `match_started` loses the match); every increase is also logged at warn. In the default `single` mode the counters come from the process's own engine and are 60–75 s old for a steady poller. In `CSL_CLUSTER_MODE=postgres` every instance serves the engine leader's counters from the database (ADR-0018 Decision 7): 60–85 s old for a steady poller, the empty result for the first 60 s after a leader change, and events that arrive while no engine leader exists are not counted (at most about 45 s of a server's ingest per failover on a direct connection; T2.110). 404 when no engine is attached |
| `GET /v1/admin/servers`, `POST /v1/admin/servers` | admin (POST: recent login) | → `[GameServerInfo]`; `RegisterServerRequest` (strict `region`) → 201 `ServerSecret` (secret shown once) |
| `POST /v1/admin/servers/{id}/rotate` | admin, recent login | → `ServerSecret`; the previous secret stays valid for `CSL_SECRET_ROTATION_GRACE_S` (900 s); `active` is unchanged (SEC-028) |
| `DELETE /v1/admin/servers/{id}` | admin | 204 deactivate |
| `GET /v1/admin/monitoring-credentials` | admin | → `[MonitoringCredentialSummary]` newest first (`status` `active`/`expired`/`revoked`, unknown → `unknown`; `created_by` `null` after account deletion; `last_used_at`/`last_used_ip` updated at most once a minute; never the secret or its hash) |
| `POST /v1/admin/monitoring-credentials` | admin, recent login (else 403 `reauth_required`) | `MonitoringCredentialCreateRequest {name 1..=64, expires_in_days? 1..=90}` → 201 `MonitoringCredentialCreated {credential, token}` (token shown once, `Cache-Control: no-store`); 400 `validation_failed` (with `field`: `name` or `expires_in_days`); 409 `conflict` with 5 active credentials |
| `DELETE /v1/admin/monitoring-credentials/{id}` | admin (no step-up) | 204, idempotent (already revoked → 204); takes effect on the next request; 404 unknown |
| `GET /v1/admin/users?query=&cursor=&limit=` | admin | → `Page<AdminUser>` |
| `GET /v1/admin/users/{id}/roles` | admin | → `AdminUser` |
| `POST /v1/admin/users/{id}/roles` | admin, recent login (≤ 10 min, else 403 `reauth_required`) | `SetRolesRequest` → `AdminUser` (replaces the set; cannot drop own admin; a change revokes the target's sessions, whose open sockets get `Goodbye{session_revoked}` at once) |
| `GET /v1/admin/tournaments` | editor | → `Page<AdminTournament>` |
| `GET /v1/admin/matches?tournament=&status=live\|ended` | editor | → `Page<AdminMatch>` |

## 2. Telemetry ingest (plugin → backend)
See the `csl_contracts::telemetry` module docs (normative): signing (`X-CSL-Server`,
`X-CSL-Timestamp`, `X-CSL-Signature: v1=<hex hmac>` over `"{timestamp}.{raw body}"`), skew
(±300 s), batch limit (500), `X-CSL-Server` must equal `body.server_id` (400 otherwise; the
header's secret is used, so a forged header fails with 401). Replay semantics (ADR-0011 C-9/C-10):
events are deduplicated by `event_id` and by `(server_id, secret epoch, seq)`; a batch that is
partly or fully replayed is **200** with those events counted in `duplicates`; unseen lower
`seq` values are accepted (reordering/retries), bounded guards use `REPLAY_WINDOW` (1024).
Unknown event kinds are not stored and are counted in `ignored`. The highlight engine additionally ignores
(but ingest still stores) events older than `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` (default 10 min) at
receive time, e.g. a plugin replaying spilled telemetry after a long outage; see
`GET /v1/admin/stats/telemetry` (F-34). In `CSL_CLUSTER_MODE=postgres` (ADR-0018 Decision 4) the
ack is returned once the ingest transaction has committed (events, outbox row, notification);
ingest no longer calls the highlight engine (the engine leader feeds it from the outbox), so the
ack never waits for highlight detection. Match identity is
`(server_id, match_key)`; plugins should use globally unique keys (UUIDs recommended).

## 3. Realtime WebSocket
`GET /v1/realtime` — see `csl_contracts::realtime`.
Authentication (T2.13a, SEC-013): the access token goes in the subprotocol list,
`Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (what the desktop sends; the server selects
`csl.v1` and never echoes the bearer entry), or for non-browser clients in
`Authorization: Bearer <token>`. A token in the query string (`access_token` or `token`) is
refused with `400 validation_failed` and is never looked up, so URLs (proxy/CDN logs) never carry
a working credential. No shipped client used the query string (desktop: subprotocol; admin SPA:
no realtime), so there is no compatibility path. A short-lived ticket endpoint was not needed.
Limits (SEC-021): upgrades per client IP bucket (IPv4 /32, IPv6 /64) and minute
(`CSL_RL_WS_UPGRADE_IP_PER_MIN`, default 120, counted before the token lookup) and per user
(`CSL_RL_WS_UPGRADE_USER_PER_MIN`, 30); concurrent sockets per user (`CSL_WS_MAX_PER_USER`, 8)
and per IP bucket (`CSL_WS_MAX_PER_IP`, 64). Over a limit the handshake gets `429
rate_limited` with `Retry-After` (30 s for the socket caps); a closed socket frees its slot.
These limits are per instance in both cluster modes (§1, "Deployment modes"): with N instances a
client can hold up to N × each, the accepted bound for N ≤ 3 (ADR-0018 Decision 3).
Server sends `Hello` first. Client pings
every 10 s for time sync (NTP-style; offset = server - (t0+t3)/2 over min-RTT samples).
Server → client: `hello`, `pong`, `match_update`, `match_ended`, `round_ended`,
`highlight_detected`, `feed_event`, `error{code,message}` (a client frame was rejected; socket
stays open), `goodbye{reason}` (sent right before the server closes: `session_revoked`,
`token_expired`, `idle_timeout`, `protocol_violation`, `server_shutdown`, `other`),
`clip_quarantined{clip_id, reason}` (T2.9, F-27: one of the user's clips failed the sha256 check;
its object was deleted; `reason` today only `sha256_mismatch`).
Session revocation (T2.9, F-31; ADR-0018 Decision 2): logout, refresh-token reuse, a role change
and `DELETE /v1/me` push `goodbye{session_revoked}` to the affected sockets and close them (code
1008).
* `single` mode: the push goes through the in-process hub and reaches every affected socket at
  once (tested: < 1 s).
* `postgres` mode: after the revocation commits, the revoking instance closes its own affected
  sockets directly, at once. The other instances learn of it through the bus (the notification
  is sent inside the revoking transaction). Target with a healthy bus: p99 ≤ 1 s, not yet
  measured (Agent 10, BENCHMARKS.md). If an instance misses the notification, or the
  notification queue is full, catch-up closes the sockets within about 15 s.
* Backstops in both modes: every socket re-checks its session every `CSL_WS_REVALIDATE_S`
  (default 60 s; `1..=3600` in `single` mode, at most 60 in `postgres` mode) for session expiry
  and, in `postgres` mode, for any revocation the bus did not deliver. An instance that cannot
  reach the database keeps its sockets until the access-token timer below closes them.
A socket whose session was revoked between the upgrade and its registration is closed right
after `hello`.
Other pushes in `postgres` mode (ADR-0018 Decisions 2 and 4): `highlight_detected`,
`clip_quarantined` and the match fan-out (`match_update`, `round_ended`, `match_ended`,
`feed_event`) reach the user's sockets on whichever instance they are connected to. The
originating instance delivers through the bus too, which costs one database round trip.
Highlights come from the engine leader. During an engine failover they finalize late (target
≤ 40 s on a direct database connection, plus the restore), and one whose window has left the
player's replay buffer by then is lost, as after a restart in `single` mode. Catch-up recovers a
missed notification for revocations, highlights of the last 5 min and the match fan-out (from
the outbox, whose rows are kept 10 min). It can repeat a `highlight_detected` (clients drop
highlight ids they have seen), a `match_update` or a `feed_event`; these are state updates.
`clip_quarantined` has no catch-up: the server state stays authoritative, and the next upload of
that clip gets 409 `reason: quarantined`, as for an owner who was offline at quarantine time.
Access-token expiry (T2.15, F-45): a socket lives no longer than the access token it was opened
with (15 min, `CSL_ACCESS_TTL_S`). A per-socket timer sends `goodbye{token_expired}` at the
token's `expires_at` and closes with code 1008; the desktop refreshes its token and reconnects
at once (no backoff). The session (refresh family) is unaffected.
Graceful shutdown (T2.15, m-5): on SIGTERM/Ctrl-C the server sends `goodbye{server_shutdown}`
to every open socket and closes it with code 1001 (going away) before draining HTTP requests;
clients reconnect with backoff (to another instance behind the load balancer, once more than one
is supported). In `postgres` mode an instance whose own cluster bus is down sends the same
`goodbye{server_shutdown}` (code 1001) once per outage, after `/health/ready` has answered 503
for 15 s while its database answers. It keeps serving and accepts new upgrades, so its clients
reconnect to a ready instance (ADR-0018 Decision 2, "Listener outage").
Unknown message types on either side deserialize to `unknown` and are ignored.
ADR-0012 / ADR-0012a (SEC-202, T2.13a): **every** subscriber, staff included, gets the player view:
no `LiveTeam.alive` ever, `match_update` only on match/round boundaries, and `feed_event`s only
for ended rounds (the withheld round's feed is sent right before `round_ended`; a late kill of an
ended round is sent at once). Rostered users get `own_team_key`; an editor/admin socket not on
the roster gets the same messages for every match with `own_team_key: null`. There is no live
staff/caster view (a delayed caster role needs a CSL decision first).

## 4. Recorder IPC (desktop ⇄ csl-recorder)
See `csl_contracts::recorder`: stdio/named pipe, u32-LE length + JSON, `RecorderRequest` →
`RecorderEvent`. The recorder's **first** frame is `hello{protocol, build, pid}`; the desktop
calls `check_hello` and refuses a recorder whose `protocol != IPC_PROTOCOL_VERSION` (1).
`SaveClip` with `end_us <= start_us` is answered with `nack{error: {code: invalid_request}}`.
`RecorderStatus.audio` is a per-source `AudioSourceStatus[]` (role, level/peak dBFS, drift ppm,
connected).
`RecorderStatus.encode_latency_us` is the smoothed mean encode latency; P-H4 (T2.32, additive)
`encode_latency_histogram` (omitted when no frame was encoded in the window) gives
`{p50_us, p95_us, p99_us, max_us, samples}` over the last 10 s (`ENCODE_LATENCY_WINDOW_MS`,
1 s aging granularity), not reset by reads; percentiles may round up by at most 1/16.

## 5. Desktop commands (UI ⇄ Tauri core)
Invoke names (snake_case) and payloads — types in `csl_contracts::desktop` / `settings` / `clip`.

| Command | Args | Returns |
|---|---|---|
| `get_status` | — | `AppStatus` |
| `get_settings` / `save_settings` | — / `{settings: AppSettings}` | `AppSettings` (save: `AppSettings::validate()`, errors as `SettingsError[]`) |
| `list_clips` | `{query: ClipQuery}` (all fields optional; limit default 50, max 200) | `ClipList` |
| `get_clip` | `{id}` | `ClipMetadata` |
| `update_clip` | `UpdateClipRequest` `{id, title?, favorite?, tags?}` | `ClipMetadata` |
| `delete_clip` | `DeleteClipRequest` `{id, delete_file}` | — |
| `reveal_clip` | `{id}` | opens Explorer |
| `save_clip_now` | `{seconds?}` | `ClipId` (manual clip) |
| `start_buffer` / `stop_buffer` | — | — |
| `upload_clip` / `cancel_upload` | `{id}` | — |
| `sign_in` | — | `DeviceAuthStart` (opens browser) |
| `sign_out` | — | — |
| `get_me` | — | `Option<Me>` |
| `list_audio_devices` | — | `AudioDeviceInfo[]` `{id, name, kind: "input"\|"output", is_default}` |
| `list_encoders` | — | `EncoderInfo[]` `{id, name, vendor: nvidia\|amd\|intel\|microsoft\|other, codecs: VideoCodec[], hardware}` |
| `set_clip_thumbnail` | `{thumbnail: ClipThumbnail}` (640×360 JPEG ≤ 512 KiB, base64) | — (stored locally; uploaded via backend `ThumbnailUploadRequest`) |
| `get_recorder_health` | — | `RecorderHealth` (connected, restarts, last exit class) |
| `pause_upload` | `{id}` | — |
| `adopt_upload` | `{id: ClipId, user_id: UserId}` | — (SEC-315: give an upload queued before accounts were tracked to the signed-in account after the player confirms; refused if `user_id` is not the signed-in account, the upload has another owner, or it is not queued) |
| `export_account_data` | — | `ExportResult` (path of JSON written to Downloads; backend `GET /v1/me/export`) |
| `delete_account` | — | — (backend `DELETE /v1/me`; UI confirm dialog required) |
| `get_first_run` / `complete_first_run` | — | `FirstRunState` (ADR-0013 privacy choices) |
| `get_app_info` | — | `AppInfo` (version, paths, build channel) |
| `open_folder` | `{kind: FolderKind}` | opens Explorer |
| `save_clip_from_shortcut` / `toggle_buffer_from_shortcut` | — | internal (global hotkeys / tray) |

Desktop-local types `RecorderHealth`, `FirstRunState`, `ExportResult`, `ClipThumbnail` live in
`apps/desktop/src-tauri/src/contracts_ext.rs` (promotion to csl-contracts: F-07a).

Events: `app://status` (`AppStatus`), `app://clip-saved` (`ClipSavedNotice`),
`app://upload-progress` (`UploadProgress`), `app://notification` (`Notice`),
`app://highlight` (`Highlight`), `app://clip-updated` (`ClipMetadata`), `app://recorder`
(`RecorderHealth`), `app://auth` (sign-in completed/failed), `app://feed` (`FeedItem`: round results and
the player's own highlights only — ADR-0012).
Clip video playback in the UI uses Tauri's asset protocol restricted to the clips directory.

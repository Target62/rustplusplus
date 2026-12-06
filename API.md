# API Contracts

Types referenced here are defined in `crates/csl-contracts` (module in brackets). That crate is
authoritative; this file is the endpoint/command index. Changes: see CLAUDE.md.

## 1. Backend REST (`services/api`), base `https://api.<domain>/v1`

Auth: `Authorization: Bearer <access_token>` unless **public**. Errors: `ApiError` [api],
status codes 400 validation_failed, 401 unauthorized, 403 forbidden, 404 not_found,
409 conflict, 413 too_large, 429 rate_limited, 5xx internal.

| Method & path | Auth | Request → Response |
|---|---|---|
| `GET /health` | public | `{status:"ok"}` (no `/v1`) |
| `GET /v1/time` | public | → `ServerTime` |
| `POST /v1/auth/device` | public | → `DeviceAuthStart` |
| `GET /auth/steam/start?user_code=` | public (browser) | 302 → Steam OpenID |
| `GET /auth/steam/callback` | public (browser) | verifies OpenID (`check_authentication`), approves device |
| `POST /v1/auth/device/token` | public | `DeviceTokenRequest` → `DeviceTokenResponse` |
| `POST /v1/auth/refresh` | public | `RefreshRequest` → `TokenPair` (rotates) |
| `POST /v1/auth/logout` | user | revokes refresh family |
| `GET /v1/me` | user | → `Me` |
| `POST /v1/clips` | user | `RegisterClipRequest` → `ClipMetadata` (409 + existing on sha dup) |
| `GET /v1/clips?cursor=&limit=` | user | → `Page<ClipMetadata>` (own clips) |
| `GET /v1/clips/{id}` | owner/editor | → `ClipMetadata` |
| `DELETE /v1/clips/{id}` | owner/admin | deletes object + row |
| `POST /v1/clips/{id}/upload` | owner | `CreateUploadRequest` → `CreateUploadResponse` |
| `POST /v1/uploads/{id}/parts` | owner | `PresignPartsRequest` → `PresignPartsResponse` |
| `POST /v1/uploads/{id}/complete` | owner | `CompleteUploadRequest` → `ClipMetadata` |
| `DELETE /v1/uploads/{id}` | owner | abort |
| `GET /v1/realtime` | user (WS) | `ClientMessage` ⇄ `ServerMessage` [realtime] |
| `POST /v1/telemetry/batch` | HMAC (server) | `TelemetryBatch` [telemetry] → `{accepted:n, duplicates:n}` |
| `GET /v1/matches/live` | user | → `Option<LiveMatch>` |

Admin (`editor` or `admin` role) — defined by Agents 08/09, added here before implementation:

| Method & path | Role | Purpose |
|---|---|---|
| `GET /v1/admin/highlights?tournament=&match=&team=&player=&kind=&min_score=&status=&sort=&cursor=` | editor | highlight/clip queue |
| `GET /v1/admin/clips/{id}/download` | editor | → `{url, expires_at}` presigned GET (original quality) |
| `POST /v1/admin/clips/{id}/review` | editor | `{status: approved|rejected|needs_edit, note}` |
| `POST /v1/admin/clips/{id}/assign` | admin | `{editor_user_id}` |
| `GET/POST /v1/admin/collections`, `POST /v1/admin/collections/{id}/items` | editor | recap collections |
| `GET /v1/admin/storage` | admin | storage analytics |
| `POST /v1/admin/servers` | admin | register game server → `{server_id, secret}` (secret shown once) |
| `POST /v1/admin/servers/{id}/rotate` | admin | rotate secret |
| `GET/POST /v1/admin/users/{id}/roles` | admin | RBAC |
| `GET /v1/admin/tournaments`, `GET /v1/admin/matches` | editor | browsing |

## 2. Telemetry ingest (plugin → backend)
See `csl_contracts::telemetry` module docs for signing (`X-CSL-Server`, `X-CSL-Timestamp`,
`X-CSL-Signature: v1=<hex hmac>`), skew (±300 s), batch limit (500), replay protection (seq).

## 3. Realtime WebSocket
`GET /v1/realtime` — see `csl_contracts::realtime`. Server sends `Hello` first. Client pings
every 10 s for time sync (NTP-style; offset = server - (t0+t3)/2 over min-RTT samples).

## 4. Recorder IPC (desktop ⇄ csl-recorder)
See `csl_contracts::recorder`: named pipe, u32-LE length + JSON, `RecorderRequest` →
`RecorderEvent`.

## 5. Desktop commands (UI ⇄ Tauri core)
Invoke names (snake_case) and payloads — types in `csl_contracts::desktop` / `settings` / `clip`.

| Command | Args | Returns |
|---|---|---|
| `get_status` | — | `AppStatus` |
| `get_settings` / `save_settings` | — / `{settings: AppSettings}` | `AppSettings` |
| `list_clips` | `{query: ClipQuery}` | `ClipList` |
| `get_clip` | `{id}` | `ClipMetadata` |
| `update_clip` | `{id, title?, favorite?, tags?}` | `ClipMetadata` |
| `delete_clip` | `{id, delete_file: bool}` | — |
| `reveal_clip` | `{id}` | opens Explorer |
| `save_clip_now` | `{seconds?}` | `ClipId` (manual clip) |
| `start_buffer` / `stop_buffer` | — | — |
| `upload_clip` / `cancel_upload` | `{id}` | — |
| `sign_in` | — | `DeviceAuthStart` (opens browser) |
| `sign_out` | — | — |
| `get_me` | — | `Option<Me>` |
| `list_audio_devices` | — | `[{id, name, kind: "input"|"output", is_default}]` |
| `list_encoders` | — | `[{id, name, vendor, codecs: VideoCodec[], hardware}]` |

Events: `app://status` (`AppStatus`), `app://clip-saved` (`ClipSavedNotice`),
`app://upload-progress` (`UploadProgress`), `app://notification` (`Notice`),
`app://highlight` (`Highlight`).
Clip video playback in the UI uses Tauri's asset protocol restricted to the clips directory.

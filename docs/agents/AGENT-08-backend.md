# Agent 08 — Backend & Database

## 2026-12-06 — T1.08 (P1)

### Tasks completed
1. `services/api` (`csl-api` lib + binary): axum 0.8, tokio, sqlx 0.8 (runtime-checked queries,
   `sqlx::migrate!`, no compile-time DB), tower-http (trace without query/headers, CORS for
   admin origins, body limits, 30 s timeout, nosniff/frame headers), JSON tracing, validated
   env config, graceful shutdown (SIGTERM/Ctrl-C), `/health`, `/health/ready`, `/v1/time`.
2. Schema (`services/api/migrations/20261206000001_init.sql`, forward-only): users, user_roles,
   token_families / refresh_tokens / access_tokens (hashed), device_auth_requests, steam_nonces,
   game_servers (encrypted secret + epoch), tournaments, matches, match_teams, match_players,
   rounds, telemetry_events (hash-partitioned by server, 4 partitions), clips, uploads,
   highlights, collections(+items), audit_log. Indexes for the queue (created/score keyset,
   review status, match/tournament/player, GIN on kinds and involved players).
3. Auth: Steam OpenID 2.0 (start page with code confirmation, redirect, callback with server-side
   `check_authentication`, `op_endpoint`/`return_to`/signed-field/claimed_id regex/nonce-age and
   nonce-replay checks), device flow with `slow_down`, refresh rotation with reuse detection
   (family revoked), logout, `/v1/me`, bearer extractor, `RequireEditor` / `RequireAdmin`
   (admin implies editor), optional Steam Web API profile fetch, bootstrap admin via env.
4. Clips and uploads: register (idempotent on id, 409 + `existing` on (owner, sha256) dup),
   cursor list, get (owner/editor, 404 otherwise), delete (owner/admin, removes object + open
   multipart), create/resume upload (`plan_parts`: >= 5 MiB, <= 10 000 parts, equal parts except
   last, 16 MiB default), per-user quota and max size, content type pinned to `video/mp4`,
   presign (<= 900 s, range checked, owner only, per-user rate limit), complete (full part set,
   store complete, `head` size == declared else object discarded), abort. `verified` only if all
   highlight event ids exist in `telemetry_events` involving the owner's SteamID (or the owner is
   on that match's roster for team/round events); re-checked at upload completion; client
   `match_context` is dropped unless the owner is on the roster and is rebuilt from server data.
5. Telemetry ingest: `X-CSL-Server` lookup -> decrypt secret -> `csl_telemetry::signing::verify`
   over raw bytes -> parse + minimal validation (seam) -> idempotent insert by
   (server, epoch, seq) and (server, event_id) -> match/round/roster/alive/score updates in the
   same transaction -> `HighlightSink` -> highlights persisted + pushed -> `MatchUpdate` /
   `MatchEnded` / `FeedEvent` fan-out. Admin register/rotate/deactivate servers.
6. Realtime `GET /v1/realtime`: subprotocol `csl.v1, bearer.<token>` or `?access_token=`,
   `Hello` first, catch-up `MatchUpdate`, `Ping`->`Pong`, `HighlightAck`, server pings, idle
   timeout, periodic revalidation of the token family, bounded per-connection queues with
   drop-slow-consumer.
7. Admin endpoints (all of API.md §Admin plus `GET /v1/admin/servers`, `DELETE
   /v1/admin/servers/{id}`, `GET /v1/admin/users`, `GET /v1/admin/collections/{id}`), DTOs added to
   `csl-contracts::api`.
8. Security: per-IP limits on public auth endpoints, per-user presign limit, telemetry 1 MiB,
   JSON 256 KiB, uniform `ApiError`, audit_log rows (login, refresh reuse, logout, device deny,
   clip delete by non-owner, download, review, assign, collections, servers, roles).
9. `csl-localdb`: rusqlite (bundled) WAL, `PRAGMA user_version` migrations, clip library with
   `ClipQuery` support, update/delete, settings KV (+ `AppSettings` helpers), upload queue +
   completed parts shaped for `UploadStateStore`.
10. Tests (below), `services/api/README.md`.

### Files
* created: `services/api/**` (src, migrations, tests, README), `crates/csl-localdb/src/lib.rs`
* modified: `services/api/Cargo.toml`, `crates/csl-localdb/Cargo.toml`,
  `crates/csl-contracts/src/api.rs` (additive section), `Cargo.lock` (new deps, committed)
* `docs/agents/AGENT-08-backend.md` (this report)

### Tests (all against real PostgreSQL 16, fresh `csl_a08_*` database per test)
```
cargo test -p csl-api        lib 14 passed | auth 17 | clips_uploads 14 | telemetry_realtime 11 | admin 8   (64)
cargo test -p csl-localdb    8 passed
cargo test -p csl-contracts  6 passed (unchanged)
cargo fmt --all --check      clean for my crates
cargo clippy -p csl-api -p csl-localdb --all-targets -- -D warnings   clean (also with --features dev-memory-store)
```
Coverage highlights: full device->Steam(mock)->token->`/v1/me`->refresh->reuse-revokes-family;
11 forged-assertion variants rejected without reaching Steam; nonce replay; upload lifecycle with
resume, size-mismatch discard, quota, provider expiry; telemetry accept / bad signature / skew /
replay / late events / rotation / body limit; verified-highlight rules; real WebSocket client
(tokio-tungstenite) for Hello/Ping/Pong, highlight delivery + ack, match/feed fan-out, idle
timeout, binary/garbage frames, logout closing sockets; **RBAC matrix test hits all 18 admin
routes with anonymous / bad token / player / editor / admin**.
A smoke run of the release-shaped binary (`--features dev-memory-store`) answered `/health`,
`/v1/time`, `/health/ready` and shut down gracefully on SIGTERM.

### Decisions (not in ADRs)
* **Device flow doubles as the admin login** (admin SPA calls `POST /v1/auth/device`, opens
  `verification_url`, polls). No cookie/redirect web flow needed.
* `verification_url` = `{base}/auth/steam/start?user_code=XXXX-XXXX`; the page first shows the
  code for confirmation (anti device-phishing), `&confirm=1` redirects (302) to Steam,
  `/auth/steam/deny` cancels (-> `denied`). The `return_to` carries `user_code` and a random
  `state` (hash stored); the callback requires an exact `openid.return_to` match.
* Slow polling = HTTP 429 `{code:"slow_down"}` + `Retry-After` (the contract enum has no
  `SlowDown` variant); interval bumps by 5 s (max 60). Approved requests are exempt.
* Game-server secrets: random 32-byte base64url string, **HMAC key = UTF-8 bytes of the string**.
  Stored XChaCha20-Poly1305 encrypted (key `CSL_SECRET_KEY`, AAD = server id, 1 version byte).
  Rotation bumps `secret_epoch`, so a plugin restarting `seq` after rotation does not collide.
* Dedupe is by (server, epoch, seq) **and** (server, event_id); no monotonicity requirement
  (late/out-of-order events are accepted). Replay of an identical signed request returns
  `accepted: 0, duplicates: n`; only the +-300 s skew bounds replay of old requests.
* `409` duplicate clip body is `ApiError` plus an extra `existing` field (ClipMetadata).
* Unknown clip / foreign clip -> 404 (no existence oracle); editor deleting others' clips -> 403.
* Refresh reuse has no grace window (documented in README).
* Realtime/fan-out are in-process (single instance); documented in README.
* `GET /v1/realtime` without WebSocket upgrade headers returns 400 (extractor runs before auth);
  with upgrade headers and bad/missing token -> 401.

### Contract change requests (additive, already applied in `csl-contracts/src/api.rs`)
New section "admin" appended at the end; no existing type touched:
`ReviewStatus {Pending, Approved, Rejected, NeedsEdit}`, `AdminClipItem`, `ReviewRequest`,
`AssignRequest`, `DownloadUrl`, `Collection`, `CreateCollectionRequest`,
`AddCollectionItemRequest`, `CollectionDetail`, `StorageByUser`, `StorageByDay`,
`StorageByStatus`, `StorageAnalytics`, `RegisterServerRequest`, `ServerSecret`, `GameServerInfo`,
`TelemetryAck`, `AdminUser`, `SetRolesRequest`, `AdminTournament`, `AdminMatch`,
`AdminMatchTeam`.
Suggestion for a later minor revision: `DeviceTokenResponse::SlowDown` instead of the HTTP 429.

### Seams left for P2
* `highlights::HighlightSink` (`SinkBatch {server_id, events, match_ids, now_ms}` -> `Vec<Highlight>`);
  default `NoHighlights`. Plug `csl-highlights` in `main.rs` (`build_state(..., sink)`).
* `telemetry::validate_batch` — replace with `csl_telemetry::ingest::validate_batch` (Agent 05);
  signature verification already uses `csl_telemetry::signing::verify`.
* `main.rs::build_store` — construct `csl_storage::R2Store` from `CSL_R2_*` and call
  `csl_api::impl_dyn_store!(csl_storage::R2Store)` (macro needed because `ObjectStore` uses
  `async fn` in traits, which is neither object safe nor provably `Send` for a generic `S`).
* `csl-localdb`: `UploadQueueItem`/`set_upload_session`/`record_upload_part`/`upload_parts`/
  `set_upload_state` map 1:1 onto an `UploadStateStore` impl in `csl-uploader` (Agent 06).
* `Me.csl_account` is always `None` until the CSL directory integration exists.

### Open issues / notes for the lead
* `Cargo.lock` is committed in my first commit (it resolved the api/localdb dependency graph);
  expect a merge conflict with other agents' lock changes — regenerate with `cargo update -w`.
* Binary cannot talk to real R2 yet (see seam above).
* No background job aborts stale uploads at the provider (R2 lifecycle rule "abort incomplete
  multipart after 3 days" covers it, ARCHITECTURE §8); `uploads` rows stay `created`/`uploading`.
* `highlights` rows exist but no admin endpoint lists them separately: the admin "highlight
  queue" is clip based (`/v1/admin/highlights` lists uploaded clips with highlight data).
* Rate limiter/hub are per process; multi-instance deployment needs shared state (P3).
* Steam OpenID has not been exercised against the real `steamcommunity.com` (no network
  allowance in the sandbox); behaviour is verified against a protocol-faithful mock.
* `CSL_SECRET_KEY` loss or change invalidates all stored server secrets (rotate them).

### Dependencies on other agents
* Agent 06: `R2Store` + `UploadStateStore` impl. Agent 05: batch validation module. Agent 04:
  `csl-highlights` engine behind `HighlightSink`. Agent 09: consumes the admin DTOs below.
* QA (12): `tools/qa` may reuse `common/mod.rs` patterns (fresh DB per test, mock Steam).

### Recommended next steps
Wire `R2Store`; plug highlight engine; add stale-upload reaper; Redis-backed limiter + hub
pub/sub; `DeviceTokenResponse::SlowDown`; OpenAPI generation from the table below.

---

## Endpoint table (for API.md)

Auth column: public / user (bearer) / editor / admin / HMAC. Errors: `ApiError`
(`{code,message}`), 400 validation_failed, 401 unauthorized, 403 forbidden, 404 not_found,
409 conflict, 413 too_large, 429 rate_limited|slow_down (`Retry-After`), 502 storage_error.
Cursor pagination: `?cursor=&limit=` (default 50, max 200) -> `Page<T>`.

| Method & path | Auth | Request -> Response |
|---|---|---|
| `GET /health`, `GET /health/ready` | public | `{status:"ok"}` (ready checks DB; 503 otherwise) |
| `GET /v1/time` | public | -> `ServerTime` |
| `POST /v1/auth/device` | public, IP-limited | -> `DeviceAuthStart` |
| `GET /auth/steam/start?user_code=[&confirm=1]` | public (browser) | HTML confirmation page; with `confirm=1` 302 -> Steam |
| `GET /auth/steam/deny?user_code=` | public (browser) | marks request `denied` |
| `GET /auth/steam/callback?user_code=&state=&openid.*` | public (browser) | verifies assertion, approves device; HTML |
| `POST /v1/auth/device/token` | public | `DeviceTokenRequest` -> `DeviceTokenResponse` (429 `slow_down` when polling too fast) |
| `POST /v1/auth/refresh` | public, IP-limited | `RefreshRequest` -> `TokenPair` (rotates; reuse -> 401 + family revoked) |
| `POST /v1/auth/logout` | user | 204, revokes family |
| `GET /v1/me` | user | -> `Me` |
| `POST /v1/clips` | user | `ClipMetadata` -> 201 `ClipMetadata` / 200 (same id, same owner) / 409 (`existing` on sha dup) |
| `GET /v1/clips` | user | -> `Page<ClipMetadata>` (own) |
| `GET /v1/clips/{id}` | owner/editor | -> `ClipMetadata` |
| `DELETE /v1/clips/{id}` | owner/admin | 204 (object + row) |
| `POST /v1/clips/{id}/upload` | owner | `CreateUploadRequest` -> `CreateUploadResponse` (resumes active upload) |
| `POST /v1/uploads/{id}/parts` | owner, per-user limited | `PresignPartsRequest` -> `PresignPartsResponse` |
| `POST /v1/uploads/{id}/complete` | owner | `CompleteUploadRequest` -> `ClipMetadata` (idempotent) |
| `DELETE /v1/uploads/{id}` | owner | 204 abort (idempotent) |
| `GET /v1/realtime` | user (WS) | `ClientMessage` <-> `ServerMessage`; subprotocol `csl.v1, bearer.<token>` or `?access_token=` |
| `GET /v1/matches/live` | user | -> `Option<LiveMatch>` (`null` when none) |
| `POST /v1/telemetry/batch` | HMAC | `TelemetryBatch` -> `TelemetryAck {accepted, duplicates}` (<= 1 MiB) |
| `GET /v1/admin/highlights?tournament=&match=&team=&player=&kind=&min_score=&status=&verified=&assigned_to=&sort=newest\|oldest\|score&cursor=&limit=` | editor | -> `Page<AdminClipItem>` (uploaded clips) |
| `GET /v1/admin/clips/{id}/download` | editor | -> `DownloadUrl` (presigned GET, 10 min) |
| `POST /v1/admin/clips/{id}/review` | editor | `ReviewRequest` -> `AdminClipItem` |
| `POST /v1/admin/clips/{id}/assign` | admin | `AssignRequest` -> `AdminClipItem` |
| `GET /v1/admin/collections`, `POST /v1/admin/collections` | editor | -> `Page<Collection>`; `CreateCollectionRequest` -> 201 `Collection` |
| `GET /v1/admin/collections/{id}` | editor | -> `CollectionDetail` |
| `POST /v1/admin/collections/{id}/items` | editor | `AddCollectionItemRequest` -> 201 `Collection` (409 duplicate) |
| `GET /v1/admin/storage` | admin | -> `StorageAnalytics` |
| `GET /v1/admin/servers`, `POST /v1/admin/servers` | admin | -> `[GameServerInfo]`; `RegisterServerRequest` -> 201 `ServerSecret` (secret once) |
| `POST /v1/admin/servers/{id}/rotate` | admin | -> `ServerSecret` |
| `DELETE /v1/admin/servers/{id}` | admin | 204 deactivate |
| `GET /v1/admin/users?query=&cursor=&limit=` | admin | -> `Page<AdminUser>` |
| `GET /v1/admin/users/{id}/roles` | admin | -> `AdminUser` |
| `POST /v1/admin/users/{id}/roles` | admin | `SetRolesRequest` -> `AdminUser` (replace set; cannot drop own admin) |
| `GET /v1/admin/tournaments` | editor | -> `Page<AdminTournament>` |
| `GET /v1/admin/matches?tournament=&status=live\|ended` | editor | -> `Page<AdminMatch>` |

### Admin DTO examples (JSON)

`GET /v1/admin/highlights?min_score=50&sort=score&limit=2` ->
```json
{ "items": [ {
    "clip": { "id": "0192…", "owner": "0192…", "created_at": 1800000003000, "title": "clip 3",
      "duration_ms": 20000, "video": {"codec":"h264","width":1920,"height":1080,"fps":60.0,"bitrate_kbps":20000},
      "audio_tracks": [], "size_bytes": 13631488, "sha256": "0303…",
      "highlight": { "id":"0192…","player":"76561198000000002","kinds":[{"type":"clutch","opponents":2}],
        "score":95.0,"window":{"start_ms":1,"end_ms":2},"peak_ms":1,"event_ids":["0192…"],
        "match_id":"0192…","round":1,"source":{"type":"telemetry","verified":true},"title":"Double kill"},
      "match_context": {"match_id":"0192…","tournament_name":"CSL Spring Cup","format":"2v2","region":"eu","round":1,"teams":["Alpha","Bravo"]},
      "upload": {"type":"uploaded","uploaded_at":1796587744000}, "favorite": false, "tags": [] },
    "owner_steam_id": "76561198000000002", "owner_display_name": "Player 76561198000000002",
    "verified": true, "review_status": "pending", "review_note": null,
    "assigned_editor": null, "tournament_name": "CSL Spring Cup" } ],
  "next_cursor": "OTUuMHwwMTky…" }
```
`POST /v1/admin/clips/{id}/review` `{"status":"needs_edit","note":"trim the start"}` -> `AdminClipItem`.
`POST /v1/admin/clips/{id}/assign` `{"editor_user_id":"0192…"}` -> `AdminClipItem`.
`GET /v1/admin/clips/{id}/download` -> `{"url":"https://…?X-Amz-…","expires_at":1796588344000}`.
`POST /v1/admin/collections` `{"name":"Week 3 recap","description":"best of"}` ->
`{"id":"…","name":"Week 3 recap","description":"best of","created_by":"…","created_at":…,"item_count":0}`.
`POST /v1/admin/collections/{id}/items` `{"clip_id":"…","position":0}` -> `Collection`.
`GET /v1/admin/storage` ->
`{"total_clips":5,"uploaded_clips":4,"total_bytes":52428800,"verified_clips":2,"uploads_in_progress":1,"uploads_aborted":0,"by_review_status":[{"review_status":"pending","clips":3,"bytes":41943040}],"top_users":[{"user_id":"…","display_name":"…","clips":2,"bytes":28311552}],"by_day":[{"day":"2026-12-06","clips":4,"bytes":52428800}]}`.
`POST /v1/admin/servers` `{"name":"EU-1","region":"eu"}` -> `{"server_id":"…","secret":"<43 chars, shown once>"}`.
`GET /v1/admin/servers` -> `[{"server_id":"…","name":"EU-1","region":"eu","active":true,"created_at":…,"rotated_at":null,"last_seen_at":…}]`.
`POST /v1/admin/users/{id}/roles` `{"roles":["editor"]}` ->
`{"user_id":"…","steam_id":"7656…","display_name":"…","avatar_url":null,"roles":["player","editor"],"created_at":…,"last_login_at":…}`.
`GET /v1/admin/matches` -> `{"items":[{"id":"…","server_id":"…","format":"2v2","region":"eu","tournament_id":"…","tournament_name":"CSL Spring Cup","external_ref":"8v8gg-1234","status":"live","started_at":…,"ended_at":null,"teams":[{"team_key":"a","name":"Alpha","score":1}],"clip_count":2}],"next_cursor":null}`.
`GET /v1/admin/tournaments` -> `{"items":[{"id":"…","name":"CSL Spring Cup","match_count":1,"created_at":…}],"next_cursor":null}`.
`POST /v1/telemetry/batch` -> `{"accepted":5,"duplicates":0}`.
Duplicate clip: `409 {"code":"conflict","message":"…","existing":{ClipMetadata}}`.

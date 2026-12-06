# Security audit — round 1 (T3.1)

Auditor: Agent 11 (Security & Anti-Cheat). Date: 2026-12-06. Code: dev @ `f274fe8`.
Method: manual review of the code itself (not the agent summaries) of `services/api`,
`crates/csl-telemetry`, `crates/csl-storage`, `crates/csl-uploader`, `crates/csl-capture`
(Windows modules + IPC + mux), `crates/csl-audio` (Windows modules), the Oxide plugin, the R2
Terraform; `cargo audit` (RustSec DB, 1617 advisories); licence inventory via `cargo metadata`;
regression tests in `tests/integration/tests/security_round1.rs`.
Not in scope because not in the repository yet: `apps/desktop` (Tauri core/WebView, credential
storage, hotkeys, notifications) and `apps/admin` (SPA). They need their own review (round 2).

Companion documents: `docs/security/anti-cheat-analysis.md`,
`docs/security/privacy-data-inventory.md`.

## Summary

| Severity | Count | IDs |
|---|---|---|
| Critical | 0 | — |
| High | 4 | SEC-001, SEC-002, SEC-003, SEC-004 |
| Medium | 5 | SEC-005 … SEC-009 |
| Low | 13 | SEC-010 … SEC-022 |
| Info | 8 | SEC-023 … SEC-030 |

**Release blockers (proposal):** SEC-001, SEC-002, SEC-003, SEC-004 (fix before any public or
tournament use); SEC-005 and SEC-009 before staff onboarding / EU events; SEC-006/007 before
opening sign-ups beyond a closed beta. No Critical issues: no SQL injection, no authentication
bypass, no IDOR, no secret leakage to clients or logs, no memory-safety issue found.

## Findings (sorted by severity)

| ID | Sev | Component | Location | Description | Exploit scenario | Fix (owner) |
|---|---|---|---|---|---|---|
| SEC-001 | High | api / Steam login | `services/api/src/auth/routes.rs:262-279` (state minted), `:381-411` (callback only checks `user_code`+`state` from the URL) | The OpenID `state` is bound to the *device request* but not to the *browser* that confirmed it. Whoever completes the Steam login on the generated `checkid_setup` URL approves the device request of whoever started it. The confirmation page (anti-phishing control) is bypassed entirely because the Steam URL can be forwarded. | Attacker runs `POST /v1/auth/device`, opens `/auth/steam/start?user_code=X&confirm=1` with redirects disabled, copies the `Location` (a genuine `steamcommunity.com/openid/login?...` URL) and sends it to a victim ("log in with Steam to register for the CSL cup"). Victim signs in on the real Steam page (realm shows our API domain, looks legitimate). Callback approves the attacker's request; attacker's poll returns the **victim's** token pair (60-day refresh). If the victim is staff: full admin (server secrets, roles, all clips). | Set a `__Host-csl_login` cookie (random, HttpOnly, Secure, SameSite=Lax, Path=/auth/steam) on the `confirm=1` response; store its hash with the request; in the callback require the cookie and compare in constant time; clear it after use. Make `confirm` a POST (see SEC-012). Add an integration test: callback without the cookie → 400. (Agent 08) |
| SEC-002 | High | api / clips | `services/api/src/clips.rs:136-160` (`verify_highlight`), `:224-231`, `uploads.rs:396-401` | "Verified" only checks that the event ids exist and that the owner is in `involved` **or anywhere on the match roster** (the roster clause is not restricted to team/round events as the doc comment claims). `kinds`, `score`, `title`, `window` and `highlight.id` are taken from the client and stored with `verified = true`; the server-computed `highlights` row is never consulted. | Rostered player registers a clip whose highlight references one real event id from his match (e.g. a teammate's or opponent's kill, or his own single kill) and claims `kinds:[clutch 1v5, team_wipe]`, `score:100`. Admin queue (`?verified=true&sort=score`) shows it on top as verified. Defeats the "Clip authenticity" control in SECURITY.md; staff may publish fabricated highlights. | For `Telemetry` sources require `highlight.id` to exist in `highlights` with `player_steam_id` = owner, and **replace** kinds/score/title/window/event_ids/match_id with the server row (client values ignored). Keep the roster fallback only for `RoundWin/MatchWin/TeamWipe` event kinds. Test: forged kinds/score on a real event id → stored values equal the server highlight; teammate's kill id → `verified=false`. (Agent 08, with 04) |
| SEC-003 | High | api / realtime (competitive integrity) | `services/api/src/realtime.rs:230-233` (`alive` per team incl. enemy), `:337-405` (`FeedEvent` kill feed to all rostered players), `:409-424` (`MatchUpdate` on every kill) | During a live round the backend pushes to **both** teams the enemy team's alive count and a kill feed (who killed whom, weapon, headshot), seconds after each event. Vanilla Rust shows no global kill feed or enemy alive count. This is an information channel outside the game client, contradicting SECURITY.md ("No information is shown to the player that the game client would not show them"). | A player (or a teammate reading the desktop toast/UI on a second screen) learns "enemy 2 alive" / "X killed Y with L96" mid-round and plays the clutch accordingly. CSL/Facepunch could classify the tool as a cheat aid — a reputational and EAC-adjacent risk independent of the capture APIs. | Default: send only the player's own team state and events involving the player during a live round; send enemy counts/feed only after `RoundEnded`/`MatchEnded`. Make "live broadcast" a per-tournament server-side flag, off by default, enabled only with written CSL approval. Contract docs must state the policy. (Agent 08, policy: lead + CSL) |
| SEC-004 | High | contracts / audio (privacy) | `crates/csl-contracts/src/settings.rs:124-133` (`voice: on()`, `microphone: on()`), mix track A0 includes all sources (ARCHITECTURE §4.6) | Discord voice loopback (teammates' voices) and the microphone are recorded **by default** and mixed into the A0 track that is uploaded with every clip. SECURITY.md promises "voice/mic opt-in". Third parties (Discord participants) cannot consent. | User uploads a highlight; staff download the original (`/v1/admin/clips/{id}/download`) and publish a recap with private team comms of people who never agreed — GDPR Art. 6/14 exposure for CSL at EU events, and loss of player trust. | Defaults `voice.enabled=false`, `microphone.enabled=false` (contract change → ADR + Agent 01). On upload, strip A2/A3 and re-mux A0 without voice/mic unless the user opts in per clip (uploader/desktop). Show a recording indicator. (Agents 01, 03, 06, 07) |
| SEC-005 | Medium | api / device flow | `services/api/src/auth/routes.rs:29-72`, `:249-260`; AGENT-08 report ("device flow doubles as the admin login") | Classic device-code consent phishing: the `verification_url` carries the code pre-filled, so a victim only has to click "Continue with Steam". The page does not show where/when the request was created. Staff use the same flow, and staff tokens get the same 60-day refresh with no re-authentication for admin actions. | Attacker sends a CSL admin the verification link "please confirm your staff login". Admin clicks through (Steam may auto-sign-in). Attacker receives admin tokens for 60 days (refresh rotation keeps it alive). | (a) Show requester IP/country, app name and creation time on the confirmation page, and warn "only continue if you just clicked Sign in in CSL Capture"; (b) for staff, use a browser redirect flow (PKCE/state + cookie) for `apps/admin` instead of device flow, or require the code to be typed rather than pre-filled; (c) shorter refresh TTL (e.g. 12 h idle / 7 d absolute) for families holding editor/admin, step-up (re-login ≤ 10 min) for `servers_*`, `user_roles_set`; (d) audit-log `auth.login` with roles. (Agent 08, 09) |
| SEC-006 | Medium | storage / uploads | `crates/csl-storage/src/r2.rs:303-311` (UploadPart presign without signed `content-length`), `services/api/src/uploads.rs:216` | Part URLs do not bind the part size. The total is only checked at `complete` (`head` size), so parts of up to 5 GiB each can be stored against any presigned URL and simply never completed. Uploaded content hash (`sha256`) is never verified either (`uploads.rs:422` `let _ = u.sha256`). | Free account registers 12 clips of 4 GiB (within the 50 GiB quota), presigns all 256 parts per clip and PUTs 5 GiB to each: ~15 TB billed in R2 until the 3-day abort rule, repeatable. | Sign `content-length` into each presigned PUT (`X-Amz-SignedHeaders=content-length;host`, value = planned part size / last-part size) and, if supported by R2, `x-amz-checksum-sha256` per part; reject at `complete` when `list_parts` sizes differ from the plan; add a global in-flight bytes cap and per-user create/complete rate limits. (Agent 06, 08) |
| SEC-007 | Medium | api / abuse | `services/api/src/auth/routes.rs:462-494` (any Steam account becomes a user), `config.rs:113-114` (4 GiB/clip, 50 GiB/user) | Registration is open to any Steam account; each gets 50 GiB of cloud storage retained up to 90 days. Steam accounts are free, so quotas are per-Sybil. | Script creates N Steam accounts → N × 50 GiB storage cost; the service becomes free private file hosting (objects are not public, but cost is). | Restrict uploads to users present in `match_players` of a CSL match (or an admin-managed allowlist), lower default quota (e.g. 5 GiB), add a global storage budget alarm. (Agent 08, lead decision) |
| SEC-008 | Medium | api / rate limiting | `services/api/src/ratelimit.rs:17-33`, `state.rs:83-104` | (1) Keys are exact IPs: an IPv6 /64 gives 2^64 keys, so per-IP limits on auth/refresh/poll do not hold. (2) Above 50 000 keys every `check` runs `retain` over the whole map under one global mutex; if all keys are fresh nothing is removed, so every request pays O(n) → CPU/lock DoS of all rate-limited routes. (3) With `CSL_TRUST_PROXY=1` the right-most `X-Forwarded-For` entry is used: correct for exactly one trusted hop, wrong behind Cloudflare + LB (all clients share the CDN IP) and spoofable if the origin is reachable directly. | Attacker with an IPv6 /64 sends 60 k requests/min from distinct addresses to `/v1/auth/device` → limiter map > 50 k, every subsequent request scans the map; also fills `device_auth_requests` (no global cap). | Key IPv6 by /64 (IPv4 /32); bound the map with an LRU/sharded structure or `governor`; global per-route limits; document the proxy topology and support a configurable trusted-hop count or `CF-Connecting-IP` with origin locked to Cloudflare IPs; Redis-backed limiter for multi-instance. (Agent 08, 13) |
| SEC-009 | Medium | api / privacy | route table `services/api/src/app.rs:51-107`; `maintenance.rs` | No account deletion/export endpoint and no retention for `audit_log` (IPs), `telemetry_events`, `highlights`, clip metadata, `approved/` objects; DB rows outlive R2 lifecycle expiry. GDPR Art. 5(1)(e), 15, 17, 20 for EU players. | EU player requests erasure; operator has no tooling, rows and objects persist indefinitely. | `DELETE /v1/me`, `GET /v1/me/export`; retention jobs per `docs/security/privacy-data-inventory.md` §2; delete DB rows when objects expire. (Agent 08, 06) |
| SEC-010 | Low | api / telemetry | `services/api/src/telemetry.rs:48-110` (seam), `:149-161` | Backend uses its own minimal `validate_batch` instead of `csl_telemetry::ingest::validate_batch`: no max event age (72 h in the library), no duplicate `event_id` check within a batch, no length limits for `weapon`, `reason`, `display_name`, `winner_team_key`. The body (1 MiB) is read and a DB lookup done before authentication. | Only a registered server (or a stolen secret) can exploit the validation gaps (unbounded strings stored up to 1 MiB/batch); pre-auth work is bounded by the 1200/min/IP limit. | Wire `csl_telemetry::ingest::verify_request_with` with a secret lookup closure (also gives the rotation grace window); keep the DB-level dedupe. (Agent 08) |
| SEC-011 | Low | recorder IPC | `crates/csl-capture/src/engine/mod.rs:483-496`, `mux/mod.rs:197-208,241-246` | `SaveClip.output_path` accepts any absolute `.mp4` path: UNC (`\\host\share\x.mp4` → SMB auth / NTLM hash to a remote host), device paths (`\\?\`), creates arbitrary directories (`create_dir_all`) and truncates existing files. The pipe is restricted to the same user, so this is defence in depth against a compromised desktop/WebView or a malicious clips-directory setting. | XSS in the desktop WebView sets the clips folder to `\\attacker\share`; every saved clip leaks the user's NTLMv2 hash and the video. | Recorder: take a `clips_root` at start (command line from the supervisor) and reject paths that are not under it after canonicalisation; reject UNC/device paths and reparse points; open with `create_new` (fail if exists). Desktop: validate the clips folder setting (local fixed drive). (Agent 02, 07) |
| SEC-012 | Low | api / device flow | `services/api/src/auth/routes.rs:229-329` | State-changing GETs: `confirm=1` overwrites `login_state_hash` and `/auth/steam/deny` cancels a request; no CSRF token, no POST. Anyone who knows/guesses a pending `user_code` (27^8 ≈ 2^38, 10-min TTL) can cancel or break someone's sign-in; link-preview bots can trigger them. | Shoulder-surfed code on a stream → attacker hits `/deny` → victim's sign-in fails (DoS only). | Make confirm/deny POST forms with a CSRF token bound to the SEC-001 cookie; do not overwrite an existing `login_state_hash`. (Agent 08) |
| SEC-013 | Low | api / realtime | `services/api/src/realtime.rs:54-58` | `?access_token=` is accepted. The app's own trace layer strips queries (`app.rs:136-141`, verified), but reverse proxies/CDNs log full URLs. | Access token (15 min) in proxy logs readable by ops staff/log pipelines. | Remove the query fallback (subprotocol is already supported), or accept only a single-use, 30-second ticket from `POST /v1/realtime/ticket`. (Agent 08) |
| SEC-014 | Low | storage / admin download | `crates/csl-storage/src/r2.rs:410-414`, `services/api/src/uploads.rs:120-122,371-390` | Content type is pinned at `CreateMultipartUpload` but bytes are never validated as MP4 and the presigned GET has no `response-content-disposition=attachment` / `response-content-type`. | A user uploads an HTML/SVG file as "video/mp4"; R2 serves it as `video/mp4` so browsers will not render it today, but any later CORS/content-type change or a viewer that sniffs could execute it in the R2 origin. | Presign GET with `response-content-disposition=attachment` and `response-content-type=video/mp4`; verify the `ftyp` box with a ranged GET at completion; verify sha256 (SEC-006). (Agent 06, 08) |
| SEC-015 | Low | csl-telemetry | `crates/csl-telemetry/src/signing.rs:54` | `(now_unix_s - ts).abs()` is unchecked: `ts = now - 2^63` panics in debug builds and, in release (overflow checks off), wraps to `i64::MIN` whose `abs()` is negative, so the skew check **passes**. A valid MAC is still required, so no forgery; impact is a handler panic in debug and a broken invariant. Reproduced: `tests/integration/tests/security_round1.rs::sec_015_*` (ignored, fails). | Unauthenticated request with that timestamp → panic in debug/test deployments. | `now_unix_s.checked_sub(ts).map(i64::unsigned_abs)` / `abs_diff` and reject on `None`; un-ignore the test. (Agent 05) |
| SEC-016 | Low | csl-telemetry / directory | `crates/csl-telemetry/src/directory.rs:367-385`, `:425-463` | `HttpCslDirectory` accepts `http://` for any host (bearer API key in clear text), follows redirects (reqwest strips `Authorization` cross-host — verified in reqwest 0.12 `redirect.rs:239-250` — but not needed), and reads JSON bodies without a size cap. Path segments are encoded and `.`/`..` segments are dropped by `url` 2.5 (verified, no traversal). Reproduced: `security_round1.rs::sec_016_*` (ignored, fails). | Misconfigured base URL → CSL API key sniffable on the network. | Require https except loopback; `redirect(Policy::none())`; cap body (e.g. 1 MiB via `bytes_stream`). (Agent 05) |
| SEC-017 | Low | csl-uploader | `crates/csl-uploader/src/transfer.rs:147`, `backend.rs:97-108`, `worker.rs:121-125` | Part PUTs go to whatever URL the backend returns (no https/host allowlist); the part client has no overall timeout; `ReqwestBackend` accepts an `http://` base URL. Bearer tokens are **not** sent on part PUTs (verified: separate client, no auth header) and the backend client relies on reqwest's cross-host header stripping. | Compromised or spoofed backend (e.g. dev build pointed at http) can direct the user's clip to an arbitrary host. Low because the backend is trusted over TLS. | Validate part URLs: `https` and host equals the configured R2 endpoint host; reject non-https base URLs in release; set per-request timeout proportional to part size. (Agent 06) |
| SEC-018 | Low | api / RBAC | `services/api/src/auth/routes.rs:490-492` | `CSL_BOOTSTRAP_ADMIN_STEAM_IDS` re-grants `admin` on every login; an admin removing that user's role via the API is silently undone. | Departed staff member whose SteamID remains in the env keeps admin indefinitely. | Grant only when no admin exists yet, or log loudly and document that the variable must be removed after bootstrap; audit `auth.bootstrap_admin`. (Agent 08) |
| SEC-019 | Low | capture/audio (anti-cheat) | `crates/csl-capture/src/win/window.rs:30-49,95`; `crates/csl-audio/src/win/process.rs:51-66` | Game process handles: transient `PROCESS_QUERY_LIMITED_INFORMATION` for every visible window on each retry, and a session-long `PROCESS_SYNCHRONIZE` handle on `RustClient.exe`. Least-privilege rights (verified), but avoidable handles to an EAC-protected process. | EAC handle heuristics flag the recorder (unlikely with these rights; see anti-cheat analysis §5). | Build a PID→exe map from the Toolhelp snapshot (no handle) for window matching; detect game exit via `GraphicsCaptureItem.Closed`, audio session disconnect, or snapshot polling. (Agents 02, 03) |
| SEC-020 | Low | plugin | `plugins/oxide-csl-telemetry/CSLTelemetry.cs:1107-1118`, `:56-57` | Commands are allowed for `BasePlayer.IsAdmin`, which is set for moderators (`moderatorid`) as well as owners, so moderators can start/end matches and define rosters (which drive "verified" status, SEC-002). The HMAC secret sits in plaintext in `oxide/config/CSLTelemetry.json`, readable by every other plugin/server admin. | Server moderator starts a fake match listing himself → his clips get verified highlights. | Require the `csl.admin` permission only (or `IsAdmin && Connection.authLevel >= 2`); document file permissions and secret rotation after any plugin compromise; consider reading the secret from an environment variable. (Agent 05) |
| SEC-021 | Low | api / realtime | `services/api/src/hub.rs:43`, `realtime.rs:48-63` | No cap on concurrent WebSocket connections per user/IP and no rate limit on upgrades; a socket stays open past access-token expiry for the whole refresh lifetime (revalidation checks only the family). | One token opens thousands of sockets (each with a 256-message queue) → memory pressure. | Cap sockets per user (e.g. 4) and per IP; close when the access token that opened it expires unless the client re-auths in-band. (Agent 08) |
| SEC-022 | Low | supply chain | `Cargo.lock` | `cargo audit` (2026-12-06): **RUSTSEC-2026-0459** libsqlite3-sys 0.30.1 (bundled SQLite < 3.54, uninitialised memory via crafted db+wal pair; local DB only — needs attacker-written files) → upgrade rusqlite ≥ 0.41; **RUSTSEC-2026-0385** ctutils 0.4.2 (non-constant-time helpers, via rusty-s3 → hmac 0.13/sha2 0.11; used only to SigV4-sign with our own key, no attacker-controlled comparison) → `cargo update -p ctutils` to ≥ 0.4.4; **RUSTSEC-2023-0071** rsa 0.9.10 — lockfile-only via `sqlx-mysql`, not compiled (`cargo tree -i rsa --target all` is empty) → ignore with reason. Two TLS stacks (ring/webpki-roots via reqwest 0.12 and aws-lc-rs/platform verifier via reqwest 0.13). No GPL/AGPL/LGPL-only licences (377 crates; `r-efi` is tri-licensed MIT/Apache/LGPL — choose MIT). | — | Apply upgrades; add `deny.toml` (agent report) and `cargo deny check advisories licenses bans sources` in CI; converge on one reqwest/TLS stack. (Agents 08, 06, 13) |
| SEC-023 | Info | api / uploads | `services/api/src/uploads.rs:185-197`, `:101` | Quota check is not atomic with the upload creation (two concurrent creates for different clips both pass); `create`/`complete`/`abort` are not rate limited and each calls R2 (Class A ops). | Slight quota overrun; API-cost amplification. | `SELECT … FOR UPDATE` on a per-user quota row or a serialisable transaction; per-user limit on create. (Agent 08) |
| SEC-024 | Info | api / Steam | `services/api/src/auth/steam.rs:118-129` | Nonce is recorded before `check_authentication`, so assertions that Steam later rejects still consume nonce rows (bounded by the per-IP limit and the prune job). Verification itself is sound (see verified-OK list). | Table growth only. | Insert the nonce after `is_valid:true` inside the same request, or keep as is and rely on pruning. |
| SEC-025 | Info | recorder IPC | `crates/csl-capture/src/win/pipe.rs:130-189` | Neither side verifies the peer process: the recorder does not check `GetNamedPipeClientProcessId` == parent PID; the supervisor (not in repo) should check `GetNamedPipeServerProcessId` == spawned child PID. Same-user boundary already applies. | Same-user malware could connect first; it could also do worse directly. | Add both PID checks when the desktop supervisor lands. (Agents 02, 07) |
| SEC-026 | Info | api / config | `services/api/src/config.rs:17-25` | `R2Config` derives `Debug` with `secret_access_key: String`. `Config`'s manual `Debug` hides it today, but any `?r2` log would leak it. | Future debug log prints the R2 secret. | Use `csl_storage::config::Secret` (redacting) or a manual `Debug`. (Agent 08) |
| SEC-027 | Info | csl-audio | `crates/csl-audio/src/win/capture.rs:594-662` | On activation timeout the function returns while the async activation may still be running; `params`/`prop` live on the stack. Microsoft's sample keeps them alive only for the call; whether the blob is copied synchronously is not documented. Theoretical late read. | Practically unreachable (5 s timeout). | Box the params and move ownership into the completion handler. (Agent 03) |
| SEC-028 | Info | api / servers | `services/api/src/admin.rs:740-776` | Rotation has no grace period (plugin drops to 401 until reconfigured, events are kept) and silently re-activates a deactivated server. | Rotating a compromised-then-deactivated server re-enables it. | Keep `active` unchanged on rotate; optional previous-secret grace (library already supports a secret list). (Agent 08) |
| SEC-029 | Info | infra | `infra/terraform/r2/outputs.tf:16-38` | `sensitive = true` hides outputs from the CLI, but Terraform state still contains the R2 secret. | Local/unencrypted state file leaks R2 write credentials. | Remote state backend with encryption and restricted access; never commit `*.tfstate` (add to `.gitignore`). (Agent 06, 13) |
| SEC-030 | Info | api / hardening | `services/api/src/app.rs:124-131`, `error.rs:457-466`, `state.rs:277-279` | No `Strict-Transport-Security`; S3 `InvalidRequest` messages and serde error text are echoed to clients (no secrets; minor fingerprinting). | — | Add HSTS (or at the edge), map storage validation errors to fixed messages. (Agent 08) |

## Verified OK (controls checked in code)

Backend / auth
* Steam OpenID: `openid.ns`, `mode=id_res`, `op_endpoint` == configured endpoint, exact
  `return_to` match (regenerated from `user_code` + `state`), required signed-field set
  (`op_endpoint,claimed_id,identity,return_to,response_nonce,assoc_handle`), `identity == claimed_id`,
  claimed_id regex anchored to `https://steamcommunity.com/openid/id/\d{17}$`, nonce age ±600 s and
  single use (unique insert), server-side `check_authentication` over all `openid.*` fields with
  `is_valid:true` required, HTTP client has redirects disabled and a 10 s timeout
  (`auth/steam.rs:71-164`, `state.rs:200-204`). No open redirect: the only redirect target is built
  from configuration (`routes.rs:273-279`). `CSL_STEAM_OPENID_ENDPOINT` must be https.
* Login state compared in constant time (`routes.rs:406-408`); approval is a single
  `pending→approved` transition; token issuance is a single `approved→consumed` transition.
* Tokens: 32 bytes from `OsRng`, SHA-256 hashed at rest; refresh rotation under `FOR UPDATE`;
  reuse revokes the family and deletes its access tokens; logout revokes the family; roles are read
  from the DB on every request (demotion is immediate) (`auth/mod.rs`).
* user_code: 8 chars from a 27-symbol alphabet with rejection sampling (≈38 bits), 10-min TTL,
  only `pending` codes resolve; brute force is impractical even with SEC-008 bypasses.
* RBAC: all 18 admin routes use `RequireEditor`/`RequireAdmin` as documented (enumerated in
  `admin.rs`); `assign`, `storage`, `servers_*`, `users*` are admin-only; admins cannot drop their
  own admin role. User routes extract `AuthUser`; `/health`, `/v1/time`, device/refresh/Steam pages
  and telemetry (HMAC) are the only unauthenticated routes.
* IDOR: clip get (owner or editor, 404 otherwise), delete (owner or admin), upload create/presign/
  complete/abort (`owned_upload` filters by owner), match linkage requires roster membership,
  `HighlightAck` scoped by `user_id`. Object keys are server-derived `clips/{owner}/{clip}.mp4`.
* SQL: every query uses bind parameters; `QueryBuilder` pushes only constant SQL fragments and
  `push_bind` values; `ILIKE` input escapes `\ % _`; sort/status filters are allow-listed.
* Input limits: JSON 256 KiB (`DefaultBodyLimit`), telemetry 1 MiB (`to_bytes` limit), clip title/
  tags/tracks/dimensions/score/event-id counts bounded, review note ≤ 2000, WS message/frame 64 KiB,
  30 s request timeout, presign ≤ 200 parts/request, part numbers range-checked.
* Upload completion: full part set required, `head` size must equal the declared size else the
  object is deleted and the upload aborted; quota and max size checked; content type pinned.
* Presign TTLs: parts clamped ≤ 15 min (`plan.rs:25`, config validation ≤ 900 s), GET ≤ 10 min;
  URLs are per object + upload id + part number.
* Telemetry: HMAC-SHA256 over the raw body bytes, constant-time compare (`subtle`), ±300 s skew,
  body `server_id` must equal `X-CSL-Server`, unknown/inactive server → 401 (no enumeration),
  dedupe by `(server, epoch, seq)` and `(server, event_id)` so replays inside the window are no-ops,
  batch ≤ 500 events. Server secrets: XChaCha20-Poly1305, random 24-byte nonce per seal, AAD =
  server id, version byte, key from `CSL_SECRET_KEY` (32 bytes, validated).
* Logging: trace spans record method + path only; Steam API key and presigned URLs stripped from
  errors (`without_url`); `Config` Debug redacts; audit log stores no tokens/bodies.
* CORS: only configured admin origins, credentials not allowed, bearer header auth (no cookies) →
  no CSRF on the JSON API and no cross-site WebSocket hijacking.
* HTML pages: escaped output, CSP `default-src 'none'`, `frame-ancestors 'none'`,
  `X-Frame-Options: DENY`, `no-store`, `no-referrer`.

csl-telemetry / csl-storage / csl-uploader
* `signing::verify` rejects malformed/short/long signatures and padded timestamps
  (regression tests `sec_ok_*`); `ingest::verify_request` checks size before lookup and never
  parses before the MAC; library `validate_batch` uses saturating arithmetic.
* `HttpDirectoryConfig`/`HttpCslDirectory` Debug redact the API key; path segments percent-encoded.
* `R2Config`/`Secret` in csl-storage redact in Debug/Display; object keys validated (no empty/`.`/
  `..` segments, no control chars or backslash, ≤ 1024 bytes); XML parsed by rusty-s3/quick-xml
  (no DTD/entity expansion) and a substring helper for error codes; 200-with-error bodies detected.
* Uploader: part PUTs use a separate client without credentials, explicit `Content-Length`;
  `local_path` stripped before any API call; tokens obtained from a provider, one refresh on 401.

Recorder / audio
* Named pipe: protected DACL `D:P(A;;GA;;;<current user SID>)` built from the process token
  (`TokenUser`), `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, max 1 instance,
  session id restricted to `[A-Za-z0-9_-]{1,64}`; security descriptor freed after creation.
* IPC frames limited to 1 MiB on read and write (`ipc.rs:43,84`), length checked before allocation.
* `unsafe` review (csl-capture `win/*`, csl-audio `win/*`): every block has a `SAFETY:` comment;
  COM out-arrays from `MFTEnumEx` are taken element-wise and freed once; `MFT_OUTPUT_DATA_BUFFER`
  `ManuallyDrop` fields are reclaimed after `ProcessOutput`; `CoTaskMemFree`/`LocalFree`/
  `PropVariantClear` pair with their allocators; handles wrapped in RAII types. No UAF/double
  release found (one theoretical timeout case, SEC-027).
* Anti-cheat-relevant APIs: no memory access, injection, hooks or input APIs (see the analysis).

Plugin
* HMAC verified against vectors; JSON built with escaping of `"` `\` and control characters,
  UTF-8 byte-bounded truncation that does not split surrogates; https required unless explicitly
  allowed; secret never logged; poison batches (400/413/422) dropped instead of wedging the queue;
  spill ring bounded.

## Regression tests added

`tests/integration/tests/security_round1.rs` (only `csl-telemetry`/`csl-contracts` public APIs):
`sec_ok_signature_binds_body_timestamp_and_key`, `sec_ok_skew_window_is_bounded`,
`sec_ok_ingest_order_and_server_binding` (pass); `sec_015_extreme_timestamp_is_rejected_without_panic`,
`sec_016_directory_requires_https` (`#[ignore]`, fail until fixed).

Tests to add by owners (need crates the integration package does not depend on):
* SEC-001: callback without the login cookie → 400; forwarded Steam URL from another browser fails.
* SEC-002: forged kinds/score with a real event id → stored values equal the server highlight;
  teammate kill id → `verified=false`.
* SEC-003: opponent receives no `FeedEvent`/enemy alive counts before `RoundEnded`.
* SEC-006: PUT of `part_size + 1` bytes to a presigned URL is rejected (signature mismatch on the
  signed `content-length`); verify against moto and, in the live-R2 milestone, against R2.
* SEC-008: 60 001 distinct keys then 1 000 checks complete in < 50 ms.
* SEC-011: `SaveClip` with `\\server\share\a.mp4` or a path outside `clips_root` → `InvalidRequest`.

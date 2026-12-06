# Agent 08b — Backend security & admin gaps (T2.2b)

Date: 2026-12-07 · Branch: `worktree-agent-a27f42a5353235a21` (main dev branch merged, incl.
Agent 08a's integration) · Scope: security round 1 findings owned by the backend
(`docs/reviews/security-2026-12-round1.md`), F-06a, supply chain, admin API gaps.

## Status per finding

| Finding | Status | Where / how |
|---|---|---|
| **SEC-001** login CSRF / device-code session fixation | fixed | `auth/browser.rs`, `auth/routes.rs`. The confirmation page is GET-only; the user confirms with a POST form, which sets `__Host-csl_login` (random nonce; Secure, HttpOnly, SameSite=Lax, Path=/, 15 min). Its SHA-256 is stored in `device_auth_requests.browser_binding_hash`. `/auth/steam/callback` requires the cookie and compares it in constant time **before** state check and Steam verification, then clears it. A Steam URL forwarded to another browser fails (400). A request bound to one browser cannot be re-confirmed from another (409). |
| **SEC-005** device-code phishing, staff session length | fixed | The page shows the code, request age, requester IP and app (User-Agent), plus a "different network" warning (/64-aware). Staff families: refresh idle 12 h, absolute 7 d (`LEAST(expires_at, created_at+7d)`, applied at login and at every refresh, so a promoted player is clamped too). Access and refresh expiry are capped at the family expiry. Step-up: role changes and server register/rotate need a session ≤ 10 min old (`403 reauth_required`). A role change revokes the target's sessions. `auth.login` is audited with roles. Device-start: separate per-IP budget plus a global cap on pending requests (429). Unknown-code lookups count toward a per-IP miss budget. User-code entropy is unchanged (27^8 ≈ 2^38, `crypto.rs` is not mine); with the miss budget and pending cap a guess succeeds with probability < 10^-7 per request. All values are env-configurable (`CSL_STAFF_*`, `CSL_MAX_PENDING_DEVICE_REQUESTS`). |
| **SEC-006** part size not bound | fixed | `csl-storage`: `presign_upload_part(.., content_length, ..)` signs `content-length` (SignedHeaders `content-length;host`). New `list_parts_detailed`. API: each URL carries the planned length. Complete compares ListParts sizes and ETags with the plan before CompleteMultipartUpload (400 + `part_number`). Resume reports only correctly sized parts. Verified against moto **and** an independent botocore SigV4 oracle (moto does not verify presigned signatures): the right length matches; len+1 and 5 GiB do not. |
| **SEC-007** Sybil storage cost | fixed (tiers) | `quota.rs`. Tiers: player 5 GiB stored and 5 GiB per 24 h; rostered (SteamID in `match_players`) 50 GiB and 20 GiB per 24 h; staff unlimited. All set by env `CSL_QUOTA_*` / `CSL_DAILY_UPLOAD_*`. Over quota → 413 `too_large` with `reason: quota_exceeded`. Over the daily cap → 429 `rate_limited` with `reason: daily_upload_cap` and Retry-After. Both carry `tier`, `limit_bytes`, `used_bytes`. Per-user limits on upload create (30/min) and complete (60/min). |
| **SEC-008** limiter keys, memory and proxy handling | fixed | `ratelimit.rs` rewritten: 64 shards, sliding window (current + previous), O(1) per check, bounded at 100 k keys with an overflow bucket (no scans). IPv6 keys are bucketed by /64; IPv4-mapped addresses map to v4. Trusted proxies: `CSL_TRUSTED_PROXIES` (CIDRs, off by default) and `CSL_CLIENT_IP_HEADER`. Headers are read only from trusted peers, and XFF is walked right-to-left skipping trusted hops. Legacy `CSL_TRUST_PROXY` (rightmost XFF) is kept. Single-instance only; a shared limiter is still needed for more instances. |
| **SEC-009** erasure / export / retention | fixed | `account.rs`. `GET /v1/me/export` returns `AccountExport`. `DELETE /v1/me` runs in stages: revoke sessions and abort multiparts; then one transaction queues the object keys in `pending_object_deletions`, anonymises the audit log (actor, IP, user target, `owner`/`steam_id` details) and deletes the user (cascades); then the objects are deleted and leftovers are retried. The last admin is protected (409). Hooks: `process_pending_deletions`, `retention_tick` (audit auth 90 d / all 365 d, raw telemetry 90 d, unclipped highlights 90 d, clip rows whose object expired, checked by HEAD). |
| **SEC-012** state-changing GETs | fixed | Confirm and deny are POST forms with an HMAC CSRF token bound to `__Host-csl_csrf` (SameSite=Strict), plus an Origin / Sec-Fetch-Site check. Responses are 303. |
| SEC-014 (API half) | fixed | Presigned GETs pin `response-content-type` and attachment disposition (in csl-storage). |
| SEC-018 bootstrap admin | fixed | Granted only while no admin exists; audited as `auth.bootstrap_admin`. |
| SEC-022 supply chain | fixed / accepted | ctutils 0.4.9. csl-localdb allows rusqlite `>=0.32,<0.44`: the desktop workspace resolves 0.43 (8 localdb tests pass on 0.43). The root lock stays on 0.32, because sqlx 0.8's optional `libsqlite3-sys 0.30` `links` conflict blocks it. Root `deny.toml` (Agent 11 proposal) and `.cargo/audit.toml` were added, with reasoned ignores. |
| SEC-023 quota race / R2 amplification | fixed | The quota check runs under `SELECT … FROM users FOR UPDATE` in the transaction that records the upload. A concurrency test confirms it. |
| SEC-024 nonce before verify | fixed | The EXISTS pre-check runs first; the unique INSERT happens only after `is_valid:true`. |
| SEC-028 rotate re-activates | fixed | `active` is unchanged. The previous secret is valid for `CSL_SECRET_ROTATION_GRACE_S` (900 s; lead request), stored in 08a's `prev_secret_enc`/`prev_secret_expires_at`. |
| SEC-030 (uploads) | fixed | Provider error text is no longer echoed by uploads and thumbnails. |
| **F-06a** | fixed | Complete is idempotent, including a concurrent complete and "assembled at the provider but not recorded" (NotFound → HEAD size check). Resume returns `completed_parts`. Parts are ≥ 5 MiB and equal except the last. |

Admin gaps (all editor+ and audited):
- `GET /v1/admin/clips/{id}`.
- `created_from`/`created_to` filters.
- `AdminClipItem.thumbnail_url` (≤ 10 min) and `assigned_editor_name`.
- Collection PATCH, DELETE, remove item (positions compacted), PUT reorder (permutation check).
- Thumbnail presigned PUT (type and length signed, ≤ 512 KiB) and complete (HEAD check; a bad object is deleted); clip delete removes the thumbnail.
- Contract types: `UpdateCollectionRequest`, `ReorderCollectionRequest`, `ThumbnailUploadRequest`, `AccountExport` (+ `AccountProfile`, `AccountSession`).
- API.md updated.

Migration: `20261207200001_security_round1.sql` (additive).

## Tests

* New `services/api/tests/security_round1.rs` (16 tests, one or more per fix).
* Updated harness: `begin_login` now walks GET page → POST confirm (CSRF) → 303, keeps the login cookie per `state`, and `TestApp::callback` sends it.
* Adjusted existing tests to the new behaviour: deny is a POST; role change revokes sessions; rotation grace with acceptance inside the grace period and rejection after it; SEC-028 inactive stays inactive.
* Unit tests: limiter (incl. 60 k keys then 1000 checks < 50 ms), proxy resolution, CSRF/HMAC vector, cookies, quota/retention env, part lengths, storage signing.
* Storage emulator tests (`MOTO_PORT=5131`) with the oracle: 8/8. `csl-api --test r2_storage` against moto: ok.
* `cargo fmt`, `cargo clippy --workspace --all-targets -D warnings`: clean. `cargo test --workspace` (after merging the main branch): 461 passed, 0 failed, 10 ignored.
* `cargo deny --offline check advisories licenses bans sources`: ok. `cargo audit --no-fetch`: ok with the documented ignores (local advisory DB; GitHub fetch is blocked here).

## Open issues / not done

* Uploaded content is not hashed server-side (`sha256` is still unverified; needs per-part `x-amz-checksum-sha256` if R2 supports it, or a post-upload hash job). There is no `ftyp` sniff (SEC-014 second half) and no global in-flight bytes cap.
* Signed `content-length` was verified against moto + botocore only; it needs one live R2 check (presign a part → PUT with a wrong length must get 403).
* `reauth_required` is not an `ApiErrorCode` variant (it decodes as `Unknown`, i.e. a 403). Add the variant together with a contract-cases/TS fixtures update. The admin SPA must handle it by re-login.
* Rate limiting is per process (multi-instance needs Redis or similar).
* HSTS (SEC-030 rest) belongs at the edge or in 08a's layer stack.

## Requests to other agents

* **Agent 08a** (main.rs / maintenance.rs):
  * Call `ratelimit::validate_proxy_env()` and `quota::validate_env()` at startup (fail fast).
  * In the maintenance loop, call `account::process_pending_deletions(&state, 100)` and `account::retention_tick(&state, &account::RETENTION, 1000)` (hourly).
  * SEC-010/013/021/026 remain with 08a.
* **Lead**:
  * ADR for sqlx ≥ 0.9 (MSRV 1.94). It unblocks rusqlite ≥ 0.41 in the root lock; then drop the RUSTSEC-2026-0459 ignores and narrow the csl-localdb range.
  * Live R2 check of signed content-length.
* **Admin SPA / desktop**:
  * Login is now a POST form (handled by the page itself).
  * Handle `reauth_required`.
  * Upload the thumbnail after the clip upload via the new endpoints.
  * Show quota errors using `reason`/`limit_bytes`/`used_bytes`.

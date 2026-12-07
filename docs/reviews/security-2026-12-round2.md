# Security audit — round 2 (T3.1b)

Auditor: Agent 11 (Security & Anti-Cheat). Date: 2026-12-06. Code: `claude/csl-capture-multi-agent-9c4sq9`
@ `cedd244` (includes T2.9: sha256 verifier/quarantine, immediate session revocation).
Method: code read of the round-1 fixes (not the agent summaries), the desktop app
(`apps/desktop`: Tauri v2 core + React UI), the admin SPA (`apps/admin`) and the backend paths they
use; tests that cover the fixes were run (see "Tests"); `cargo deny`, `cargo audit` (root **and**
desktop lockfiles) and `pnpm audit` for both apps. Windows-only code (named pipe, WASAPI, WGC,
Credential Manager, NSIS) was reviewed statically; there is no Windows host here.

Companion documents (updated in this round): `docs/security/anti-cheat-analysis.md`,
`docs/security/privacy-data-inventory.md`. Round 1: `docs/reviews/security-2026-12-round1.md`.

## Summary

| Severity | New in round 2 | IDs |
|---|---|---|
| Critical | 0 | — |
| High | 0 | — |
| Medium | 3 | SEC-201, SEC-202, SEC-203 |
| Low | 9 | SEC-204 … SEC-212 |
| Info | 7 | SEC-213 … SEC-219 |

Round-1 status (30 findings): **20 fixed**, **5 partly fixed**, **5 open** (the partly fixed and
open ones are Medium-to-Info: SEC-005 is the only Medium; none is accepted by an ADR). The four round-1 High findings are fixed and covered by tests.

**Release blockers (proposal):** SEC-201 (voice reaches uploads despite "Upload voice tracks: off"
when "Voice in the mix" is on) and SEC-202 (live enemy information to staff sockets, contrary to
ADR-0012) before any tournament pilot; SEC-203 (desktop lockfile with known advisories, not
audited in CI) before the first public build. Nothing found allows remote code execution,
authentication bypass, IDOR or credential disclosure.

## 1. Round-1 regression check

Evidence is the code at `cedd244`. "Test" names the test that was run in this round and passed.

| ID | Status | Evidence (file:line) | Test |
|---|---|---|---|
| SEC-001 High login binding | **Fixed** | `services/api/src/auth/routes.rs:541-553` (callback requires `__Host-csl_login`, constant-time compare before state check and before Steam), `:356-379` (binding set on POST confirm, cannot be taken over), `auth/browser.rs:24-26,90-144` | `services/api/tests/security_round1.rs::sec_001_callback_must_come_from_the_confirming_browser`, `sec_001_login_cookie_attributes`; e2e `tests/integration/tests/e2e_server_pipeline.rs` (no cookie / no CSRF negatives) |
| SEC-002 High forged verified highlights | **Fixed** (ADR-0014) | `services/api/src/clips.rs:140-160` (`server_highlight`: `WHERE id = $1 AND player_steam_id = $2`), `:215-250` (server row replaces client fields; only way to `verified`) | `clips_uploads`, e2e (forged/foreign highlight id attaches nothing) |
| SEC-003 High live enemy info to players | **Fixed for players** (ADR-0012); see **SEC-202** for staff | `services/api/src/realtime.rs:300-311` (`alive` only with `include_alive`), `:343-344`, `:355-367`, `:571-608` (players get kills only after `rounds.ended_at`), `:610-632`; desktop strips again `apps/desktop/src-tauri/src/core.rs:953-1003` | `telemetry_realtime::match_updates_and_feed_events_reach_rostered_players`, e2e (0 feed entries mid-round, 9 at round end), `security_round2::sec2_ok_adr0012_alive_count_is_omitted_from_player_view` |
| SEC-004 High voice/mic default on | **Fixed** (ADR-0013); residual **SEC-201** | `crates/csl-contracts/src/settings.rs:117-150` (voice/mic off, `include_voice_in_mix:false`), `:224-226` (`upload_voice_tracks:false`); strip `apps/desktop/src-tauri/src/uploads.rs:243-275` | `security_round2::sec2_ok_adr0013_privacy_defaults`; desktop `prepare_for_upload` unit tests |
| SEC-005 Med device-code phishing | **Partly fixed** | (a) page shows code, age, requester IP/UA + warning `auth/browser.rs:246+`; (c) staff idle 12 h / abs 7 d `auth/mod.rs:1-10,166-200`, step-up `auth/mod.rs:154` + `ApiErrorCode::ReauthRequired`; (d) `auth.login` audited `routes.rs:186`. **(b) not done**: the admin SPA still signs in with the device flow (`apps/admin/src/auth/SignInPage.tsx:44-60`). No ADR. | `sec_005_confirmation_page_shows_requester`, `sec_005_staff_sessions_are_short_lived`, `sec_005_role_changes_need_a_recent_login_and_end_target_sessions` |
| SEC-006 Med part size not bound | **Fixed** (moto + botocore oracle; live R2 check outstanding) | `crates/csl-storage/src/r2.rs:314-340` (`content-length` signed), unit asserts `r2.rs:603,629`; complete compares ListParts to plan (`uploads.rs`) | `sec_006_part_urls_bind_the_planned_part_size`, `security_round2::sec2_ok_presigned_puts_sign_length_and_type` |
| SEC-007 Med Sybil storage | **Fixed** (tiers) | `services/api/src/quota.rs:1-30,70-90` (player 5 GiB, rostered 50 GiB, daily caps) | `sec_007_quota_tiers_and_daily_cap` |
| SEC-008 Med limiter | **Fixed** (single instance) | `services/api/src/ratelimit.rs:1-30` (64 shards, O(1), /64 buckets, overflow bucket, trusted-proxy CIDRs) | ratelimit unit tests (60 k keys + 1 000 checks < 50 ms) |
| SEC-009 Med erasure/export/retention | **Fixed**; gaps **SEC-207/208** | `services/api/src/app.rs:65-66`; `account.rs:46-128` (export), `:130-222` (delete), `:358-480` (retention) | `sec_009_export_and_delete_account`, `sec_009_failed_object_deletes_are_retried_and_retention_applies` |
| SEC-010 Low own validator | **Fixed** | `services/api/src/telemetry.rs:4,26-27,137,190` (`csl_telemetry::ingest::verify_request_with` + library `validate_batch`) | `telemetry_realtime` |
| SEC-011 Low SaveClip any path | **Open** (now **SEC-206**: desktop explicitly allows UNC) | recorder `crates/csl-capture/src/engine/mod.rs:544-557` (only absolute + `.mp4`), `mux/mod.rs:213,251-261` (`create_dir_all`, `truncate`); desktop `apps/desktop/src-tauri/src/settings_store.rs:61-69,217-221` | `security_round2::sec2_206_*` (ignored, **fails today**) |
| SEC-012 Low state-changing GETs | **Fixed** | `auth/routes.rs:322-330` (`same_origin` + CSRF), `auth/browser.rs:9-13,140-160` | `sec_012_confirm_and_deny_are_csrf_protected_posts` |
| SEC-013 Low `?access_token=` | **Open** | `services/api/src/realtime.rs:44-47,66-69` | — |
| SEC-014 Low content type / disposition | **Fixed** | `crates/csl-storage/src/r2.rs:225-236,465-473`; `ftyp` sniff `services/api/src/integrity.rs`; sha256 verifier `verifier.rs` | `t28_backend` (non-MP4 rejected), `t29_backend::verifier_verifies_honest_uploads_and_quarantines_mismatches`, `security_round2::sec2_ok_presigned_clip_get_*` |
| SEC-015 Low timestamp overflow | **Fixed** | `crates/csl-telemetry/src/signing.rs:54-56` (`abs_diff`) | `security_round1::sec_015_*` (un-ignored, passes) |
| SEC-016 Low directory http/redirect/body | **Fixed** | `crates/csl-telemetry/src/directory.rs:347-348,381-397,420-425,449-466` | `security_round1::sec_016_*` (un-ignored, passes) |
| SEC-017 Low uploader URL/timeout | **Partly fixed**: per-part timeout `crates/csl-uploader/src/transfer.rs:87,144-152`; **no https/host check** of part URLs; `ReqwestBackend::new` still accepts `http://` (`backend.rs:102-112`); desktop thumbnail PUT has the same gap (**SEC-211**) | — |
| SEC-018 Low bootstrap admin | **Fixed** | `auth/routes.rs:639-655` | `sec_018_bootstrap_admin_only_when_no_admin_exists` |
| SEC-019 Low game-process handles | **Open** | `crates/csl-capture/src/win/window.rs:32` (`PROCESS_QUERY_LIMITED_INFORMATION`), `crates/csl-audio/src/win/process.rs:54` (`PROCESS_SYNCHRONIZE`) | static review |
| SEC-020 Low plugin moderators | **Fixed** (permission or `authLevel >= 2`); secret still in the config file (documented, README:62-63) | `plugins/oxide-csl-telemetry/CSLTelemetry.cs:1173,1178` | plugin not compiled here |
| SEC-021 Low socket caps | **Partly fixed**: revocation is immediate (F-31, `hub.rs`, `realtime.rs:114-135`); **no per-user/IP socket cap**, no upgrade rate limit; sockets outlive the 15-min access token until the family expires | `services/api/src/hub.rs:84-100` | `t29_backend::revoked_sessions_get_goodbye_within_one_second` |
| SEC-022 Low supply chain | **Fixed for the root lock**; **regressed for the desktop lock** (**SEC-203**) | `deny.toml`, `.cargo/audit.toml`; ctutils fixed | `cargo deny` / `cargo audit` (below) |
| SEC-023 Info quota race | **Fixed** | `quota.rs:18` (`FOR UPDATE`) | `sec_023_concurrent_creates_cannot_overrun_the_quota` |
| SEC-024 Info nonce before verify | **Fixed** | `auth/steam.rs` (EXISTS pre-check, insert after `is_valid:true`) | `auth` tests |
| SEC-025 Info pipe peer PID | **Open** (now part of **SEC-205**) | no `GetNamedPipeClientProcessId` in `crates/csl-capture/src/win/pipe.rs`, no `GetNamedPipeServerProcessId` in `apps/desktop/src-tauri/src/recorder/launcher.rs:220-262` | — |
| SEC-026 Info R2Config Debug | **Fixed** | `services/api/src/config.rs:33-45` (manual `Debug`) | — |
| SEC-027 Info activation params | **Open** (comment asserts a synchronous copy; params still on the stack) | `crates/csl-audio/src/win/capture.rs:596-666` | — |
| SEC-028 Info rotate re-activates | **Fixed** (+900 s grace) | `services/api/src/admin.rs:1055-1078` | `admin` rotation tests |
| SEC-029 Info tfstate | **Partly fixed**: `infra/terraform/r2/.gitignore:2-3`; no encrypted remote backend configured | — |
| SEC-030 Info HSTS / error text | **Fixed** (HSTS with `CSL_TLS_TERMINATED_UPSTREAM`, `app.rs:52,163-169`; storage errors mapped to fixed text) | `t28_backend` (HSTS on/off) |

Tally: **20 fixed** (001, 002, 003 for players, 004, 006, 007, 008, 009, 010, 012, 014, 015,
016, 018, 020, 023, 024, 026, 028, 030), **5 partly fixed** (005, 017, 021, 022, 029), **5 open**
(011, 013, 019, 025, 027). None is accepted by an ADR. The SEC-003 staff residual is tracked as
SEC-202, the SEC-022 desktop regression as SEC-203, SEC-011 as SEC-206, SEC-025 within SEC-205.

## 2. New findings (sorted by severity)

| ID | Sev | Component | Location | Description | Exploit / failure scenario | Fix (owner) |
|---|---|---|---|---|---|---|
| SEC-201 | Medium | desktop upload / privacy (ADR-0013) | `apps/desktop/src-tauri/src/uploads.rs:236-275` (`private_tracks` / `prepare_for_upload`), `crates/csl-audio/src/engine.rs:127-131` (`role_in_mix`), UI text `apps/desktop/src/screens/Settings.tsx:739-740,1131-1132` | The upload strip removes only tracks whose **role** is Voice/Mic. When "Voice in the mix" (`audio.include_voice_in_mix`) is on, voice and mic are also mixed into track 1 (Mix). With "Upload voice tracks" **off**, the uploaded copy keeps the Mix track, i.e. the voices are uploaded. With `separate_tracks=false` there is no Voice track at all, `private_tracks()` is false and the **original file** is uploaded unchanged. The clip metadata does not record whether the Mix contains voice, so the uploader cannot know. The "Upload voice tracks" help text says voice is "removed from the copy that is uploaded". | Player enables Discord capture and "Voice in the mix" for local highlight reels, leaves "Upload voice tracks" off (default). Auto-upload sends every clip with teammates' Discord voices in track 1; staff download and publish. This is the SEC-004 GDPR exposure again, behind a UI promise that says it cannot happen. | (1) Contracts (Agent 01, additive): `AudioTrackInfo.sources: Vec<AudioRole>` (or `ClipMetadata.mix_includes_voice: bool`) written by the recorder (Agent 02/03) from the settings in force at recording. (2) `prepare_for_upload` (Agent 07): if `!upload_voice_tracks` and the Mix carries Voice/Mic, drop the Mix too when a separate Game track exists, otherwise **refuse** the upload with a clear message (fail closed); treat "unknown" (old clips, no field) as "may contain voice". (3) UI: make "Voice in the mix" state that it affects uploads, or disable it while "Upload voice tracks" is off. Regression test in `uploads.rs` tests: mix-with-voice + `upload_voice_tracks=false` → not uploaded / Mix dropped. |
| SEC-202 | Medium | api realtime (competitive integrity, ADR-0012) | `services/api/src/realtime.rs:527-538` (`observers` = every connected editor/admin socket not on the connected roster), `:575-582` (live `FeedEvent`), `:655-663` (`MatchUpdate` with `include_alive=true` on every batch), `:630,677`; contract doc `crates/csl-contracts/src/realtime.rs:56-58` ("delayed views") | ADR-0012 allows staff dashboards to see alive counts **after the round**; the implementation streams enemy alive counts and the full kill feed (killer, victim, weapon, headshot) **live** to any staff connection whose user is not a connected roster member. The admin SPA does not consume realtime and the desktop strips both, so the data only reaches staff who connect their own WebSocket client, but the server sends it. Editors are likely to be community members with friends on teams; a staff member playing on an alt Steam account, or whose desktop is offline, is an "observer". | An editor runs a 20-line WebSocket client with their bearer token during a CSL match and relays "B has 2 alive, their AWP is dead" to a team on Discord. This is exactly the cheat-aid channel SEC-003 closed for players. | Default: send staff the same player view until `RoundEnded` (feed dump + counts at round end), i.e. remove the live branch; if a live broadcast/caster view is wanted, make it a per-tournament server flag (default off, CSL-approved) **with a broadcast delay** (≥ 1 round or ≥ 60 s) and only for a dedicated `caster` role, audited on connect. Update ADR-0012 (lead + CSL). Test: a connected admin not on the roster receives no `FeedEvent`/`alive` before `RoundEnded`. (Agent 08; policy lead + CSL) |
| SEC-203 | Medium | supply chain (desktop) | `apps/desktop/src-tauri/Cargo.lock:3364` (rusqlite 0.32.1 → libsqlite3-sys 0.30.1), `deny.toml` ignore rationale, `.cargo/audit.toml`, `.github/workflows/ci.yml:341-351` | `cargo audit -f apps/desktop/src-tauri/Cargo.lock`: **4 vulnerabilities** — RUSTSEC-2026-0459 libsqlite3-sys 0.30.1 (bundled SQLite in the shipped app), RUSTSEC-2026-0009 time 0.3.45 (tracing-appender, cookie, notification), RUSTSEC-2026-0194/0195 quick-xml 0.38.4 (via `plist`, macOS-only, not in the Windows build) + 4 unmaintained warnings (chrono, zbus/zvariant — Linux-only). The root ignore of RUSTSEC-2026-0459 is justified by "the desktop workspace resolves 0.43", which is **false** in the committed desktop lock. CI audits only the root `Cargo.lock`, runs `cargo deny` without `licenses`, and both steps are `continue-on-error`. | The shipped desktop app links the vulnerable SQLite; the policy says it does not, so no one will fix it. Exploitation needs attacker-written `.db`+`-wal` files in the user's app-data folder (local), hence Medium for the false assurance rather than the bug. | Agent 07: `cargo update -p rusqlite --precise 0.43.x` (localdb allows `<0.44`) and `cargo update -p time` (≥ 0.3.47) in `apps/desktop/src-tauri`, re-run the 8 localdb tests. Agent 13: run `cargo audit --file apps/desktop/src-tauri/Cargo.lock` and `cargo deny --manifest-path apps/desktop/src-tauri/Cargo.toml check advisories licenses bans sources` in CI; make advisories blocking on PRs that touch a lockfile; add `licenses`. Agent 11/lead: correct the ignore reason (root lock only). |
| SEC-204 | Low | api / account deletion | `services/api/src/account.rs:130-222` (no step-up), desktop `apps/desktop/src/screens/Settings.tsx:1274-1290` | `DELETE /v1/me` irreversibly deletes the account, all clips and objects with any valid 15-min access token; no recent-login check (step-up exists for staff actions, `auth/mod.rs:154`). | Stolen access token (malware, shared PC, leaked log) → attacker wipes a player's clip library before a review deadline. | Require a session ≤ 10 min old (reuse `reauth_required`) for `DELETE /v1/me`; desktop maps it to "sign in again to confirm". Optionally a 7-day soft-delete grace with an email/Steam-visible cancel. (Agent 08, 07) |
| SEC-205 | Low | recorder IPC / desktop | `apps/desktop/src-tauri/src/recorder/launcher.rs:138-142` (`fastrand` session id), `:220-262` (opens the pipe by name, no server-PID check), `src/recorder/supervisor.rs:377-386` (`Hello.pid` self-reported, not compared to `child.id()`), `src/core.rs:837-875` + `src/library.rs:162-170` (`ClipSaved` for an unknown id or a different path is added to the library); recorder `crates/csl-capture/src/win/pipe.rs` (no client-PID check) | Neither side authenticates the peer (SEC-025 open). The desktop trusts every `ClipSaved{path}`: a clip id it never requested and a path other than the one it asked for are both accepted into the library, and `delete_clip(delete_file=true)` then deletes that path if it is a regular `.mp4` (`core.rs:182-199`), `upload_clip` uploads it. The session id comes from `fastrand` (not a CSPRNG). | Another local account that can predict the session id squats `\\.\pipe\csl-capture-recorder-<id>` (FIRST_PIPE_INSTANCE then makes the real recorder fail) and feeds `ClipSaved` events with paths to the victim's own videos; "delete clip + file" removes them. Low: needs name prediction (pipe names are not secret once created, but the squat must precede creation) or same-user code. | Desktop: `GetNamedPipeServerProcessId(pipe) == child.id()` before Hello (Windows FFI module, `// SAFETY:`), and `Hello.pid == child.id()`; session id from `getrandom`/`OsRng`; accept `ClipSaved` only for a pending id **and** the exact requested path (store it in `PendingClip`); refuse `delete_file` outside the clips folder(s). Recorder: `GetNamedPipeClientProcessId == parent PID` (pass `--parent-pid`). (Agents 07, 02) |
| SEC-206 | Low | desktop settings / recorder (SEC-011) | `apps/desktop/src-tauri/src/settings_store.rs:61-69` (`is_absolute_path` accepts `\\…`), `:217-221`; `crates/csl-contracts/src/settings.rs:443-444` (text only); recorder `engine/mod.rs:544-557` | The clips folder may be a UNC or device path, and the recorder writes wherever it is told (`create_dir_all`, truncate). Reproduced: `tests/integration/tests/security_round2.rs::sec2_206_unc_or_device_clips_folder_is_rejected` (ignored, fails). | XSS in the WebView, or a "set your clips folder to `\\share\clips` for the team NAS" instruction, sends every clip and the user's NTLMv2 hash to a remote host. | `AppSettings::validate` (Agent 01) and `settings_store::validate` (Agent 07): reject `\\`, `//`, `\\?\`, `\\.\` prefixes and non-fixed drives (`GetDriveTypeW == DRIVE_FIXED` in the desktop), canonicalise before use. Recorder (Agent 02): `--clips-root` from the supervisor, reject paths outside it after canonicalisation, reject reparse points, open with `create_new`. Un-ignore the test. |
| SEC-207 | Low | privacy / erasure (F-32) | `services/api/src/account.rs:200-205` (cascade), `:399-412` (unclipped highlights 90 d), `:387-397` (telemetry 90 d); no retention for `match_players`/`matches`; `admin.rs:435` audit detail `editor` not anonymised (`account.rs:224-245` strips only `steam_id`/`owner`); desktop copy `Settings.tsx:1318` "deletes your cloud account, uploaded clips **and highlights**" | After `DELETE /v1/me` the user's SteamID remains in `highlights` (up to `CSL_RETENTION_HIGHLIGHT_DAYS`, default 90 d after creation), `telemetry_events` payloads (90 d), and `match_players` rosters (indefinite). These are tournament-server data about the player (also kept for non-users), which is a defensible legitimate interest, but the UI promises highlight deletion and the privacy notice does not mention it. `clip.assign` audit rows keep the deleted editor's user id in `details.editor`. | EU player deletes the account, later finds their highlights still referenced by SteamID in a CSL data request → complaint; UI statement is inaccurate. | Change the desktop copy to "…and uploaded clips. Match records from CSL servers (rosters, kills, detected highlights) are kept for up to 90 days (rosters: per CSL's record policy)." (Agent 07). Add `editor`/`editor_user_id` to `anonymise_audit` (Agent 08). Lead/CSL: decide roster retention or pseudonymisation of `match_players` for deleted users; document in the privacy notice (inventory rows 7, 9, 19 updated). |
| SEC-208 | Low | privacy / export (Art. 15/20) | `crates/csl-contracts/src/api.rs:745-756` (`AccountExport`), `services/api/src/account.rs:46-128` | The export omits personal data the service holds: the user's audit-log entries (actions and **IP addresses**), match rosters and telemetry events naming their SteamID, review status/notes on their clips (in `clips`, not in `ClipMetadata`), thumbnail existence. | Subject-access request answered with an incomplete file; IPs in `audit_log` are personal data. | Additive `AccountExport` fields (ADR-0011 rule): `audit: [{at, action, ip}]` for actor = user, `matches: [{match_id, team_key, round results}]`, `telemetry_events_count` or the raw events (bounded), `review_status` per clip, `has_thumbnail`. (Agent 08 + 01) |
| SEC-209 | Low | api / thumbnails, quarantine | `services/api/src/verifier.rs:386-389` (quarantine deletes clip + approved copy, not `thumbs/…`; `has_thumbnail` stays true), `services/api/src/clips.rs:576-604` (complete checks HEAD type/size only) | A quarantined clip (bytes did not match the declared sha256: possibly hostile) keeps its uploader-supplied thumbnail, which `GET /v1/admin/clips/{id}` keeps presenting to staff until clip-row retention (90 d). The server never checks that a thumbnail is a JPEG (desktop does, `uploads.rs:278-292`), so a modified client can store any image bytes typed `image/jpeg` (offensive image in the staff queue). Browsers render it only as an image (pinned `image/jpeg`, SEC-014), so no script execution. | Abuser uploads a mismatching clip with a shock image as thumbnail; it stays visible in admin detail views. | Quarantine: add `thumbnail_object_key` to the deletion list and `has_thumbnail = false`. Thumbnail complete: ranged GET of the first 3 bytes (`FF D8 FF`) like `integrity.rs`, delete otherwise. (Agent 08) |
| SEC-210 | Low | desktop asset protocol | `apps/desktop/src-tauri/src/lib.rs:202-208` (`allow_directory(clips_dir, recursive)` on every change, nothing ever forbidden), `tauri.conf.json` `assetProtocol.scope` | The asset scope only grows: every clips folder ever chosen in this run stays readable by the WebView, and a folder such as `C:\` or `C:\Users\<name>` grants the WebView recursive read access to every image/video there. CSP keeps `asset:` out of `connect-src`, so script cannot `fetch()` it, but media can be loaded and drawn into a canvas. | XSS (none found today) could render private photos/videos from the profile and send them out through an IPC command (e.g. as a "thumbnail" to the user's own cloud account) — limited, but avoidable. | Forbid the previous folder (`asset_protocol_scope().forbid_directory`) when it changes; refuse drive roots and the profile root as clips folders (with SEC-206); prefer serving clips by id through a custom protocol handler that looks the path up in the library. (Agent 07) |
| SEC-211 | Low | desktop / server-supplied URLs | `apps/desktop/src-tauri/src/commands.rs:133-142` (`open_url(start.verification_url)`: any scheme, Rust-side opener has no scope), `src/auth.rs:400-433` (thumbnail `PUT` to any URL, default redirect policy) | URLs returned by the backend are used without checks (SEC-017 counterpart in the desktop). | A spoofed/compromised backend (or a debug build pointed at `http://`) opens `file:`/custom-scheme URLs or receives thumbnails on any host. | Open `verification_url` only if `https` and same origin as the API base; thumbnail PUT only to `https` with host = the presign host allow-list returned by `/v1/health` or config, `redirect::Policy::none()` on that client. (Agent 07, 06) |
| SEC-212 | Low | remux fail-closed check | `crates/csl-capture/src/mux/remux.rs:206-215` (unknown handler name → role `None`), `:411-428` (`None` tracks are kept and not reported in `audio_roles`); decision taken from library metadata, not the file (`uploads.rs:236-251`) | The "fail closed" check in `prepare_for_upload` only sees tracks whose handler name it recognises; an audio track with any other name is kept silently, and a clip whose metadata lists no private tracks is uploaded without opening the file. | A future recorder change (renamed handler, a fifth source) or a clip imported from an older build leaks voice. | `remux_without_roles`: treat audio tracks with unknown role as private (drop) or return an error; `prepare_for_upload`: always parse the file's track layout (cheap: `moov` only) and decide from the file. (Agents 02, 07) |
| SEC-213 | Info | admin SPA token custody | `apps/admin/src/api/session.ts:1-50` (refresh token in `sessionStorage`), `SignInPage.tsx:44-60` (device flow) | Refresh token readable by any script in the origin; staff log in with the device flow (SEC-005b). Mitigated by the strict header CSP (`services/api/src/spa.rs:28-31`: `script-src 'self'`, `frame-ancestors 'none'`), no HTML sinks found, 12 h idle / 7 d staff sessions, step-up, reuse detection. | XSS → staff refresh token (≤ 7 d). | Record the trade-off in an ADR (lead); later: HttpOnly `__Host-` refresh cookie on `/v1/auth/refresh` with `SameSite=Strict` + CSRF header, and an authorisation-code flow for staff. (Agent 09, 08) |
| SEC-214 | Info | desktop logging | `apps/desktop/src-tauri/src/logging.rs:16` (`CSL_LOG` applies to all crates) | No token, SteamID or URL with credentials is logged by our code (checked every `tracing::` call in `apps/desktop/src-tauri/src`; errors use `without_url`). A user told to set `CSL_LOG=trace` for support also enables third-party trace logs (HTTP/WebSocket stacks) that may include request headers — the bearer token is in `Sec-WebSocket-Protocol`. | Support log bundle contains a 15-min access token. | Clamp third-party targets in release (`hyper=info,reqwest=info,tungstenite=info,tokio_tungstenite=info,rustls=info`) regardless of `CSL_LOG`; scrub `bearer.` in the crash/log uploader when it is built. (Agent 07) |
| SEC-215 | Info | brand-asset copy (both apps) | `apps/admin/vite.config.ts:17-49`, `apps/desktop/vite.config.ts:22-60` | Verified: names and sources are constants (no path injection; no user/env input reaches `join`). Hardening: `statSync`/`copyFileSync` follow symlinks, and the admin build does not check file type (desktop `check-prod-bundle.mjs` checks `.webp/.svg` and size). | A committed symlink in `assets/brand/csl` would copy an arbitrary local file (≤ 400 KB) into the public bundle at build time. | `lstatSync` and refuse symlinks; check the RIFF/WEBP magic; reuse the desktop bundle check in admin. (Agents 07, 09) |
| SEC-216 | Info | desktop updater | `apps/desktop/src-tauri/tauri.conf.json` (`plugins.updater.pubkey: ""`, `createUpdaterArtifacts: true`), `Cargo.toml` (no `tauri-plugin-updater`) | Verified inert: the plugin is not linked, so the config does nothing; Tauri v2's updater always verifies minisign signatures and refuses an empty key; endpoint is https; no `dangerousInsecureTransportProtocol`. | Someone links the plugin with a placeholder/test key to "make it work". | CI guard: if `tauri-plugin-updater` is a dependency then `pubkey` must be non-empty and match the release public key fingerprint, every endpoint must be `https://`; keep the private key only in the release environment (Agent 13). |
| SEC-217 | Info | crash reports (privacy) | `crates/csl-capture/src/crash.rs:1-20,86-105`, `src/win/crash.rs:11,177` | Local only (no upload path exists). JSON: build, OS, thread, panic message/location (may contain clip paths → Windows user name), backtrace, last `RecorderStatus` (encoder, size, fps, target process name, audio levels). Minidump: `MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory` — stack-referenced heap may include settings, paths and small fragments of frame/audio buffers (incl. voice if enabled). No tokens: the recorder never holds them. | A future "send crash report" feature uploads voice fragments or paths without the user knowing. | Keep upload opt-in per report with preview (as designed in `docs/release/crash-reporting.md`); scrub the user-name segment of paths in the JSON; never attach `.dmp` without an explicit second consent; inventory row 16 updated. (Agents 02, 07) |
| SEC-218 | Info | ADR-0012 residual (own highlights) | `services/api/src/realtime.rs:355-363` (own `HighlightDetected` pushed when finalised), `apps/desktop/src-tauri/src/core.rs:646-682,837-875` | Accepted by ADR-0012: the desktop holds the notification and hides the clip until `RoundEnded`, but the clip file still appears in the clips folder mid-round, and the WebSocket message is readable by a modified client. Whether any highlight kind can reveal something the player did not observe (e.g. a kill credited when a downed enemy bleeds out out of sight) depends on the engine rules. | A player watches the clips folder / sniffs the socket to learn that an out-of-sight downed enemy died. | Ask CSL to confirm the residual (anti-cheat analysis §6); option: hold `HighlightDetected` server-side until `RoundEnded` for kinds whose finalisation can follow an unobserved event, and write auto-clips to a staging folder until the round ends. (Agent 04/08, lead + CSL) |
| SEC-219 | Info | api cosmetic | `services/api/src/auth/routes.rs:549-550` | The error text contains a run of spaces from a line break inside the string literal (`"…start again              from CSL Capture"`). | — | Use `\` line continuation. (Agent 08) |

## 3. Desktop app review (scope item 2): controls verified OK

* **Capabilities (least privilege)**: `apps/desktop/src-tauri/capabilities/main.json` grants only
  event listen/unlisten, eight read-only/self-window operations and the 27 app commands; no `fs`,
  `shell`, `http`, `opener`, `dialog` or plugin JS permissions; no `core:event:allow-emit` (the
  WebView cannot forge `app://` events). `build.rs` registers an explicit command list, so any
  command not granted is denied. `withGlobalTauri:false`, `freezePrototype:true`.
* **CSP** (`tauri.conf.json`): `default-src 'self'`, `script-src 'self'`, `style-src 'self'`,
  `connect-src ipc: http://ipc.localhost` (no network from the WebView), `object-src 'none'`,
  `base-uri 'none'`, `form-action 'none'`, `frame-ancestors 'none'`. Dev CSP only adds
  `'unsafe-inline'` styles and the Vite dev server.
* **Command input validation**: every path-bearing command takes an id or an enum, never a path:
  `open_folder(kind: FolderKind)` (`commands.rs:215-226`), `reveal_clip(id)` and
  `delete_clip(id, delete_file)` resolve the path from the library; `delete_clip_file` deletes
  only regular `.mp4` files and never follows symlinks (`core.rs:182-199`, test
  `refuses_to_delete_non_mp4`). `set_clip_thumbnail` decodes base64, enforces 1 B..512 KiB and the
  JPEG magic (`uploads.rs:278-292`) and writes to `<data>/thumbnails/<uuid>.jpg` (no traversal:
  the name is a `ClipId`). Residual: the base64 string itself is not length-checked before
  decoding (bounded by IPC message size; Info).
* **Deep links**: none (no deep-link plugin, no URL scheme registered). Single-instance callback
  ignores argv (`lib.rs:243-245`).
* **Updater**: inert and cannot be enabled insecurely without a code change (SEC-216).
* **Token storage**: refresh token in Windows Credential Manager (`keyring` `windows-native`,
  DPAPI-protected generic credential `CSL Capture/<api origin>`, `token_store.rs:23-75`); access
  token in memory only; non-Windows dev fallback is a `0600` file (dev only, labelled). Tokens are
  not in localdb, settings, logs or crash reports. Release builds accept only an `https` API base
  baked in at build time (`lib.rs:52-64`; runtime override is debug-only).
* **Local SQLite** (`csl-localdb`, `%APPDATA%\gg.csl.capture\csl-capture.db`): settings, clip
  library (local paths, titles, match context), upload state (upload id, part numbers; no URLs,
  no tokens). Protected by the user-profile ACL; no secret stored.
* **Logs**: daily files, 7 kept, `%LOCALAPPDATA%\gg.csl.capture\logs`; no tokens/SteamIDs logged
  by our code (SEC-214 for third-party trace).
* **Named-pipe IPC**: DACL `D:P(A;;GA;;;<user SID>)`, `PIPE_REJECT_REMOTE_CLIENTS`,
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, one instance (`crates/csl-capture/src/win/pipe.rs:120,150-160`);
  frames ≤ `MAX_FRAME_BYTES` (1 MiB) checked before allocation on both sides
  (`crates/csl-capture/src/ipc.rs:43,85`, `apps/desktop/src-tauri/src/recorder/ipc.rs:28,41`);
  client opens with default `SECURITY_IDENTIFICATION` QoS (the server cannot impersonate the
  desktop). Gaps: SEC-205.
* **ADR-0013 strip**: fail closed when a Voice/Mic **role** remains (`uploads.rs:260-267`); gaps
  SEC-201 (voice in the Mix) and SEC-212 (unknown tracks).
* **Thumbnail upload path**: UI renders 640×360 JPEG → core checks → `POST
  /v1/clips/{id}/thumbnail` (type + length signed into the presigned PUT, ≤ 512 KiB, TTL ≤ 15 min)
  → PUT without bearer → `complete` (HEAD type/size). Gaps: SEC-209, SEC-211.
* **Account export/deletion UX**: export saved to Downloads and revealed; deletion behind a
  confirmation dialog, signs out locally; local clips kept and said so. Gaps: SEC-204 (no
  step-up), SEC-207 (copy says highlights are deleted).

## 4. Admin SPA review (scope item 3): controls verified OK

* **XSS sinks**: no `dangerouslySetInnerHTML`, `innerHTML`, `eval`, `new Function` or
  `document.write` in `apps/admin/src`. URLs: the verification URL passes `safeHttpUrl`
  (`SignInPage.tsx:21-28`); download `href` and media `src` are presigned URLs from the API; the
  avatar is a Steam CDN URL set by the backend. CSV export neutralises formula injection
  (`lib/export.ts:33-39`).
* **CSP served by the backend** (`services/api/src/spa.rs:28-31,77-102`): `default-src 'none'`,
  `script-src 'self'`, `style-src 'self'` (+ `style-src-attr 'unsafe-inline'` for React style
  attributes only), `connect-src 'self'`, `img-src 'self' data: https:`, `media-src 'self' https:
  blob:`, `base-uri 'none'`, `form-action 'none'`, `object-src 'none'`, **`frame-ancestors
  'none'`**, plus `X-Frame-Options: DENY` on every response (`app.rs:175-178`),
  `Referrer-Policy: no-referrer`, `nosniff`. Build-time meta CSP mirrors it.
* **Token handling**: access token in memory, refresh token in `sessionStorage` (SEC-213),
  single-flight refresh, session cleared on 400/401/403.
* **CSRF**: the JSON API authenticates with `Authorization: Bearer` only (no cookies), CORS
  credentials off and origins allow-listed (`app.rs:141-161`) → no CSRF on state-changing calls.
  The only cookie-based forms (Steam confirm/deny) have CSRF tokens + Origin checks (SEC-012).
* **Clickjacking**: `frame-ancestors 'none'` + `X-Frame-Options: DENY` (header, not meta).
* **Dev-fixture gate**: `__FIXTURES__` is a compile-time constant (`vite.config.ts` `define`),
  the fixture adapter is a dynamic import behind it (`main.tsx:21-24`), and
  `scripts/check-no-fixtures.mjs` fails the build if any fixture marker reaches `dist/`.
* **Brand-asset copy**: constant allowlist, no path injection (SEC-215 hardening only).

## 5. T2.9 (merged during this round): controls verified OK

* Verifier (`services/api/src/verifier.rs`): claims with `FOR UPDATE SKIP LOCKED` and a lease;
  hashes by streaming with a `max_bytes + 1` read cap, 10 s connect / 60 s read / size-scaled
  overall timeout, no redirects; quarantine is one transaction guarded on `pending`+`uploaded`
  (idempotent), deletes clip + approved objects, audits `clip.quarantine` without IP, notifies the
  owner; re-upload of a quarantined clip → 409; dedupe ignores disproven hashes. Residual: SEC-209.
* Session revocation (`hub.rs`, `realtime.rs:114-135`): one-shot revocation channel outside the
  bounded queue, `biased` select, re-check right after registration (race closed), periodic
  family check as the cross-instance backstop (`CSL_WS_REVALIDATE_S`, 1..=3600).

## 6. Supply chain (scope item 5)

| Check | Result |
|---|---|
| `cargo deny check advisories licenses bans sources` (root, advisory DB fetched) | **advisories ok, bans ok, licenses ok, sources ok**; 20 `duplicate` + 8 `wildcard` warnings (path deps; `publish = false` still not in `[workspace.package]`) |
| `cargo audit` (root `Cargo.lock`, 380 crates, local DB 1617 advisories; `--no-fetch`) | **0 vulnerabilities** with the 2 documented ignores |
| `cargo audit -f apps/desktop/src-tauri/Cargo.lock` | **4 vulnerabilities, 4 unmaintained** (SEC-203) |
| `pnpm audit --prod` and `pnpm audit` (apps/desktop, apps/admin) | **No known vulnerabilities found** (both) |

Ignores in force: RUSTSEC-2023-0071 (`rsa` via `sqlx-mysql`, lockfile-only, not compiled —
valid); RUSTSEC-2026-0459 (libsqlite3-sys 0.30 pinned in the root lock by sqlx 0.8 — valid for the
root lock, **rationale wrong for the desktop lock**, SEC-203). CI job `security` is non-blocking
and root-only (SEC-203).

## 7. Tests

* New: `tests/integration/tests/security_round2.rs` (QA area, named for this review; only
  `csl-contracts`/`csl-storage` public APIs): 6 pinned controls (presigned GET pins for clips and
  thumbnails, signed length/type and TTLs, key traversal, ADR-0013 defaults, ADR-0012 wire) pass;
  `sec2_206_unc_or_device_clips_folder_is_rejected` is `#[ignore]` and **fails today** (reproduces
  SEC-206).
* Run for the regression check: `services/api/tests/security_round1.rs` (16),
  `t29_backend.rs` (5), `t28_backend.rs`, `telemetry_realtime.rs`, `tests/integration/tests/
  security_round1.rs` (5, incl. the formerly ignored SEC-015/016 tests) — results in the
  agent report `docs/agents/AGENT-11-security.md`.
* Tests the owners should add: SEC-201 (mix-with-voice upload refused/stripped), SEC-202 (staff
  observer gets nothing live), SEC-204 (`DELETE /v1/me` with an old session → 403
  `reauth_required`), SEC-205 (`ClipSaved` for an unknown id or another path is ignored),
  SEC-209 (quarantine removes the thumbnail).

## Status update 2026-12-07 (after T2.13a, `d738d1f`)

Auditor: Agent 11 (task F-48). The original findings above are unchanged. Each item below was
re-checked against the code at `d738d1f` (paths relative to the repository root) and against the
tests, which were run on this tree with PostgreSQL 16 and moto:

* `cargo test -p csl-api --test security_round1 --test security_round2 --test telemetry_realtime`:
  16 + 12 + 17 passed, 0 failed.
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: 1 passed, 0 findings
  ("findings reproduced: 0"; deleted account's socket got `Goodbye{SessionRevoked}`).

| ID | New status | Evidence (file:line) | Covering test |
|---|---|---|---|
| SEC-202 staff live view | **Fixed** (ADR-0012a) | `services/api/src/realtime.rs:361-362` (`alive: None` for everyone), `:395-397` (REST view identical for staff), `:411-421` (comment: no live staff branch), `:544-560` (`Recipient`: observers receive the same player-view messages as roster members); `matches_live` returns `null` to non-players | `tests/integration/tests/e2e_server_pipeline.rs:1084-1088` (staff observer socket receives nothing mid-round, feed only at round end, `staff_alive_seen` never set, `:478-508,546`); `telemetry_realtime::match_updates_and_feed_events_reach_rostered_players` (players: `alive` is `None` in WS and REST). **Gap:** no `csl-api` unit-level test with a staff socket; only the e2e (needs `tools/qa/e2e.sh`) covers staff. Recommend a staff-observer case in `telemetry_realtime.rs` (Agent 08/12). |
| SEC-204 step-up for `DELETE /v1/me` | **Fixed server-side**; desktop UX partial | `services/api/src/account.rs:301` (`require_recent_login`), `services/api/src/auth/mod.rs:155-163` (window `CSL_STAFF_REAUTH_WINDOW_S`, default 600 s, `403 reauth_required`); desktop maps the code to a message in `apps/desktop/src-tauri/src/auth.rs:63` (test `:668`) | `security_round2::sec_204_account_deletion_needs_a_recent_login` (old session → 403, fresh session → 200). The Settings screen has no re-sign-in flow, only an error message (Agent 07). |
| SEC-207 erasure gaps | **Partly fixed** | Highlights deleted with the account: `services/api/src/account.rs:369-375` (by `player_steam_id` or `user_id`; count in the audit row `:397`). Editor anonymised: `account.rs:427-433` (`editor` replaced by `editor_deleted: true`). **Still open by design:** telemetry events (90 d) and `matches`/`match_players`/`rounds` (no retention rule), documented in SECURITY.md and `docs/security/privacy-data-inventory.md`. **Still open (Agent 07):** `apps/desktop/src/screens/Settings.tsx:1318` keeps the old copy ("deletes your cloud account, uploaded clips and highlights"), now true for highlights, but silent about kept match records. | `security_round2::sec_207_deletion_removes_highlights_and_the_editor_from_assignments`; e2e ("0 highlight rows keep the SteamID with user_id NULL"). Roster retention: F-46 (lead/CSL). |
| SEC-208 export completeness | **Fixed** (format 2) | `services/api/src/account.rs:58-61` (`EXPORT_FORMAT_VERSION = 2`; caps 10 000 highlights, 10 000 audit, 5 000 matches), `:131-151` (`clip_states`, `audit`, `matches`, `telemetry_events_count`), `:164-260` helpers | `security_round2::sec_208_export_has_clip_state_audit_matches_and_telemetry_count`, `security_round1::sec_009_*`; e2e "GDPR: export ok". The export gives a *count* of telemetry events, not the events. |
| SEC-209 thumbnails and quarantine | **Fixed** | `services/api/src/clips.rs:518` (`MIN_THUMBNAIL_BYTES = 128`), `:556-563` (size bounds at create), `:521-537` (409 on a quarantined clip), `:587-633` (complete: HEAD type/size, ranged read, `integrity::sniff_jpeg`, discard on failure), `services/api/src/integrity.rs:199-213` (SOI + JFIF/Exif, segment length), `services/api/src/verifier.rs:366-395` (quarantine clears `has_thumbnail`, queues the thumbnail key for deletion) | `security_round2::sec_209_thumbnails_must_be_jpeg_and_go_with_quarantine`. Residual: only the first 11 bytes are checked, so a file that starts like a JPEG but is not an image is accepted; harmless (served as `image/jpeg`, SEC-014) but not content validation. Desktop must send thumbnails of at least 128 B with JFIF/Exif (Agent 07). |
| SEC-219 callback text | **Fixed** | `services/api/src/auth/routes.rs:549-551` (`\` continuation; the string is `"…start again from CSL Capture"`) | `security_round2::sec_219_callback_error_text_has_no_run_of_spaces` |
| SEC-013 `?access_token=` (round 1) | **Fixed** | `services/api/src/realtime.rs:64-70` (`query_has_token`: `access_token` or `token`), `:86-91` (400 before any auth); accepted only via `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (`:55-61`) or `Authorization: Bearer` | `telemetry_realtime::ws_hello_ping_pong_and_auth_modes` (`:865`, valid token in the query → HTTP 400). Residual: tokens put in URLs by older clients stop working; reverse-proxy logs of earlier requests are outside the repo. |
| SEC-021 socket caps (round 1) | **Partly fixed** | Upgrade rate limits `realtime.rs:93-105` (per IP before auth, per user after; defaults 120 and 30 per minute, `config.rs:205-206`); concurrent caps `realtime.rs:107-124`, `hub.rs:139-158` (`CSL_WS_MAX_PER_USER` 8, `CSL_WS_MAX_PER_IP` 64, `config.rs:203-204`), 429 with `Retry-After` 30 s (`realtime.rs:51`). **Open:** a socket outlives the 15-minute access token until the session family is revoked or expires (revalidation checks the family only, `realtime.rs:168-175`, `CSL_WS_REVALIDATE_S`); caps and the hub are per process (F-08d); the desktop does not yet back off on 429 (no handling in `apps/desktop/src-tauri/src/realtime.rs`). | `security_round2::sec_021_socket_caps_per_user_and_ip`, `sec_021_upgrades_are_rate_limited` |

Summary of the six round-2 items plus two round-1 items: **5 fixed** (SEC-202, 208, 209, 219,
013), **3 partly fixed** (SEC-204 desktop UX, SEC-207 retention and UI copy, SEC-021 token
lifetime and multi-instance). Counts for the whole report: of the Medium findings SEC-202 is now
closed; SEC-201 and SEC-203 are not re-verified here and remain open as written above.

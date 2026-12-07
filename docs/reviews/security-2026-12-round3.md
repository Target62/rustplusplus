# Security audit — round 3 (T3.1c)

Auditor: Agent 11 (Security & Anti-Cheat). Date: 2026-12-07. Code: `claude/csl-capture-multi-agent-9c4sq9`
@ `bd37e77` (includes T2.13b, T2.13c, T2.15, T2.16, T2.17, T2.18, T2.19).
Method: each round-2 fix was verified by reading the code, not the agent reports. Tests were run (see
§5), and new regression tests were added in `tests/integration/tests/security_round3.rs`.
`cargo audit` (offline DB, 2026-12-05) was run on both lockfiles. Windows-only code was reviewed
statically, because there is no Windows host here: named pipe, WASAPI, `GetDriveTypeW`, NSIS. Those
items are marked "cannot verify on Linux" where their runtime behaviour matters.
Previous rounds: `docs/reviews/security-2026-12-round1.md`, `docs/reviews/security-2026-12-round2.md`.

## Summary

| Severity | New in round 3 | IDs |
|---|---|---|
| Critical | 0 | — |
| High | 0 | — |
| Medium | 1 | SEC-301 |
| Low | 2 | SEC-302, SEC-303 |
| Info | 10 | SEC-304 … SEC-313 |

Round-2 status: of the 19 round-2 findings, **14 are fixed** and **1 is partly fixed** (SEC-207,
roster retention: a CSL decision). **3 Info items are unchanged by design** (SEC-213, 217, 218).
SEC-201 is fixed along its designed path, but SEC-301 opens a new path to the same harm. The round-1
items SEC-011, 013, 017 and 019 are fixed. SEC-021 and SEC-027 are partly fixed.

**Release blockers (proposal):**
* **SEC-301, before any tournament pilot.** It is the same harm as SEC-201: voice reaches uploads
  with default settings, unlabelled.
* **Windows hardware run of the SEC-205/206/301 checks (§6), before the pilot.** These controls
  are only type-checked here.
* SEC-302 and SEC-303 are not blockers, but they should be fixed before the first public build.
  Both are privacy and consent gaps in the desktop upload queue.

**Hard rules.**
* No code reads or writes game memory, injects, hooks, synthesises input or draws into the game.
  This is pinned by `sec3_ok_hard_rules_no_memory_access_injection_or_hooks`. The recorder opens
  no handle to the game at all (SEC-019 fixed).
* Nothing claims EAC or Facepunch approval. This is pinned by
  `sec3_ok_installer_and_bundle_never_claim_eac_or_facepunch_endorsement`, and a sweep of both UIs
  found nothing.
* No production path ships fake data: the dev fixture gates were unchanged and verified in round 2.
* No permanent secret is in the repo or the app. The only "secrets" in tracked files are the
  placeholders `xxx…` and `SecretDoNotUse…`.

## 1. Round-2 verification (code at `bd37e77`)

| ID | Verdict | Evidence (file:line) | Test |
|---|---|---|---|
| **SEC-201** voice in the Mix | **Fixed** along the designed path, verified end to end. **New gap: SEC-301** (Game-track fallback) | **Contract:** `crates/csl-contracts/src/clip.rs:70-109` (`sources`; absent means unknown and fails closed; `may_contain`, `tracks_may_contain_private_audio`), `:119-133` (a list naming `mix` reads as `None`; lists are canonicalised to at most 3 entries). **Recorder:** `crates/csl-audio/src/sources.rs` stamps every AAC frame. `crates/csl-audio/src/engine.rs:46-59,457-493`: the Mix is stamped with the union of the last 8 blocks; if the encoder delay is longer, it is stamped with everything mixed since start. `crates/csl-capture/src/mux/handler.rs:27-62` writes the `hdlr` names (`Mix (Game + Voice)`; a bare `Mix` is unknown; any other name is unidentified). **Desktop gate (fail closed):** `apps/desktop/src-tauri/src/uploads.rs:365-417`. The gate decides from the file (`probe_audio_tracks`, `crates/csl-capture/src/mux/remux.rs:94-103`), removes every track that may carry voice, refuses if a kept track still may, and refuses rather than upload silence (`:401-409`). It never falls back to the original file. The uploaded metadata is rebuilt from the file layout (`:327-352`). The only enqueue path is `:640-648`. **Server:** `services/api/src/clips.rs:221-227` (warn log), `services/api/src/admin.rs:95-99` (`contains_private_audio` derived at read time from stored metadata, so older clips fail closed too). **Admin:** `QueuePage.tsx:384,446`, `ClipDetailPage.tsx:169`. | `security_round2::sec2_201_*`, `security_round3::sec3_ok_201_source_lists_fail_closed`; csl-capture `mux::tests::remux_fails_closed_on_voice_in_mix_legacy_and_unidentified_tracks`; csl-audio `mix_frames_are_stamped_with_the_sources_mixed_into_them`; desktop `sec_201_voice_in_the_mix_is_never_uploaded_without_opt_in` (reported by T2.13c; the desktop crate is not built here); `t217_backend` (sources round trip and flag) |
| SEC-202 staff live view | **Fixed** (re-confirmed) | `services/api/src/realtime.rs` (ADR-0012a, unchanged since F-48) | `telemetry_realtime::staff_observers_get_no_kill_feed_or_alive_mid_round_and_everything_at_round_end` (F-49). This closes the round-2 gap "no in-crate staff test". |
| SEC-203 desktop lockfile / CI | **Fixed** | `apps/desktop/src-tauri/Cargo.lock` (rusqlite 0.43, time ≥ 0.3.47); `.github/workflows/ci.yml:433-480`: the `security` job is blocking, audits both locks, runs `cargo deny` on the desktop with `.github/deny-desktop.toml` (no ignores) and runs `pnpm audit --prod`; `.cargo/audit.toml` ignore rationale corrected | `cargo audit --no-fetch`: desktop lock **0 vulnerabilities**, 4 allowed unmaintained warnings (zbus/zvariant are Linux-only; chrono is in the lock only); root lock 0 vulnerabilities |
| SEC-204 step-up for `DELETE /v1/me` | **Fixed** (server and desktop). Residual: SEC-312 | `services/api/src/account.rs:302`, `auth/mod.rs:157-163`; desktop `apps/desktop/src/screens/Settings.tsx:1276-1312` (re-login, retried only if `getMe().steam_id` is unchanged, otherwise "Nothing was deleted") | `security_round2::sec_204_*` |
| **SEC-205** pipe peer | **Fixed** (static). Runtime **cannot be verified on Linux** | **Recorder:** DACL `D:P(A;;GRGW;;;<SID>)` (`crates/csl-capture/src/win/pipe.rs:131-136`); remote clients rejected, first instance only, 1 instance (`:236-249`); after each connect, `peer_facts` (`:184-208`) checks the client PID, the session, and that the client process was created no later than the recorder (PID reuse); the decision is in `crates/csl-capture/src/peer.rs:50-66`; refusals disconnect the client, 3 refusals end the session (`:258-279`); `--parent-pid` (`bin/csl-recorder.rs:81-86,195-197`). **Desktop:** session id is 32 chars from `getrandom` with rejection sampling (`apps/desktop/src-tauri/src/recorder/launcher.rs:148-166`); passes `--parent-pid` (`:199`); `GetNamedPipeServerProcessId == child.id()` before any frame is read (`:271-283`, FFI `:316-335` with SAFETY); `Hello.pid == child.id()` (`recorder/supervisor.rs:398-405`); the client opens with tokio's default `SECURITY_IDENTIFICATION`. **ClipSaved is untrusted:** `core.rs:159-180` (regular `.mp4`, not a symlink, canonical parent equals the canonical clips folder, equals the requested file; checked at `:932`); `delete_file` is confined to clips folders (`:183-190,584`). | `peer::tests::only_the_supervisor_in_our_session_is_accepted` (passes on Linux); desktop `sec_205_verify_saved_path` (T2.13c). Remaining risk: a same-user process can still DoS the recorder (3 refusals) or tamper with the desktop itself. That is outside the boundary, and is accepted. |
| **SEC-206** / SEC-011 path confinement | **Fixed**. The `GetDriveTypeW` / UNC-canonical branches **cannot be verified on Linux** | Lexical rules `crates/csl-contracts/src/paths.rs:88-200`. Recorder `crates/csl-capture/src/engine/output.rs:62-146`: lexical check, then local drive (before touching the path), then the lexical prefix of `--clips-root`, then no symlink or junction below the root, then no existing target, then the canonical parent is local and under the canonical root. `.part` is opened `create_new` and renamed without replacing (`win/fs.rs:34-40`). Desktop `settings_store.rs:64-98` refuses UNC/device/relative paths, a whole drive, the profile folder itself, and non-local drives on Windows; it passes `--clips-root` (`launcher.rs:207`) and restarts the recorder when the folder changes. | `security_round2::sec2_206_*` (now passing, un-ignored); `security_round3::sec3_ok_206_windows_clip_paths_stay_local_and_plain`; csl-capture `engine::output::tests::*`, `recorder_stdio::clips_root_confines_save_clip` |
| SEC-207 erasure | **Partly fixed**. The desktop copy is fixed; retention of match rosters and results is still a CSL decision (F-46) | `apps/desktop/src/screens/Settings.tsx:1386-1391` ("Kept after deletion": telemetry 90 d, rosters/results) | `security_round2::sec_207_*` |
| SEC-208 export | **Fixed** (unchanged since F-48) | `services/api/src/account.rs` export format 2 | `security_round2::sec_208_*` |
| SEC-209 thumbnails / quarantine | **Fixed** (unchanged). The desktop now pre-checks 128 B..512 KiB and JFIF/Exif (`uploads.rs:435-462`) | — | `security_round2::sec_209_*` |
| SEC-210 asset scope | **Fixed**. Info residual: a broad clips folder (for example `Documents`) is still readable to WebView media | `tauri.conf.json` `assetProtocol.scope.allow = []`; `apps/desktop/src-tauri/src/lib.rs:211-230` (forbids the old folder and allows the new one; going back to an old folder needs a restart) | — |
| **SEC-211** server-supplied URLs | **Fixed**. Residuals: SEC-304 | **Desktop** (`apps/desktop/src-tauri/src/url_policy.rs`): `verification_url` must be https and on the API origin (`:48-58`; checked at `auth.rs:285` before the UI or opener sees it); thumbnail PUT must be https, with no userinfo, to the API host, `*.r2.cloudflarestorage.com` or build-time `CSL_UPLOAD_HOSTS` (`:87-98`); the client does not follow redirects (`auth.rs:106-114`). The desktop's `http` loopback branch needs an `http` API base, and release builds accept only an `https://` base (`lib.rs:53-65`, with `CSL_API_URL` read only under `debug_assertions`). **Uploader** (`crates/csl-uploader/src/url_policy.rs`): every presigned part URL is checked before any byte is sent (`worker.rs:1195-1198`); `redirect::Policy::none()` (`worker.rs:165`, `backend.rs:110`); `allow_loopback_http` and its field exist only under `cfg(any(test, feature = "dev-loopback"))` (`:42,72,79,94,124`). **`dev-loopback` in release:** the only manifest that enables it is csl-uploader's own `[dev-dependencies]` (`crates/csl-uploader/Cargo.toml:32`). Resolver 3 (root) and edition 2024 (desktop, its own workspace) do not unify dev-dependency features into normal builds, so no release artefact can carry it. | uploader `url_policy::tests::*`, `e2e_f50` (refused before any PUT); desktop `sec_211_*`; `security_round3::sec3_ok_211_dev_loopback_is_never_a_normal_dependency_feature` |
| SEC-212 unknown tracks | **Fixed** | `crates/csl-capture/src/mux/remux.rs:536-560` (unidentified audio is dropped unless the caller opts in; anything that may carry a dropped role is dropped); the desktop decides from the file | `mux::tests::remux_fails_closed_on_voice_in_mix_legacy_and_unidentified_tracks` |
| SEC-213 admin token custody | **Unchanged** (Info; trade-off, no ADR yet) | `apps/admin/src/api/session.ts:10-22` (refresh token in `sessionStorage`) | — |
| SEC-214 third-party trace logs | **Fixed** | `apps/desktop/src-tauri/src/logging.rs:21-37,61-62` (a second global `Targets` filter caps hyper, h2, reqwest, tungstenite and rustls at `info`) | desktop `sec_214_third_party_stacks_never_log_below_info` |
| SEC-215 brand-art copy | **Fixed in both apps**. Residual: SEC-310 | `apps/desktop/vite.config.ts:46-93`, `apps/admin/vite.config.ts:37-86`: lstat (no symlink), realpath inside `assets/brand/csl`, ≤ 400 KB, RIFF/WEBP magic, and the checked bytes are the bytes written | desktop `brandAssets.node.test.ts`, admin `brandCopy.test.ts` |
| SEC-216 updater | **Fixed** (inert plus a CI guard) | `tauri-plugin-updater` is not linked; `.github/scripts/check-updater-config.sh` runs in CI (`ci.yml:498`) | the script output here is "updater config OK (plugin not linked: inert; endpoints https)" |
| SEC-217 crash reports | **Unchanged** (Info). Local only; no upload path exists; path user-name scrub not done | `crates/csl-capture/src/crash.rs`, `win/crash.rs:177` | — |
| SEC-218 own-highlight residual | **Unchanged** (Info; accepted by ADR-0012, CSL to confirm) | — | — |
| SEC-219 callback text | **Fixed** (unchanged) | — | `security_round2::sec_219_*` |
| **SEC-019** game-process handles | **Fixed** | Process-loopback target exit is detected from Toolhelp snapshots (`crates/csl-audio/src/win/capture.rs:263`, `TargetWatch`). Window lookup uses one Toolhelp snapshot (`crates/csl-capture/src/win/window.rs`). The only `OpenProcess` left is `PROCESS_QUERY_LIMITED_INFORMATION` on the recorder's pipe client, which is the desktop (`win/pipe.rs:196`). | `security_round3::sec3_ok_hard_rules_*` (`OpenProcess` only in `win/pipe.rs`) |
| SEC-011 (round 1) | **Fixed** (same as SEC-206) | see SEC-206 | see SEC-206 |
| SEC-013 (round 1) | **Fixed** (unchanged) | — | `telemetry_realtime::ws_hello_ping_pong_and_auth_modes` |
| SEC-017 (round 1) uploader URLs | **Fixed** | see SEC-211. `ReqwestBackend::new` still accepts an `http` base, but the desktop passes only its https base in release. | — |
| SEC-021 (round 1) sockets | **Partly fixed**. The token-lifetime gap is closed: each socket now closes with `Goodbye{token_expired}` when its access token expires (`services/api/src/realtime.rs:223-253`, F-45). The desktop backs off on 429 using `Retry-After` clamped to 1..300 s (`apps/desktop/src-tauri/src/realtime.rs:94-110,289-291`). **Open:** caps and the hub are per process (F-08d). | `t215_backend::socket_closes_with_token_expired_when_its_access_token_expires`; `security_round2::sec_021_*` |
| SEC-027 (round 1) activation params | **Partly fixed**. Residual: SEC-309 | `crates/csl-audio/src/win/capture.rs:595-663` (`params`/`prop` live until completion, except on the timeout path) | — |
| SEC-005, SEC-029 (round 1) | **Not changed** in this round (partly fixed as in round 2) | — | — |

## 2. New findings

| ID | Sev | Owner | Location | Description | Scenario | Fix |
|---|---|---|---|---|---|---|
| **SEC-301** | **Medium — release blocker (pilot)** | Agent 03 (csl-audio), Agent 02 (handler names), Agent 07 (UI) | `crates/csl-audio/src/win/mod.rs:33-36` (Game target `fallback_to_system: true`); `crates/csl-audio/src/win/capture.rs:248-279` (fallback), `:529-547` (`open_system_loopback`: the default **render endpoint**), `:637-641` (**every** `ActivateAudioInterfaceAsync` error is mapped to `Unsupported`), `:273` (the switch is sticky until the recorder restarts); stamping by role: `engine.rs` (a separate track is stamped `SourceSet::only(role)`); `crates/csl-capture/src/mux/handler.rs:47` (`Game` always parses as `[game]`) | When process loopback is not available, Game audio is captured with **system loopback**. That is everything playing on the default output device: Discord voice, browser and media audio. ARCHITECTURE §5 documents this ("Discord then mixes in"). The fallback happens on Windows < 19041, and also on any activation failure on a supported build, because all errors are classified as "unsupported". The frames are still stamped **Game only**, so the file says `Game` / `Mix (Game)`. Every SEC-201 control then passes it: the desktop gate (`layout_may_contain_voice` is false), the server flag (`contains_private_audio` false) and the admin badge. This happens with **default settings**: voice capture off, "Upload voice tracks" off. | A player on an unsupported build, or after one transient activation error, records a match while teammates talk on Discord. Auto-upload sends the Game and Mix tracks with their voices, staff see no voice badge, and publish. This is the SEC-004/SEC-201 GDPR exposure, contrary to ADR-0013, and nothing in the UI says so. | (1) Classify only `E_NOTIMPL`, `REGDB_E_CLASSNOTREG` and the build check as `Unsupported`; any other error is a transient `Failed`, retried with backoff and not sticky. (2) When Game runs on system loopback, stamp its frames as `{Game, Voice}`, which the contract already expresses (`sources: ["game","voice"]`). Write a distinct handler name (for example `Game (system loopback)`, parsed as `[game, voice]`) so the file self-describes. The existing gate then strips Game and Mix, and refuses ("no audio left") unless the user opted in. (3) Better: make the fallback opt-in (setting off by default, with UI text "captures every app's sound, including voice chat"), and show a status warning while it is active. (4) A test in csl-audio with a fake source that reports "system loopback" asserts the stamp. Add Windows checklist step 31 (§6). Update `docs/security/privacy-data-inventory.md` row 13 (Agent 11, next round). |
| **SEC-302** | Low | Agent 07 (desktop), Agent 06 (uploader) | `apps/desktop/src-tauri/src/auth.rs:388-398` (`sign_out`), `:422-427` (`delete_account`), `:404-410` (`session_revoked`): none of them touch the upload queue. `crates/csl-uploader/src/worker.rs:185-197` (restart re-queues auth failures), `:385-418` (`auth_restored` re-queues auth failures with no account check); `UploadItem` has no owner | The upload queue is not bound to an account. Items queued, paused or failed while account A was signed in resume after A signs out or **deletes the account**, as soon as anyone signs in: at the next app start (auth failures are re-queued once), on a manual retry, or through `auth_restored()` once the desktop wires it. They are then registered and uploaded into **account B**. Deletion is meant to stop all further processing, but local intent to upload survives it. `auth_restored` itself cannot loop: it re-queues once per failure episode, there are no timers, and the guard resets only after bytes were sent (`:808-812`). The desktop does not call it yet. | On a shared or LAN-centre PC, a player signs out or deletes their account with uploads pending. The next player signs in, and the first player's clips upload into the second player's library and the staff queue. Verified highlights are not affected (ADR-0014 binds them to the caller's SteamID), but personal clips change hands. | Store the owner (`user_id` or SteamID) on `UploadItem` (additive), or keep one queue per account. On `sign_out`, `delete_account` and `session_revoked`: pause or cancel every item and delete the staging copies. After a sign-in, resume or re-queue (including `auth_restored()`) only the items of the account that is now signed in; hold the others with a "belongs to another account" detail. Test: queue as A, sign out, sign in as B; nothing is uploaded. |
| **SEC-303** | Low | Agent 07 (desktop) | `apps/desktop/src-tauri/src/uploads.rs:553-558` (`apply_settings`: only limits), `:607-621` (an existing entry is resumed or retried without `prepare_for_upload`); `crates/csl-uploader/src/worker.rs:185-197` (retryable failures re-queued at start) | Consent to "Upload voice tracks" is evaluated once, at enqueue. If the user turns it **off** while an upload prepared with it on is queued, paused, waiting for capacity or failed-retryable, that item still uploads the **original file with voice**: on resume, retry, auto-retry or the next start. Withdrawing consent does not reach uploads that have not happened yet. | A player opts in, queues a clip and changes their mind before it uploads, for example during a daily-cap wait. The clip with teammates' voices still uploads. | In `apply_settings`, when `upload_voice_tracks` changes from true to false, cancel every entry that has not completed and whose `clip.audio_tracks` may contain private audio (`tracks_may_contain_private_audio`). Re-enqueue it through `prepare_for_upload`, or mark it "needs your OK again". Test: enqueue with voice on, pause, set off, resume; no part is sent. |
| SEC-304 | Info | Agent 07, Agent 06 | `apps/desktop/src-tauri/src/uploads.rs:494` (`UploaderConfig::default()`); `crates/csl-uploader/src/url_policy.rs:112`, `apps/desktop/src-tauri/src/url_policy.rs:73` (R2 wildcard) | SEC-211 residuals. (a) The desktop does not wire the uploader's `UrlPolicy`, so part URLs are limited to `*.r2.cloudflarestorage.com` while thumbnails also allow the API host and `CSL_UPLOAD_HOSTS`. This fails closed (a custom R2 domain breaks uploads), but the two policies diverge. `auth_restored()` is not called after sign-in (F-50 wiring). (b) `*.r2.cloudflarestorage.com` accepts **any** Cloudflare account, so a compromised API could steer parts to an attacker's bucket. That threat already implies clip access, which is why this is Info. (c) Nothing stops a deliberate `cargo build --release --features csl-uploader/dev-loopback`; the new test pins the manifests only. | — | Build the desktop policy with `UrlPolicy::for_api(base, parse_host_list(option_env!("CSL_UPLOAD_HOSTS")))` and share one implementation with `url_policy.rs`. Pin the R2 account id at build time (`CSL_R2_ACCOUNT_HOST`) instead of the wildcard. Add `#[cfg(all(feature = "dev-loopback", not(debug_assertions)))] compile_error!` in csl-uploader (test builds stay in the debug profile). Call `auth_restored()` only after SEC-302 is fixed. |
| SEC-305 | Info | Agent 08 | `services/api/src/admin.rs:95-99`, `clips.rs:221-227` | `contains_private_audio` comes from client-declared metadata. A modified client can declare `sources:["game"]` for a Mix that carries voice. The flag guides staff; it is not a control. | A modified desktop hides the badge. | During SHA-256 verification (`verifier.rs`, which already streams the object), or with a ranged read of `moov` (it is at the front), parse the `hdlr` names (the csl-capture `handler` rules) and set the flag from the file. Show "declared vs found" to staff. |
| SEC-306 | Info | Agent 09 | `apps/admin/src/lib/audio.ts:18-22` | `mayContainVoice` ignores `sources` on non-Mix tracks: a Game track with `sources: ["game","voice"]` (the SEC-301 fix) gets no per-track badge. The item-level server flag is correct. | After the SEC-301 fix, the detail table shows "Game" with no voice warning. | Mirror `AudioTrackInfo::may_contain`: if `sources` is present, use it, and keep a private role always private (see SEC-313); if absent, use the own role (Mix: everything). |
| SEC-307 | Info | Agent 08, lead (ADR-0012a scope) | `services/api/src/highlights.rs:116-126,322-345` (`received`, `pending` per server, live) | `GET /v1/admin/stats/telemetry` (admin only) returns per-server counters in real time. Polling `received` and `pending` shows mid-round that an event, or a highlight-worthy kill, has just happened on a given server. It is a weak signal: no players or teams, admins only. ADR-0012a treats staff as a leak path, though. | A compromised admin token polls every second during a match. | Keep the endpoint admin-only. Either report per-server counters without `pending` and with `received` rounded or delayed (for example a snapshot ≥ 60 s old), or only totals. Note it in ADR-0012a. |
| SEC-308 | Info | Agent 08 | `services/api/src/hub.rs:174-207,250-252`; `lib.rs:85-103` | After `shutdown_all()` the hub still accepts new subscriptions. A socket upgraded in the gap until axum stops accepting stays open until its token expires (≤ 15 min) and holds up the graceful drain. This affects availability only. | Rolling deploy with steady reconnects. | Add a `closing` flag to the hub: `subscribe_*` returns an already-revoked subscription, and the upgrade answers 503 with `Retry-After` once shutdown has started. |
| SEC-309 | Info | Agent 03 | `crates/csl-audio/src/win/capture.rs:627-663` | SEC-027 residual: if activation times out (`:650`), the function returns and drops `params`/`prop` while the asynchronous operation may still be pending and may still read the blob. | Rare: a hung audio service, then a use-after-free on the stack in the audio engine's thread. | Move `params` and `prop` into an `Arc` held by the completion handler, or `Box::leak` them on the timeout path (a bounded, rare leak). |
| SEC-310 | Info | Agents 07, 09 | `apps/desktop/vite.config.ts:91`, `apps/admin/vite.config.ts:82` | The destination `public/brand/<name>` is written with `writeFileSync`, which follows a symlink already present at the destination. The folder is git-ignored, so the build machine itself would have to be prepared. | — | `rmSync(dest, { force: true })` before writing, or `lstat` the destination and refuse a link. |
| SEC-311 | Info | Lead / project owner | `apps/desktop/src-tauri/tauri.conf.json` `bundle.publisher/shortDescription/longDescription/copyright`, `windows/installer-hooks.nsh:14-18` | "Official CSL partner" now appears in the installer and in Apps & features (ADR-0015 amendment 2, approved by the owner). This is not an EAC/Facepunch claim; the non-affiliation line is present and pinned by a test. The partner claim rests on the owner's statement. | Public release before a written CSL agreement exists: a misrepresentation risk. | Add "written CSL partner confirmation on file" to `docs/release/release-checklist.md` (Agent 13). Keep the Facepunch/EAC non-affiliation line, which the test enforces. |
| SEC-312 | Info | Agent 07 | T2.13c outstanding issue 3; `apps/desktop/src/screens/Settings.tsx:1276-1312` | After the SEC-204 re-login, the old refresh-token family is dropped locally but not revoked on the server; it stays valid until it expires (60 d). The token is no longer stored anywhere, so the exposure is low. | — | Before replacing the session, `POST /v1/auth/logout` with the old tokens, or have the backend revoke the user's other desktop families on a re-login made for deletion. |
| SEC-313 | Info | Agent 01 | `crates/csl-contracts/src/clip.rs:90-95` | `may_contain` trusts a `sources` list that omits the track's own private role (`role: voice, sources: ["game"]`), so that track counts as non-private. The recorder never writes such a list, and the desktop decides from the file. Server and admin views disagree for such input. | Buggy or modified client metadata. | `None => …` is unchanged; for `Some(list)`, also return true when `self.role == source`. Un-ignore `security_round3::sec3_313_*`. |

Residual notes (no ID): `remux_audio` keeps non-`soun` tracks (for example text or metadata
tracks), and the "no voice" path uploads the file unchanged. The recorder writes only `vide` and
`soun`, and since SEC-205 the library holds only files the desktop requested. Hardening for later:
drop every track that is neither `vide` nor `soun` from uploads.

## 3. New surfaces in this round (scope item 2)

* **`GET /v1/admin/stats/telemetry`** (`services/api/src/admin.rs:884-896`, route `app.rs:119`):
  `RequireAdmin`. The response is counters and server ids only: no secrets, no SteamIDs, no event
  payloads. It returns 404 without an engine. Counters are process-local. See SEC-307 for the live
  per-server side channel.
* **`sha256_verification` filter** (`admin.rs:237-247`): the value is parsed through the contract
  enum (`wire::from_wire`), `unknown` is refused, the column is compared with a bound parameter
  (`push_bind`), and a bad value returns 400 with `field`. There is no injection path, and it uses
  the same editor guard as the queue. Quarantined clips stay excluded (`quarantined_at IS NULL`).
* **Account deletion, bounded inline (m-8)** (`account.rs:298-430`): step-up and the per-user limit
  come first. Sessions are revoked and multipart uploads aborted before the transaction. Rows,
  object keys (clip, `approved/`, thumbnail) and the audit anonymisation are committed in **one
  transaction**. Object deletes then run inline under `account_delete_inline_budget` (10 s), and a
  queue row is removed only **after** its object is gone. A cancelled inline pass therefore loses
  nothing; maintenance retries it. The audit row has no IP. Verified OK.
* **Shutdown goodbyes (m-5)** (`hub.rs:250-252`, `realtime.rs:239-243`, `lib.rs:92-99`):
  `Goodbye{server_shutdown}` with close code 1001, not a policy close. The desktop reconnects with
  jittered backoff and does not invalidate the token (T2.13c). No token or session state is
  disclosed. See SEC-308 for the late-socket gap.
* **Auth re-queue (`auth_restored`)** (`csl-uploader/src/worker.rs:375-418`): **no loop**. It
  re-queues once per failure episode, the guard resets only after bytes were sent or after a
  non-auth error, there are no timers, and it is only called on sign-in (the desktop does not call
  it yet, SEC-304). Restart re-queue is once per restart. **Leak: yes**, across accounts, because
  the queue has no owner: SEC-302. The persisted-text match (`error.rs:225-229`) is pinned against
  the real `Display`.
* **NSIS hooks and partner wording**
  (`apps/desktop/src-tauri/windows/installer-hooks.nsh`, `tauri.conf.json` bundle fields):
  "Official CSL partner" appears as approved by the owner. Every Facepunch/EAC mention is
  "not affiliated with or endorsed by". No approval wording appears. The WER `LocalDumps` hook
  (per-machine only, `DumpType 1`) is unchanged from round 2. A sweep of both UIs and the release
  docs for "EAC", "Easy Anti-Cheat", "Facepunch", "approved", "certified", "endorsed" and
  "ban-safe" found only non-affiliation lines and the release checklist's "do not claim" items.
  Pinned by `sec3_ok_installer_and_bundle_never_claim_eac_or_facepunch_endorsement`. SEC-311 is
  about the partner claim only.
* **Brand-art copy hardening** (both vite configs): verified as SEC-215 above; see SEC-310.

## 4. Supply chain

| Check | Result |
|---|---|
| `cargo audit --no-fetch` root `Cargo.lock` (380 crates, local DB of 2026-12-05, 1617 advisories) | 0 vulnerabilities (2 documented ignores, `.cargo/audit.toml`) |
| `cargo audit --no-fetch` `apps/desktop/src-tauri/Cargo.lock` (568 crates) | **0 vulnerabilities**, 4 allowed unmaintained warnings (chrono is in the lock only; zbus_names, zvariant and zvariant_derive are Linux-only) |
| CI `security` job | blocking; both locks; desktop `cargo deny` without ignores; `pnpm audit --prod` for both apps |

`pnpm audit` and `cargo deny` were not re-run here. They need the network or a fetched DB; T2.13c
reported both clean, and CI runs both.

## 5. Tests

* New: `tests/integration/tests/security_round3.rs`. It uses only `csl-contracts` and
  `serde_json`, plus read-only scans of repository files. Five pins pass:
  * hard-rule API scan;
  * installer and bundle wording;
  * `dev-loopback` manifest scan;
  * Windows path rules;
  * SEC-201 source-list rules.

  `sec3_313_*` is `#[ignore]` and **fails today** (`-- --ignored`: 1 failed), reproducing SEC-313.
* Run in this round, all passing with PostgreSQL 16 at `csl_test` (`CSL_REQUIRE_S3` unset):
  * `cargo test -p csl-api`: `security_round1` 16, `security_round2` 12, `telemetry_realtime` 18,
    `t215_backend` 12, `t217_backend` 4;
  * `cargo test -p csl-integration-tests`: `security_round1` 5, `security_round2` 8,
    `security_round3` 5 (+1 ignored);
  * `csl-capture`: `peer::tests` 1, `mux::tests::remux_fails_closed_*` 1;
  * `csl-uploader`: `url_policy` unit tests 5, `e2e_f50` 7.
* SEC-301, SEC-302 and SEC-303 are not reproduced in this package: csl-audio needs a WASAPI host,
  and csl-uploader and the desktop crate are not dependencies of the integration package, whose
  manifest is the QA agent's. The tests to add are listed in each fix column.
* Results are in the agent report `docs/agents/AGENT-11-security.md` (2026-12-07, T3.1c).

## 6. Windows hardware checklist (additions; continue Agent 02's numbering)

28. **SEC-205 (desktop side):** rename `csl-recorder.exe` to a stub that creates the pipe under
    the real name but is a different process (or start a squatter first). The desktop must log
    "the recorder pipe is served by process …" and must not send `Hello`.
29. **SEC-206:** set the clips folder to a mapped network drive (`net use Z: \\host\share`). The
    desktop must refuse it, and `csl-recorder --clips-root Z:\x` must exit with code 2. Capture
    traffic with Wireshark: there must be **no SMB connection** to the host.
30. **SEC-206:** create a junction `C:\clips\sub` → `\\host\share`, then `SaveClip` into
    `C:\clips\sub\x.mp4`. It must be refused (`a folder on the output path is a link`), with no
    SMB traffic.
31. **SEC-301:** force the Game fallback (unregister the process-loopback path, or test on a
    pre-19041 VM). Play Discord audio. The saved clip's Game and Mix tracks must be labelled as
    possibly containing voice, and with "Upload voice tracks" off the upload must be refused.
    **This fails today.**
32. **Hard rule:** while recording with EAC enabled, `handle.exe -p csl-recorder.exe` shows **no**
    handle to `RustClient.exe` (SEC-019), and the game runs without any warning, kick or ban.
    This does not mean EAC approval; written confirmation from CSL/Facepunch is still an external
    dependency.

## 2026-12-07 status update (T2.27)

Auditor: Agent 11. Code: `claude/csl-capture-multi-agent-9c4sq9` @ `fc382d4` (includes T2.20,
T2.23, the lead's integration `868c4f4` and T2.25). Method as above: every verdict comes from
reading the code at that commit, not from the agent reports, and the tests named below were run
here (see "Tests"). Windows-only code was type-checked, not run.

### Verdicts

| ID | Verdict | Evidence (file:line at `fc382d4`) | Tests (run here) |
|---|---|---|---|
| **SEC-301** recorder and audio | **Fixed.** The fallback is opt-in, off by default, and labelled as voice when on. Runtime on Windows is **not verified** (checklist 31/33-35) | **Classification:** `crates/csl-audio/src/route.rs:61-64` (`E_NOTIMPL`, `REGDB_E_CLASSNOTREG`), `:79-84` (only those two are `Unsupported`, every other HRESULT is `Failed`); `win/mod.rs:77-81` pins both constants to the `windows` crate at compile time; `win/capture.rs:346-354` applies it to the synchronous error and to the activation result (`:734`, `:754`). **Not sticky:** `route.rs:124-129` (a transient failure never changes the route), `win/capture.rs:249-275` (retry with `Backoff`, 250 ms to 5 s, reset on success `:223`). **Opt-in:** `crates/csl-contracts/src/settings.rs:137-145` (`allow_system_loopback_fallback`, `#[serde(default)]`), `:159` (default `false`); `route.rs:89-91` (Game only, and only when opted in); `win/mod.rs:35` (the round-3 hard-coded `fallback_to_system: true` is gone); fallback off gives `SourceRoute::Unavailable`, which opens nothing (`win/capture.rs:310-314`). **Labels:** `route.rs:39-49` (`SYSTEM_LOOPBACK_SOURCES = {Game, Voice}`); the route is sent before the first packet of that route (`win/capture.rs:209-216`) and applied in `engine.rs:961-965` → `set_route` `:463-473` (the wide label stays on until the buffered samples are out); every track keeps an 8-block source history (`engine.rs:300-308`); `crates/csl-capture/src/mux/mod.rs:582-590` (`track_sources`: union of AU stamps plus own role), `:754` (handler name from it); `mux/handler.rs:22,52-53` (`Game (system loopback)` written), `:69` (parsed back as `[game, voice]`). **Gate:** the desktop gate is unchanged and decides from the file (`apps/desktop/src-tauri/src/uploads.rs:455-499`): Game and Mix both may carry voice, so both are stripped, no audio is left, and the upload is refused (`:483-497`). **Status:** `crates/csl-contracts/src/recorder.rs:124-141` (`GameAudioMode`, `#[serde(other)] Unknown`), `:174`; `crates/csl-capture/src/engine/mod.rs:293-300` pushes a status when the mode changes | csl-audio `route::tests` 5 (incl. `only_not_implemented_and_class_not_registered_are_unsupported`, `transient_failures_are_not_sticky_and_unsupported_falls_back_only_when_allowed`), `engine::tests::system_loopback_frames_are_stamped_as_voice_and_not_sticky`, `threaded_engine_labels_a_system_loopback_source_and_reports_the_mode`; csl-capture `mux::tests::system_loopback_game_track_is_labelled_and_stripped_like_voice`, `engine::tests::system_loopback_game_audio_is_reported_labelled_and_stripped`, `mux::handler::tests::names_round_trip_and_unknown_names_are_rejected`; csl-contracts `system_loopback_fallback_is_opt_in`, `game_audio_mode_wire_and_compat`; new `security_round3::sec3_301_*` (3 pins) |
| **SEC-301** desktop UI | **Open, in progress (T2.24, Agent 07).** Only the TS contract mirrors exist (`apps/desktop/src/lib/contracts.ts:179-186,403`, `src/test/contractSchemas.ts:188-189,233`). There is no Settings toggle and no warning while `game_audio_mode` is `system_loopback`/`unknown`, and no notice for `unavailable`. **Privacy impact today: none**, because the fallback cannot be switched on from the app, so it stays off. The toggle must not ship without the warning | `rg allow_system_loopback_fallback apps/desktop/src` finds only the two mirror files | `security_round3::sec3_301_desktop_shows_the_fallback_toggle_and_warning` (`#[ignore]`, **fails today**) |
| **SEC-302** upload queue bound to the account | **Fixed** (desktop; csl-uploader unchanged). Info residuals: SEC-315 | **Owner record:** `uploads.rs:145-159` (`UploadLocal {owner, held, voice_opt_in}`), written before the item can start (`:1132-1141`). **Session end:** `core.rs:450-467` (`on_signed_in(false)` → `session_ended(true)` for sign-out, revocation, expiry and deletion), `uploads.rs:814-832` (clears the confirmed account, holds every item that would run on its own, including retryable failures (`runs_on_its_own`, `:170-178`), deletes staging copies); `delete_account` cancels the deleted account's items (`core.rs:899-905`, `uploads.rs:836-846`). **Sign-in:** `core.rs:818` (`sign_in_started` clears the stored account), `:835-844` (hold, then `GET /v1/me`, then `account_confirmed`); `uploads.rs:853-900` (only the confirmed account's held items resume; others are held; `auth_restored()` only on a newly confirmed generation, after the holds, `:890-896`). Paused items are skipped by `auth_restored` (`crates/csl-uploader/src/worker.rs:394-400`) and `pause` turns a failed item into `Paused` (`worker.rs:305-312`), so no other account's auth failure can be re-queued. **Token gate:** `auth.rs:615-640` (no token unless the session generation is confirmed, `:629`). **Start-up:** `uploads.rs:313-324` (foreign or unknown owners load as paused + held). **Manual resume/retry:** `uploads.rs:1073-1077` (another owner → `validation_failed`), UI reason `other_account` (`:1277-1284`; `src/lib/uploadIssue.ts:138`) | desktop `sec_302_queue_as_a_sign_out_sign_in_as_b_nothing_uploads`, `sec_302_startup_holds_uploads_of_anyone_but_the_confirmed_account` (**run here: pass**); new pin `sec3_302_303_312_desktop_controls_and_tests_stay_in_place` |
| **SEC-303** withdrawn voice consent | **Fixed.** Info residual: an upload already sending its last part can still complete before the pause takes effect; after that, withdrawing consent means deleting the clip | `uploads.rs:724-737` (`upload_voice_tracks` true → false spawns `voice_consent_withdrawn`), `:742-766` (runnable items of the signed-in account are re-prepared; others are paused, held and their staging copies deleted), `:927-946` (`voice_needs_reprepare`: prepared with voice, or stored tracks may carry voice), `:968-991` (`reprepare`: pause, wait for the run to stop, cancel (aborts the multipart session), re-run the SEC-201 gate through `enqueue_new`); paused/failed items are re-prepared on Resume/Retry (`:1088-1090`); start-up holds items prepared with voice while it is off (`:318`) | desktop `sec_303_turning_voice_off_reaches_queued_uploads` (**run here: pass**) |
| **SEC-304** desktop part | **(a) Fixed:** the uploader is built with the desktop's allow-list (`uploads.rs:662-665` → `url_policy.rs:115-123`, `UrlPolicy::for_api(api_base, parse_host_list(CSL_UPLOAD_HOSTS))`); `auth_restored()` is called only after SEC-302's account confirmation (see SEC-302). **(c) Mitigated:** the desktop's `dev-loopback` feature is a compile error without `debug_assertions` (`apps/desktop/src-tauri/src/lib.rs:10-13`), and its only `allow_loopback_http` call is behind that feature (`url_policy.rs:118-121`); `sec3_ok_211` was updated for this in `938e1b2`. csl-uploader itself has no such guard, but in a release build nothing calls `allow_loopback_http`. **(b) Open:** see below. Info: two implementations of the same host rules remain (`apps/desktop/src-tauri/src/url_policy.rs:76-91` for thumbnails, `crates/csl-uploader/src/url_policy.rs:107-120` for parts) | desktop `sec_211_uploader_policy_uses_the_same_allow_list`, `sec_211_uploader_policy_refuses_http_without_the_dev_feature` (**run here: pass**); `security_round3::sec3_ok_211_*` |
| **SEC-306** admin per-track badge | **Fixed** (lead `868c4f4`) | `apps/admin/src/lib/audio.ts:20-24` (a private role is always private; otherwise `sources` decide for every role; a Mix without `sources` fails closed) | admin `src/lib/__tests__/audio.test.ts:38` (`game` + `["game","voice"]` → badge; not run here); new pin `sec3_306_admin_badge_mirrors_the_contract` |
| **SEC-309** activation params lifetime | **Fixed** (static; type-checked for `x86_64-pc-windows-msvc`, not run) | `crates/csl-audio/src/win/capture.rs:641-681` (`ActivationBlob`: params and `PROPVARIANT` on the heap, freed once in `Drop`), `:683-687` (owned by the completion handler), `:706-735` (the blob moves into the handler before `ActivateAudioInterfaceAsync`; the operation holds the handler until `ActivateCompleted`, so a timeout at `:743-746` no longer frees memory the operation may read) | new pin `sec3_309_activation_params_are_owned_by_the_completion_handler` |
| **SEC-312** old session after re-login | **Fixed.** Info residual: if the revoke request fails (offline), the old tokens are dropped from memory and the family expires on its own (≤ 60 d), which is logged | `apps/desktop/src-tauri/src/auth.rs:375-393` (the replaced pair is kept **in memory only**, the generation is bumped), `:469-484` (`revoke_replaced`), `:487-527` (`POST /v1/auth/logout` with the old access token, refreshed once from the old refresh token if needed; 401 means already gone), `core.rs:848` (after the re-login completes) and `auth.rs:431` (sign-out); `:449-460` (a `session_revoked` for a replaced generation keeps the new session). Server: `services/api/src/auth/routes.rs:708-725` → `auth/mod.rs:267-287` (family revoked, its access tokens deleted, sockets closed) | desktop `relogin_revokes_the_replaced_session_on_the_server`, `realtime::tests::revocation_of_a_replaced_session_reconnects_with_the_new_one` (**run here: pass**) |
| **SEC-313** own role always private | **Fixed** | `crates/csl-contracts/src/clip.rs:92-100` (`self.role == source` → true); csl-capture's file view agrees (`crates/csl-capture/src/mux/remux.rs:52-61`); admin mirror `audio.ts:21` | `security_round3::sec3_313_*` (un-ignored in T2.23, passes); csl-capture `mux::tests::layout_own_private_role_is_always_private` |

### New Info items

| ID | Sev | Owner | Location | Description | Fix |
|---|---|---|---|---|---|
| SEC-314 | Info | Agent 07 | `apps/desktop/src-tauri/src/uploads.rs:400-403`, `:489-497` | A clip recorded with the system-loopback fallback is refused correctly, but the message blames "Voice in the mix" ("…\"Voice in the mix\" was on when it was recorded"). That is wrong for this case and sends the player to the wrong setting. The desktop also has no gate test with a `Game (system loopback)` file (Agent 02 T2.23 request 6). The csl-capture remux test covers the strip itself. | When a stripped layout had a Game track carrying `voice`, use a separate text ("game audio was recorded from your whole PC, including voice chat"). Add a `sec_301_*` desktop test with a fake layout of `Game (system loopback)` + `Mix (Game + Voice)`: refused without opt-in, uploaded unchanged with it. |
| SEC-315 | Info | Agent 07 | `uploads.rs:1073-1077`; `:1163-1172` | SEC-302 residuals. (a) Items queued by an older build have no owner (`owner_unknown`). They stay held, but whoever is signed in can press Resume and adopt them (`None => local.owner = Some(account)`). On a shared PC updated with uploads pending, player B can upload player A's clip into B's account by one explicit click on an item labelled as of unknown owner. (b) `upload_local` (owner UUID) is removed only when the clip is deleted, not when the upload is cancelled or finishes, or when the owner's account is deleted. | (a) Ask before adopting: "This upload was queued before accounts were recorded. Upload it to *your* account?", or cancel `owner_unknown` items once and let the player re-upload. (b) Delete `upload_local` in `account_deleted` for the cancelled items and when an item is cancelled or uploaded (keep `voice_opt_in` only while queued). |

### Still open

* **SEC-301 desktop UI** (T2.24, above). Recorder side closed.
* **SEC-305** (Agent 08): `contains_private_audio` is still derived from client-declared
  `sources` (`services/api/src/admin.rs:94-99`; `verifier.rs` does not read `hdlr`). It is a hint
  for staff, not a control (privacy inventory row 25).
* **SEC-307** (Agent 08, lead): the per-server `received`/`pending` counters are still live
  (`services/api/src/highlights.rs:119-128`).
* **SEC-308** (Agent 08): the hub has no closing state; `subscribe_*` after `shutdown_all()`
  (`services/api/src/hub.rs:174-190,250`) is unchanged.
* **SEC-310** (Agents 07, 09): both brand-copy plugins still `writeFileSync` the destination
  without removing or checking a link (`apps/desktop/vite.config.ts:91`,
  `apps/admin/vite.config.ts:82`). Reproduced by `sec3_310_*` (`#[ignore]`, fails today).
* **SEC-311** (lead, human): "written CSL partner confirmation on file" is not yet in
  `docs/release/release-checklist.md`.
* **R2 wildcard, SEC-304(b)** (Agents 06, 07, 13): both policies accept any
  `*.r2.cloudflarestorage.com` host (`crates/csl-uploader/src/url_policy.rs:112`,
  `apps/desktop/src-tauri/src/url_policy.rs:81`). Pin the account host at build time. Reproduced
  by `sec3_304_*` (`#[ignore]`, fails today).
* **Windows hardware run:** §6 steps 28-32 and Agent 02's 33-35 (SEC-301 fallback off/on,
  transient errors not sticky). It is needed for SEC-205, SEC-206, SEC-301 and SEC-309, which are
  only type-checked here. Run it before the pilot.

**Release blockers (revised proposal):** SEC-301 no longer blocks the pilot on the code side,
because with default settings voice can no longer reach Game or Mix unlabelled. Before the pilot:
(1) the Windows hardware run (steps 28-35); (2) if T2.24 lands before the pilot, the toggle ships
only together with the warning. SEC-302 and SEC-303 are closed for the first public build.

### Tests (2026-12-07, Linux dev container)

* `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`:
  `Finished`, no warnings.
* `cargo test -p csl-integration-tests --test security_round3 --test security_round2`:
  `security_round2` **ok. 8 passed**; `security_round3` **ok. 13 passed; 0 failed; 3 ignored**.
  `-- --ignored`: **3 failed** (SEC-301 desktop UI, SEC-304(b), SEC-310), as intended.
* New pins (passing): `sec3_301_game_system_loopback_track_parses_as_game_and_voice_and_is_private`,
  `sec3_301_system_loopback_fallback_is_off_by_default`,
  `sec3_301_only_not_supported_activation_errors_change_the_route`,
  `sec3_301_recorder_reports_the_game_audio_mode`,
  `sec3_302_303_312_desktop_controls_and_tests_stay_in_place`,
  `sec3_306_admin_badge_mirrors_the_contract`,
  `sec3_309_activation_params_are_owned_by_the_completion_handler`. csl-audio, csl-capture and
  the desktop crate are not dependencies of the integration package (Agent 12's manifest), so
  their rules are pinned with narrow source scans, and the behaviour is tested in their own
  crates (below).
* Run in the owning crates: csl-audio (`route::tests`, the two `system_loopback` engine tests):
  **7 passed**; csl-capture with `dev-synthetic` (the handler, layout and end-to-end
  system-loopback tests): **4 passed**; csl-contracts (`system_loopback_fallback_is_opt_in`,
  `game_audio_mode_wire_and_compat`): **2 passed**; desktop `apps/desktop/src-tauri`
  (`cargo test --lib` filtered to `sec_201`, `sec_302`, `sec_303`, `sec_211_uploader`,
  `relogin_revokes`, `revocation_of_a_replaced`): **ok. 8 passed; 0 failed**.
* `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`: exit 0 (covers the
  SEC-301 capture loop and the SEC-309 `ActivationBlob`; type-check only).
* Not run here: the admin and desktop TypeScript suites (SEC-306 test, SEC-302 UI tests);
  T2.20/T2.25 reported them passing.

### Lead note (2026-12-07, after T2.24 merged)
The status update above was written against `fc382d4`, before T2.24 landed. As of the T2.24 merge:
* **SEC-301 desktop UI: fixed.** The Settings toggle is in `apps/desktop/src/screens/Settings.tsx`, off by default. Its copy, in `apps/desktop/src/lib/gameAudio.ts`, contains "captures every app's sound, including voice chat". `gameAudioNotice` shows a persistent warning for every mode except `process_loopback`/`unavailable`, so it fails closed. The core raises a toast once per change. `sec3_301_desktop_shows_the_fallback_toggle_and_warning` is un-ignored. It now checks the copy and the warning text wherever they live, not only in `.tsx` files.
* **SEC-314: fixed.** `WHOLE_PC_AUDIO_REFUSED` covers whole-PC Game tracks, and `VOICE_IN_MIX_REFUSED` names both causes. There are two desktop tests: `sec_301_whole_pc_game_audio_is_never_uploaded_without_opt_in` (fake media) and `sec_301_system_loopback_file_is_refused_by_the_real_gate` (a real MP4 through the real probe/remux).
* Still open: SEC-304(b), SEC-305, 307, 308, 310, 311, 315, and the Windows hardware run.

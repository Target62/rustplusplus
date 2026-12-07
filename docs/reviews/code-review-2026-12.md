# CSL Capture: independent code review before the pilot (T3.3)

* Reviewer: Agent 14 (Independent Code Review). Date: 2026-12-06 to 2026-12-07.
* Baseline: `claude/csl-capture-multi-agent-9c4sq9` at `8b3d55c`. This includes:
  * T2.9: the sha256 verifier and quarantine, immediate session revocation, and migration `20261209100001`;
  * T2.11: typed uploader reasons and `Retry-After`;
  * the security round-2 review.
* Relation to `docs/reviews/security-2026-12-round2.md` (Agent 11): I read it after forming my own findings. Where we overlap I reference its SEC-2xx id and do not repeat its analysis. Its findings are not re-ranked here.
* Scope: every crate, `services/api`, `apps/desktop` (web and `src-tauri`), `apps/admin`,
  `plugins/oxide-csl-telemetry`, `tools/qa`, `tests/`, `.github/workflows`, `infra/`.
  About 75.8k lines of Rust plus the two TypeScript apps.
* Method: I read the code first and formed my own view. I read the agent reports afterwards,
  only to check their claims against the code. I ran every CLAUDE.md verification command, the
  S3-emulator suites, and cargo-machete. Convention checks used greps, and the counts are below.
  I did not change any product code.

Severity scale:

| Severity | Meaning |
|---|---|
| **Blocker** | Must be fixed before any pilot. |
| **Major** | Fix it, or explicitly accept the risk, before the pilot. It is likely to hurt under real load or it weakens an assurance the team relies on. |
| **Minor** | A real defect or debt with a bounded impact. Schedule it. |
| **Nit** | Hygiene. |

Owners follow AGENTS.md.

## 1. Summary

**No Blockers.** The code base is in good shape for its age:

* Every gate in CLAUDE.md passes, with zero warnings.
* Every `unwrap()` is inside test code.
* `unsafe` is confined to the Windows FFI, and every block has a `// SAFETY:` comment.
* Fake data is gated out of release builds by two independent mechanisms.
* The hard parts are carefully engineered and well tested: the MP4 muxer (co64/largesize/ctts/elst), the GOP ring buffer, multipart resume with signed part lengths, HMAC telemetry with the seq guard, and revocation with an out-of-band oneshot.

**Four Major findings** concern behaviour under load and how much the CI actually proves, not functional correctness:

| # | Finding |
|---|---|
| M-1 | `POST /v1/uploads` holds a global advisory lock and a pooled connection across an R2 network call. |
| M-2 | CI never runs the API's S3 tests (including the new T2.9 hashing path) or the server e2e suite. They print `SKIP` and pass. |
| M-3 | The round gate (ADR-0012) has no notion of a match. A missed `MatchEnded` can open it during a live round of the next match. |
| M-4 | The admin app's contract fixtures are a stale hand copy. T2.9 fields are neither decoded nor shown, so editors cannot see verification state. |

**Recommendation: conditional GO** for a small, single-instance pilot from a code standpoint:

* M-1 and M-2 should be fixed first; each is about a day of work.
* M-3 and M-4 should be fixed or explicitly accepted by the lead.
* Security round 2's proposed release blockers (SEC-201, SEC-202) are also conditions.

See section 7.

Overlaps with security round 2 are cross-referenced rather than repeated: m-18 = SEC-201, m-24 = SEC-013, m-23 relates to SEC-021, and the CI security jobs are covered by SEC-203.

## 2. Verification performed (Linux dev container, PG16, moto S3 emulator on :5141)

| Command | Result |
|---|---|
| `cargo fmt --all --check` | OK (exit 0) |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean (exit 0) |
| `cargo test --workspace` (with `CSL_DATABASE_URL`, `CSL_S3_TEST_ENDPOINT`), at `8b3d55c` | **514 passed, 0 failed, 9 ignored**, 54 test binaries. At `cedd244` it was 502 / 0 / 8. |
| `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets` | OK |
| `apps/desktop`: `pnpm install && typecheck && lint && test && build` | OK. 14 files / **142 tests passed**. `check-prod-bundle`: "OK: no dev fixture data" |
| `apps/admin`: same (run at `cedd244`; `8b3d55c` changes nothing under `apps/` except the desktop `Cargo.lock`) | OK. 15 files / **181 tests passed**. `check-no-fixtures`: "dist/ is clean (9 markers checked)" |
| `apps/desktop/src-tauri`: `cargo fmt --check`, `clippy --all-targets -D warnings`, `cargo test` | fmt OK, clippy clean (exit 0), tests **50 passed, 0 failed** (48 lib + 2 integration). Re-run at `8b3d55c` (the uploader API changed) with the same result. Uses a placeholder sidecar binary, deleted afterwards. |
| `cargo machete` (0.9.1) | `services/api`: unused `tower`. `apps/desktop/src-tauri`: `uuid` used only by `fixtures/samples.rs`; see m-17 |

The 9 ignored tests:

* 4 placeholder e2e tests (`tests/integration/tests/e2e_pipeline.rs`, see m-15);
* 2 benchmarks (`csl-highlights/tests/throughput.rs:77`, `csl-capture/src/mux/tests.rs:668`);
* 2 slow audio drift simulations, which CI runs with `--include-ignored` in release mode;
* `tests/integration/tests/security_round2.rs::sec2_206_unc_or_device_clips_folder_is_rejected`, which reproduces open finding SEC-206 and fails by design until it is fixed.

The 9 ignored tests are each labelled with a reason. Nothing is ignored in secret.

### Bundle size

| App | JS | CSS | Fonts | Other |
|---|---|---|---|---|
| desktop | main 372.2 KiB (gzip 112.6) | 64.8 KiB | about 233 KiB | lazy brand art 2073.8 KiB; app shell 671.1 KiB (gzip 359.2); dist total 2744.9 KiB |
| admin | 410.0 KiB (gzip 125.4) | 32.7 KiB | about 239 KiB | |

Both are reasonable for desktop and intranet apps. The brand art in the desktop app is lazy-loaded and dominates its total.

## 3. Convention audit (CLAUDE.md), with counts

| Rule | Result |
|---|---|
| No `unwrap()` outside tests without `// INVARIANT:` | **0** violations. Every `.unwrap()` is in `#[cfg(test)]`, `tests/` or benches. |
| `.expect(` in production code | 14, all with `// INVARIANT:`. 11 more are without it, but all are test, example or build-only code: `csl-audio/src/sim.rs` (`#[cfg(test)]`), `examples/dsp_bench.rs`, `apps/desktop/src-tauri/build.rs:77`. |
| `panic!` in production code | 2, at `crates/csl-capture/src/bin/csl-recorder.rs:191/195`. Both sit behind the dev-crash gate, which is intended. |
| `unsafe` only in Windows FFI, each with `// SAFETY:` | **OK.** Every `unsafe` is under `win/` or a `#[cfg(windows)]` fn (`clock.rs`, `thread_role.rs`). Each block has `SAFETY:` within 8 lines. `services/api` has 0 (the only hits are CSP strings) and `apps/desktop` has 0. |
| `thiserror` in libraries, `anyhow` only in binaries | **Violated in 2 crates** (m-12). The `csl-api` lib uses `anyhow` 23× (`config.rs` 11, `lib.rs` 7, `maintenance.rs` 4, `state.rs` 1). `csl-capture` lists `anyhow` and `tracing-subscriber` as normal deps, although only `bin/csl-recorder` needs them. |
| Windows code behind `#[cfg(windows)]` | OK. The cross-target check passes, and the non-Windows stubs compile. |
| No fake data in production paths | OK. Details below. |

How the fake-data gates hold:

* `csl-capture` `dev-synthetic` and `csl-api` `dev-memory-store` are Cargo features. Neither `release.yml` nor `infra/deploy/Dockerfile` enables them.
* `dev-memory-store` additionally needs an env var at runtime (`services/api/src/main.rs`).
* The desktop and admin builds fail if fixture markers reach `dist/`.
* Missing (Nit n-2): a `compile_error!` that refuses a `--release` build with a dev feature enabled.

## 4. Findings

### Major

**M-1. Upload create holds a global lock, a row lock and a pooled connection across an R2 round trip.**
Locations: `services/api/src/uploads.rs:324-377` (`create`), `uploads.rs:64-92` (`check_capacity`), `quota.rs:165`.

`create` opens a transaction and then:

1. takes the user row lock (`SELECT … FOR UPDATE`);
2. takes the **global** `pg_advisory_xact_lock(CAPACITY_LOCK_KEY)`;
3. calls `state.store.create_multipart(...)` over the network (`uploads.rs:347-351`);
4. inserts the row and commits.

The capacity cap is on by default (`config.rs:171`, 256 GiB), so every upload create in the deployment is serialised behind one R2 round trip, typically 100–300 ms and unbounded when R2 is slow.

Each waiter holds one of the 10 pooled connections (`config.rs:155`, `db.rs:15` `acquire_timeout` 10 s). At the end of a match, 16 players save and upload highlights at the same moment, and the waiters occupy the pool. Telemetry ingest, auth refresh and the admin queue then wait for a connection or fail after 10 s.

A stalled R2 call stalls all uploads globally until the HTTP timeout fires. The comment says the ordering exists "so a failed check costs no storage operation", but that trades availability for a cheap API call.

Fix:

1. Run the checks and insert the `uploads` row as `state='creating'` (counted by the capacity query), then commit.
2. Call `create_multipart` with no transaction open.
3. Set `provider_upload_id` and `state='created'` in a second short statement.
4. On failure, delete the row or mark it `aborted`. The maintenance sweep already retires stale `created` rows.

Alternatively, keep the current order but take the advisory lock last and commit before the network call, reserving bytes with a row.

Add a test that 20 concurrent creates with a slow fake store do not starve an unrelated query. Also raise `db_max_connections` for the pilot (it is cheap). Owner: **08**.

**M-2. CI does not exercise the API's S3 paths or the server e2e suite.**
Location: `.github/workflows/ci.yml:87-102`.

* `cargo test --workspace` (line 88) runs *before* the moto emulator starts (line 90).
* The emulator step (line 97) runs only `-p csl-storage --test s3_emulator -p csl-uploader --tests`.
* So `services/api/tests/r2_storage.rs` hits `SKIP: CSL_S3_TEST_ENDPOINT not set` (`r2_storage.rs:43-44`) and passes vacuously in CI. That file holds the T2.9 tests: streamed sha256 against real S3 semantics, ranged GET, and quarantine on a real object.
* `tests/integration/tests/e2e_server_pipeline.rs` likewise skips unless `CSL_QA_E2E=1`, which CI never sets (known F-33).

The newest and most security-relevant server code (SEC-006 part lengths, F-27 verification) is therefore green in CI without having run there. I ran both locally against moto and they pass, but nothing stops a regression.

Fix:

1. Move "Start S3 emulator" before the workspace test step.
2. Export `CSL_S3_TEST_ENDPOINT`, and set `CSL_QA_E2E=1` for the e2e binary.
3. Make the r2_storage and e2e tests **fail**, not skip, when `CI=true` and the variable is missing.

Owners: **13** (workflow), **08**/**12** (fail-on-CI guard).

**M-3. The round gate ignores match identity. A stale `last_ended` can release highlight notices during a live round (ADR-0012).**
Locations: `apps/desktop/src-tauri/src/round_gate.rs:20-53`, `core.rs:955-965`.

`RoundGate` stores `last_ended: Option<u32>` without a match id. `match_update(Some(r))` treats the gate as open "between rounds" whenever `last_ended >= r`. `last_ended` is cleared only by `match_over()`. That happens on `MatchEnded`, sign-out, a lost socket, or no `MatchUpdate` within `MATCH_ANNOUNCE_GRACE` of a reconnect.

`MatchEnded` can be missing while the socket stays up, for example after a game-server restart or plugin reload mid-match, an abandoned match, or a lost telemetry batch. In that case the next match's `MatchUpdate` arrives with round 1..N. For every round up to the previous match's last round, the gate is **open while the round is live**, and clutch or multi-kill notices ("1v3 clutch" reveals the enemy count) are shown immediately. That is exactly the leak ADR-0012 forbids.

`LiveMatch` already carries `match_id` (`crates/csl-contracts/src/realtime.rs:34`).

Fix:

1. Track `match_id` in the gate.
2. In `match_update`, when the id differs from the stored one, reset `last_ended` (and `live_round`) before evaluating.
3. Add a unit test: round 5 ended in match A, then `MatchUpdate{match B, round 2}`, and the gate must be closed.

Owner: **07**.

**M-4. The admin app's contract fixtures are a stale hand copy, and verification state is invisible to editors.**
Locations: `apps/admin/src/api/__fixtures__/contracts/` against `tests/integration/fixtures/contracts/`. The admin UI is `apps/admin/src/features/clip/ClipDetailPage.tsx:288` (shows the sha256 hash only).

The admin copy is missing all 8 T2.9 fixtures:

* `api/admin_clip_item_{quarantined,verified}.json`;
* `api/sha256_verification_{pending,verified,mismatch,error,unknown}.json`;
* `realtime/server_clip_quarantined.json`.

No test or script checks that the copy matches the golden set, so the "TS contracts are tested against golden fixtures" assurance silently stopped covering new fields. The decoders tolerate unknown fields, so nothing breaks today. The cost is that the admin app neither decodes nor displays `sha256_verification` / `quarantined_at`.

The server correctly blocks download of quarantined clips (`admin.rs:317-323`), and quarantine resets `upload_status`, so review is blocked as well (`verifier.rs:366-369`, `admin.rs:368`). But clips that are `pending` or in `error` (hash never confirmed) look identical to verified ones in the queue. Editors can approve and download them for broadcast without knowing.

Fix:

1. Generate or sync the admin fixtures from `tests/integration/fixtures/contracts`, with a test that fails on drift. The desktop app already does this: its fixtures come from `gen_fixtures`, and `tests/fixtures_up_to_date.rs` guards them.
2. Decode both fields.
3. Show a verification badge in the queue and on the detail page, and warn before approving `pending`/`error` clips.

Owner: **09** (lead to decide whether approval should *require* `verified`; the server side of that would be owner 08).

### Minor

**m-1. Telemetry ingest makes about 5–6 DB round trips per event.**
Locations: `services/api/src/telemetry.rs:235-330` (`persist_batch`), `seqguard.rs:35-110`.

For each event, inside the batch transaction: seq guard `SELECT … FOR UPDATE`, INSERT/UPDATE of the epoch state, INSERT seen, a match lookup, INSERT event, then `apply_state`. With a 1 ms RTT to a managed Postgres, a 100-event batch costs at least 0.5 s and holds a connection, which compounds M-1. `BENCHMARKS.md` has no API ingest measurement; only the in-process engine is measured.

Fix:

1. Measure first (record in BENCHMARKS.md, owner 10).
2. Then validate the seq range in one query (`seq` range check plus `unnest` insert into seen).
3. Bulk-insert events with `UNNEST`, and cache the match id per batch.

Owner: **08**.

**m-2. A completed or aborted upload can flip state under a concurrent complete and abort.**
Locations: `services/api/src/uploads.rs:614-617`, `681`.

`complete`'s final `UPDATE … WHERE state <> 'completed'` also matches `'aborted'`. `abort`'s `UPDATE uploads SET state='aborted' WHERE id=$1` has no state guard at all. If both run concurrently on the same upload, the upload row can end `aborted` while the clip is `uploaded` and the object exists, or `completed` after an abort was acknowledged with 204. The impact is limited to the user's own upload, but it confuses resume logic and the storage dashboard.

Fix: guard both updates: `WHERE state IN ('created','uploading')`, and treat 0 rows as a conflict.

Owner: **08**.

**m-3. The verifier lease ignores queueing inside a batch.**
Locations: `services/api/src/verifier.rs:157-200`, `311-320`.

The lease written at claim time is `now + BASE_TIMEOUT + LEASE_MARGIN + size/MIN_BYTES_PER_S`, computed per clip. The batch (up to 20 clips) is then processed with `buffer_unordered(concurrency = 2)`, so the last clips start hashing only after up to 9 predecessors. When the store is slow, their leases expire before work starts. A second API instance (or the next run, if `run_once` is ever overlapped) re-claims them, double-hashes, and inflates `sha256_attempts` toward the `error` state.

This is harmless on a single instance with sequential runs, which is the pilot setup.

Fix: compute the lease as `now + ceil(rank/concurrency) * per_clip_budget`, claim only `concurrency` clips at a time, or extend the lease when a clip starts.

Owner: **08**.

**m-4. The verifier and maintenance tasks are unsupervised.**
Location: `services/api/src/maintenance.rs:182-206`.

`spawn_verifier` returns a `JoinHandle` that is bound to `_verifier` and never awaited. If the task panics, verification stops silently until a restart, and every new clip stays `pending` (see M-4: editors cannot see this). The task is also not part of graceful shutdown.

Fix:

* Supervise it: loop with `catch_unwind` or re-spawn, and log or count restarts.
* Expose the last successful run in `/v1/admin/storage` or health.
* Cancel it on shutdown.

Owner: **08**.

**m-5. Graceful shutdown never sends `Goodbye { server_shutdown }`.**
Locations: `crates/csl-contracts/src/realtime.rs:79` (variant defined), `services/api/src/realtime.rs` (never constructed), `lib.rs:76-90`.

Upgraded WebSockets are not tracked by axum's graceful shutdown. On deploy they are cut when the runtime drops, so desktops treat it as a network failure (backoff) rather than a planned restart.

Fix: add `Hub::shutdown_all(GoodbyeReason::ServerShutdown)` on the shutdown signal. `revoke_where` already supports this.

Owner: **08**.

**m-6. An N+1 query in realtime publish.**
Location: `services/api/src/realtime.rs:597`.

The ADR-0012 feed path runs `SELECT EXISTS (… rounds … ended_at IS NOT NULL)` once per kill event. A batch of kills runs one query per event.

Fix: cache ended rounds per match in memory (the engine already knows), or query once per batch.

Owner: **08**.

**m-7. Hot foreign keys lack indexes.**
Locations: `services/api/migrations/20261206000001_init.sql`:

| Line | Column | Existing index |
|---|---|---|
| 49 | `access_tokens.user_id` | none |
| 62 | `device_auth_requests.user_id` | none |
| 214 | `clips.reviewed_by` | none |
| 232 | `uploads.clip_id` | only the partial active index at 246 |
| 253 | `highlights.user_id` | none |
| 285 | `collection_items.clip_id` | check the PK order |
| 91 / 279 | `created_by` | none |

Every user deletion (`ON DELETE CASCADE/SET NULL`) and every clip deletion seq-scans these tables. Account deletion (`account.rs:224`, `anonymise_audit`) also scans `audit_log` without an index on the target or details.

The migrations are otherwise forward-only and well-indexed for the hot paths: the queue, the T2.9 `clips_sha256_queue_idx`, and capacity `uploads_active_created_idx`.

Fix: add one migration with these indexes. Use `CONCURRENTLY` in a non-transactional migration once tables are large.

Owner: **08**.

**m-8. Account deletion makes sequential R2 deletes inside the request.**
Location: `services/api/src/account.rs:207`, `247-283`.

`delete` calls `delete_queued` synchronously under the 30 s `TimeoutLayer`. A user with many clips, or a slow R2, gets a 504 while deletion half-completes. The queue makes this safe to retry, but the UX is poor.

Fix: enqueue only, return 202, and let maintenance drain the queue (it already does).

Owner: **08**.

**m-9. Refresh rotation has no grace window for a lost response.**
Locations: `services/api/src/auth/mod.rs:331-376`, and desktop `apps/desktop/src-tauri/src/auth.rs`.

Reusing a refresh token, even seconds later because the response was lost to a network blip, revokes the whole family. The user is signed out and their sockets are closed. This is correct per the threat model, but it is noisy on flaky Wi-Fi (known F-08c).

Fix: accept the *immediately previous* token for about 30 s if it was used from the same family and IP, and return the same successor.

Owners: **08** (server), **07** (persist the new token before using it).

**m-10. `create_family` is not transactional.**
Location: `services/api/src/auth/mod.rs:169-200`.

It inserts the family on the pool, then clamps the staff lifetime on a separate connection. A crash between the two leaves a staff family with the player lifetime until its first refresh, which `rotate_refresh` clamps again. Low impact.

Fix: use a single transaction.

Owner: **08**.

**m-11. Duplicated logic in the API.** Each item below is a second source of truth that can drift. Owner: **08**, with **06**/**01** where noted.

* Map-name validation: `services/api/src/telemetry.rs:140-155` (`backend_checks`) repeats `csl_telemetry::batch::validate_event` (`crates/csl-telemetry/src/batch.rs:206`). The API branch is unreachable (F-34). Delete it.
* Page and list queries: `admin.rs:463` `PageQuery` and `clips.rs:396` `ListQuery` duplicate `csl_contracts::api::PageQuery` (a CLAUDE.md "shared types" violation in spirit).
* Multipart planning: `uploads.rs:95-115` `plan_parts`/`part_len` duplicate `crates/csl-storage/src/plan.rs` (owner 06 to expose, 08 to use).
* Hand-written enum and string maps: `admin.rs:49-75` (`review_str`, `parse_review`, `parse_sha256_state`, `role_str`), `clips.rs:41` `kind_tag`, and `telemetry.rs:51` `tag` (which serialises each event to a `serde_json::Value` just to read the tag). Use `serde` `rename_all` + `strum`/`as_str` in `csl-contracts` (owner 01).
* HTTP clients: `services/api/src/store.rs:138-230` builds its own reqwest 0.12 clients (`STREAM_HTTP`, `RANGE_HTTP`) and hashing/range code beside `csl-storage`. That is also why the workspace carries two reqwest majors (m-13). Move streaming hash and range GET into `csl-storage` (owner 06).
* Two in-memory object stores: `services/api/src/dev_store.rs` (`dev-memory-store`) and `crates/csl-storage/src/memory.rs` `InMemoryStore`.

**m-12. `anyhow` in library code.**
Locations: `services/api/src/{config,lib,maintenance,state}.rs` (23 uses), `crates/csl-capture/Cargo.toml:25-26`.

This violates CLAUDE.md conventions.

Fix:

* `csl-api`: add a `ConfigError`/`ServeError` with thiserror and keep `anyhow` in `main.rs`.
* `csl-capture`: make `anyhow` and `tracing-subscriber` optional deps behind a `recorder-bin` feature, or move the binary to its own crate.

Owners: **08**, **02**.

**m-13. Dependency duplication and unused dependencies.**

* reqwest 0.12 (`crates/csl-telemetry/Cargo.toml:19`, `services/api/Cargo.toml:41`) versus 0.13 (`csl-storage`, `csl-uploader`, desktop). Also sha2 0.10/0.11, rand 0.8/0.9, and getrandom ×3. There are 64 duplicate crates in the `csl-api` tree, which costs build time and binary size.
* Unused: `tower` (`services/api/Cargo.toml:45`).

Fix: align on reqwest 0.13, and remove `tower`.

Owners: **05**, **08**, **06**.

**m-14. CI has no Windows-target check of the desktop crate.**
Location: `.github/workflows/ci.yml:109-140` covers `csl-capture`, `csl-audio` and `csl-contracts` only. The `desktop (tauri clippy)` job runs on Linux.

The `#[cfg(windows)]` code in `apps/desktop/src-tauri` (recorder launcher, paths, autostart) is only compiled in `release.yml`, so a Windows-only break is found at release time.

Fix: add `cargo clippy --all-targets -- -D warnings` for `apps/desktop/src-tauri` to the `rust-windows` job.

Owner: **13**.

**m-15. Four `#[ignore]`d e2e tests are scaffolding that will never run.**
Location: `tests/integration/tests/e2e_pipeline.rs:177`, `225`, `237`, `247`.

Three of them only call `pending(...)`. The first stops at `pending("T2.3", …)` even though T2.3 and T2.4 are done. They read as coverage in `cargo test` output (as ignored tests) but assert nothing.

Fix: delete them, or implement them against the now-existing `e2e_server_pipeline.rs` harness.

Owner: **12**.

**m-16. The desktop ignores `ServerMessage::ClipQuarantined`.**
Location: `apps/desktop/src-tauri/src/core.rs:995` (`_ => {}`).

ADR-0011 says older desktops ignore the message, but this *is* the current desktop. The player's library still shows the clip as uploaded after the server quarantined it and reset it to `not_uploaded`.

Fix: mark the local clip `upload: failed (verification)` and offer a re-upload.

The desktop also does not yet read T2.11's typed `QueueEntry.failure` / `waiting_for_capacity`. TASKS.md schedules that as T2.12, so this is noted, not counted.

Owner: **07**.

**m-17. `uuid` is a normal dependency of the desktop crate but used only in `fixtures/samples.rs`.**
Location: `apps/desktop/src-tauri/Cargo.toml:36`.

Fix: move it to `[dev-dependencies]`, or gate `fixtures` behind `cfg(any(test, feature = "dev-fixtures"))`, which also documents that fixtures stay out of release.

Owner: **07**.

**m-18. "Voice in the mix" defeats "upload voice tracks = off" (ADR-0013). Same issue as SEC-201; see that finding.**
Locations: `crates/csl-audio/src/engine.rs:125-142`, `apps/desktop/src-tauri/src/uploads.rs:242-270`.

I found this independently: voice mixed into track 0 survives `prepare_for_upload`. SEC-201 (Medium, proposed release blocker) covers it more fully, including the `separate_tracks = false` case and a fail-closed fix, and SEC-212 covers tracks with an unknown role.

I agree with SEC-201's severity and fix. I rank it Minor here only to avoid double-counting; for the pilot decision, use SEC-201's ranking.

Owners: as in SEC-201 (**07**, **02**/**03**, **01**).

**m-19. Audio engine efficiency.**
Locations: `crates/csl-audio/src/engine.rs:804`, `857`, `crates/csl-audio/src/win/capture.rs:415`.

* The engine thread polls with `sleep(poll_interval)` (5 ms, about 200 wake-ups/s) instead of waiting on the WASAPI event or channel.
* `frame_tx.try_send` drops encoded frames when the channel is full. The drops are counted (`frames_dropped`) but leave audio gaps in the ring.
* Each WASAPI packet allocates a `Vec` on the capture thread.

None of this is measured as a problem. Record the CPU cost in BENCHMARKS.md, use a reusable buffer, and consider a blocking `send` with a bounded wait before dropping.

Owner: **03** (measurement: **10**).

**m-20. Per-frame copies and allocations in the video path.**
Locations: `crates/csl-capture/src/win/mf.rs:693-699`, `crates/csl-capture/src/engine/capture.rs:197`.

* Every encoded sample is made contiguous and then copied into a fresh `Vec` (`from_raw_parts(..).to_vec()`). At 60 fps × about 100 KB that is about 6 MB/s of copies, small but avoidable with a pooled `BytesMut`.
* `store()` allocates `configs: Vec` per drain.

AGENT-02 states that the encode path is GPU→GPU zero-copy, which is true up to the encoder output, but not after it.

Owner: **02**.

**m-21. The pacer grace window at high frame rates needs hardware data.**
Location: `crates/csl-capture/src/pacer.rs:113` (`grace = interval/2 + 5 ms`).

At 144/240 fps the grace is close to or larger than the frame interval. Under WGC jitter, the pacer may emit duplicates where a real frame was a few ms late. The tests cover the arithmetic but not the jitter.

Fix: measure duplicates per second at 144/240 fps on the hardware matrix, then tune.

Owners: **02**, **10**.

**m-22. Duplicated QPC clocks.**
Locations: `crates/csl-capture/src/clock.rs:28-60`, `crates/csl-audio/src/clock.rs:29-60`.

There are two implementations of `now_us()`. The audio one calls `QueryPerformanceFrequency` on every call. On non-Windows the two use **different anchors**, so A/V alignment tests on Linux compare different epochs.

Fix: move the clock into one shared module (for example a small `csl-clock` crate or `csl-contracts::time`) and cache the frequency.

Owners: **02**, **03** (lead to place it).

**m-23. Rate limiting is ad hoc.**
Locations: `services/api/src/auth/routes.rs` (the `auth:{ip}` bucket repeated 6×), `uploads.rs`, `quota.rs`, `telemetry.rs`.

Each handler hand-rolls its key and limit (`check_rate` is called 16 times in 6 files). WebSocket connect (`/v1/realtime`), all admin endpoints, and every `/v1/clips` handler except `thumbnail_upload` (`clips.rs:537`) have no limit.

Fix: a `tower` layer or extractor keyed by route class, configured in one place (`tower` is already a dependency, currently unused). The missing limit and cap on WebSocket upgrades is SEC-021 (partly fixed), so this finding is about the structure of the limits, not that gap.

Owner: **08**.

**m-24. The WebSocket accepts `?access_token=` in the query string. Same issue as SEC-013 (open since round 1).**
Location: `services/api/src/realtime.rs:46`, `68`.

Nothing to add to SEC-013. I list it only so the code-hygiene view is complete.

Owner: **08**.

**m-25. The API error `reason` vocabulary is a wire contract, but it is defined outside `csl-contracts` (T2.11).**
Locations:

* Server string literals: `services/api/src/quota.rs:191`, `215`, `uploads.rs:90`, `283`, `586`, `admin.rs:326`.
* Client enum: `crates/csl-uploader/src/error.rs` (`ApiReason`, hand-mirrored).
* The uploader parses `reason` separately because `csl_contracts::api::ApiError` has no such field (`backend.rs` `ReasonBody`).

The client behaviour depends on these strings. `not_mp4` and `quarantined` are treated as permanent, and `upload_capacity` waits without consuming attempts. A typo or rename on either side silently changes retry behaviour, and no test spans both sides. The in-process uploader e2e test (`crates/csl-uploader/tests/e2e_reasons.rs`) uses a fake backend.

This goes against the CLAUDE.md rule that shared types live in `csl-contracts`.

Fix:

1. Add `reason: Option<ApiReason>` (forward-compatible, `#[serde(other)]`-style `Other`) to `ApiError` in `csl-contracts`. This is additive under ADR-0011.
2. Have the API construct reasons from the enum.
3. Have the uploader use the shared type.
4. Add golden fixtures.

Owners: **01** (contract), **08** (server), **06** (uploader).

### Nit

* **n-1.** Crates with no FFI do not declare `#![forbid(unsafe_code)]`: `csl-contracts`, `csl-highlights`, `csl-telemetry`, `csl-storage`, `csl-uploader`, `csl-localdb`, `csl-api` and the desktop crate. One line each makes the CLAUDE.md `unsafe` rule compiler-enforced. Owners: each crate owner.
* **n-2.** There is no `compile_error!` guard against release builds with `dev-synthetic` or `dev-memory-store`. Add `#[cfg(all(feature = "dev-…", not(debug_assertions)))] compile_error!(…)`, or a CI check of the release feature set. Owners: **02**, **08**, **13**.
* **n-3.** Large modules make review harder:

  | Module | Lines |
  |---|---|
  | `apps/desktop/src/screens/Settings.tsx` | 1601 |
  | `services/api/src/admin.rs` | 1423 |
  | `apps/desktop/src-tauri/src/core.rs` | 1421 |
  | `crates/csl-highlights/src/matchstate.rs` | 1298 |
  | `crates/csl-audio/src/engine.rs` | 1242 |
  | `crates/csl-capture/src/mux/mod.rs` | 1210 |

  Natural splits:

  * `admin.rs`: clips, collections, servers, users.
  * `core.rs`: realtime handler, clip pipeline.
  * `Settings.tsx`: one component per section.

  Owners: **08**, **07**, **04**, **03**, **02**.
* **n-4.** `services/api/src/store.rs:252` uses an `impl_dyn_store!` macro to forward a trait. A blanket `impl<T: Deref<Target = dyn Store>>`, or an `Arc<dyn Store>` newtype, is easier to read. Owner: **08**.
* **n-5.** Timing-based tests: there are 55 wall-clock sleeps across the test suites. Some are weak:
  * `services/api/tests/t28_backend.rs:352` asserts that something *didn't* happen after a 400 ms sleep.
  * `telemetry_realtime.rs:1312` sleeps 1800 ms and accepts either close form.

  Prefer `tokio::time::pause()` with an injected clock where the code allows it. Owners: **08**, **12**.
* **n-6.** `plugins/oxide-csl-telemetry/CSLTelemetry.cs` ships a hand-written SHA-256/HMAC with a self-test. It is correct per its vectors, but `System.Security.Cryptography.HMACSHA256` is available on the Oxide runtime and removes a crypto implementation from review scope. Owner: **05**.
* **n-7.** `TASKS.md` still shows open boxes for items done in code: F-03a, F-04a, F-06a, F-08a, F-08b, F-09a, F-13a. Owner: **lead**.

## 5. Architecture consistency

* **Shared types.** `csl-contracts` is the single source for wire types. The exceptions are m-11 (local `PageQuery`/`ListQuery` copies) and the string maps.
* **Desktop-only types.** `apps/desktop/src-tauri/src/contracts_ext.rs` holds UI-only types (not wire). They are tested against desktop-generated fixtures. That is acceptable, but the file name invites misuse; consider `ui_types.rs`.
* **TypeScript mirrors.** The desktop mirror (`apps/desktop/src/lib/contracts.ts`) is validated against fixtures that Rust generates (`gen_fixtures`), and a staleness test guards them. The admin mirror uses a hand copy of the golden set that has drifted (M-4).
* **Layering.** The crates layer cleanly: contracts ← telemetry/highlights/storage ← uploader/api/desktop. Capture and audio do not depend on the network crates. The only layering smell is `services/api/src/store.rs` re-implementing storage HTTP (m-11).
* **ADR-0011 (additive wire changes).** It holds. The T2.9 additions use `#[serde(default)]` and `#[serde(other)] Unknown`, and fixtures exist for them.
* **ADR-0012 (no live competitive info).**
  * Server side, player view: correct. Alive counts are stripped and feed events are held until the round ends; the desktop strips them again.
  * Server side, staff view: live counts and feed reach any staff socket (SEC-202, not repeated here).
  * Client side: one gap, M-3. Security round 2 does not cover it.
* **ADR-0013 (voice opt-in).** The defaults are correct. The recorder excludes voice from the mix unless the user opts in, and the uploader strips the separate tracks. Voice in the mix defeats the strip (m-18 = SEC-201).
* **ADR-0014 (server-authored highlights).** It holds. `complete` copies kinds, score and window from the server's `highlights` row (`uploads.rs:600-611`), and client fields are ignored.
* **ADR-0015 (separate from Medal).** No Medal code, SDK or branding was found.

## 6. Claims in agent reports checked against the code

| Claim | Verdict |
|---|---|
| AGENT-02: replay buffer is "zero-copy snapshots" | **True**: packets hold `bytes::Bytes` and `Arc` configs (`buffer.rs:11`, `53`, `128`). |
| AGENT-02: encoding is "zero-copy GPU→GPU" | **True up to the encoder output.** The output is copied once per frame (m-20). |
| AGENT-03: "no allocation on the hot path" (resampler) | **True for the DSP path.** The WASAPI packet path allocates (m-19). |
| AGENT-08b SEC-006: part lengths are signed and checked on complete | **True.** `presign_upload_part(.., content_length, ..)` and `ListParts` comparison. Verified locally with moto; not in CI (M-2). |
| AGENT-08 T2.9: verifier holds no transaction while hashing; quarantine is idempotent | **True** (`verifier.rs` claim/update split; the `WHERE sha256_verified = 'pending'` guard). The lease arithmetic caveat is m-3. |
| AGENT-08 T2.9: immediate revocation even with a full queue | **True.** A separate oneshot, covered by `hub.rs:256`. |
| AGENT-12 ADM-01: "no N+1" in the highlights queue | **True** for `admin::queue` (a single query). The realtime publish path has one (m-6). |
| AGENT-13: CI runs the emulator suites | **Partly.** Only storage and uploader do; the API S3 tests and e2e skip (M-2). The CI security jobs being non-blocking and root-only is SEC-203. |
| AGENT-06 T2.11: capacity waits do not consume attempts, are capped in total, and are cancellable | **True** (`crates/csl-uploader/src/worker.rs` `retrying`: total capped by `max_capacity_wait`, every sleep in a `select!` with the cancel token, `waiting_for_capacity` cleared on exit). Note m-25: the reason vocabulary is not a shared type. |

## 7. Overall assessment and pilot recommendation

**Quality: good.** The code is idiomatic, defensively written and unusually well documented at module level: invariants, ADR references and finding ids sit next to the code they constrain.

Error handling is disciplined:

* typed errors at every crate boundary;
* fail-closed choices in the security-relevant places, such as quarantine, seq replay and the role-based voice strip. The strip's blind spots are SEC-201 and SEC-212.

Test depth is high: about 887 automated tests across the Rust workspace, the Tauri crate and the two web apps, plus emulator suites.

The debt is concentrated in the API crate: duplication, anyhow, and per-row query patterns. It is the expected debt of fast parallel delivery, and none of it is architectural.

**Pilot go/no-go (code standpoint): conditional GO** for a single-instance pilot of a few servers and fewer than 100 players, under these conditions:

1. **Before the pilot:**
   * Fix **M-1**, or at minimum raise `CSL_DB_MAX_CONNECTIONS` to 30 or more and load-test 20 concurrent upload creates with induced R2 latency.
   * Fix **M-2**, so the verifier and SEC-006 paths are proven in CI.
2. **Before the pilot, or accepted in writing by the lead:**
   * **M-3**, the ADR-0012 leak window. It is small but a policy promise.
   * **M-4**, editors blind to verification state.
   * From security round 2, I concur with Agent 11 that **SEC-201** (voice in uploads) and **SEC-202** (live staff feed) must be fixed before a tournament pilot. **SEC-203** (desktop lockfile advisories) must be fixed before the first public build. They are not re-ranked here, but the GO depends on them too.
3. **Track during the pilot:**
   * m-1 (ingest latency: measure it);
   * m-4 (verifier liveness: alert on old `pending`);
   * m-7 (indexes);
   * m-16 (desktop quarantine UX).

The Windows capture and audio paths (m-19 to m-22) cannot be judged from this container. Their go/no-go rests on the hardware matrix in BENCHMARKS.md and TESTING.md, not on this review.

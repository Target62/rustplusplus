# Testing

Owner: Agent 12 (QA). Results are consolidated by the lead after independent verification.

## Environments
* Linux dev container: unit + integration tests, Postgres 16 (`pg_ctlcluster 16 main start`),
  S3 emulator (moto server via `tools/qa`), ffmpeg/ffprobe for media validation.
  Test DB: `postgres://postgres:postgres@localhost:5432/csl_test` (created by `tools/qa`).
* Windows CI (GitHub Actions `windows-latest`): build, Windows-only unit tests, WGC/MF smoke
  tests where a GPU/session is available (hosted runners have no hardware encoders — software
  MFT path only).
* Hardware matrix (manual, P4): NVIDIA RTX, AMD RX, Intel Arc/iGPU.

## Results log
| Date | Scope | Command | Result | Verified by |
|---|---|---|---|---|
| 2026-12-06 | csl-contracts | `cargo test -p csl-contracts` | 6 passed | Lead |
| 2026-12-06 | Workspace (all crates, Postgres-backed API tests) | `cargo test --workspace` after T2.0 | 403 passed, 0 failed, 11 ignored | Lead |
| 2026-12-06 | Desktop UI | `pnpm test` (apps/desktop) | 112 passed | Lead |
| 2026-12-06 | Admin UI | `pnpm test` (apps/admin) | 85 passed | Lead |
| 2026-12-06 | Storage/uploader vs S3 emulator | `run-emulator-tests.sh`, uploader e2e_moto | 6 + 1 passed | Lead |
| 2026-12-06 | Audio 4 h drift sim | `cargo test --release -p csl-audio -- --include-ignored` | 45 passed | Lead |

### 2026-12-06 — lead re-verification after T2.1a + T2.2b merges (HEAD 817e64b)
* `cargo fmt --all --check` OK; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `cargo test --workspace` (Postgres 16 csl_test, moto S3 at 127.0.0.1:5121): **472 passed, 0 failed, 10 ignored**.
  Includes `services/api/tests/security_round1.rs` (SEC-001/005/006/007/008/009 regressions) and
  `r2_storage::register_upload_complete_against_s3_emulator` (ran, not skipped).
* `cargo test -p csl-capture --features dev-synthetic`: 55 lib + 1 bin + 5 stdio passed; `cargo test -p csl-audio`: 48 passed.
* `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets`: OK.
* Not verifiable here: Windows runtime (WGC/MF/WASAPI, minidumps), MF AAC priming on hardware, live R2/Steam.

### 2026-12-06 — lead re-verification T2.7a admin rebrand
* `apps/admin`: pnpm install/typecheck/lint OK; vitest **181 passed (15 files)**; build OK; check-no-fixtures clean. Screenshots 01/02/18 reviewed.

### 2026-12-06 — lead re-verification T2.1b/T2.3 desktop integration (merge of 287af57)
* `apps/desktop`: lint OK; vitest **126 passed (11 files)**; `pnpm build` OK; check-prod-bundle: no dev fixture data.
* `apps/desktop/src-tauri`: fmt OK, clippy `-D warnings` clean, `cargo test` **48 lib + 2 fixture tests passed** (incl. e2e against dev-synthetic csl-recorder).
* Not verifiable here: named pipe, NSIS hooks, encoder/device enumeration on real Windows.

### 2026-12-06 — lead re-verification after T2.8 merge (F-19 map, F-25)
* fmt OK; clippy `-D warnings` clean; `cargo test --workspace` (PG 16 + moto): **485 passed, 0 failed, 10 ignored**; both S3-emulator tests ran (not skipped).

### 2026-12-06 — lead re-run of T2.6 e2e on HEAD (after T2.8)
* First run on HEAD failed as expected: T2.8's MP4 sniff rejected the e2e's random payload (`not_mp4`).
  Fixed test-side: `e2e_support::clip_bytes` now emits a valid `ftyp`+`mdat` prefix.
* `CSL_QA_VENV=~/.moto-venv tools/qa/e2e.sh`: **1 passed (60.5 s)**; precision/recall 1.0000 for clutch,
  match_win, multi_kill, round_win, team_wipe (9 matches, 100 highlights); findings reproduced: 1 (QA-E2E-01 → F-27).

### 2026-12-06 — lead verification T2.10 (F-29/F-30)
* fmt OK; clippy (csl-telemetry, csl-highlights) clean; `cargo test -p csl-telemetry -p csl-highlights -p csl-integration-tests`: **163 passed, 0 failed**. Agent's full-workspace run: 492 passed, 0 failed.

### 2026-12-06 — lead verification T2.7b desktop rebrand
* `apps/desktop`: typecheck/lint OK; vitest **142 passed (14 files)**; build OK + prod-bundle check clean; `pnpm a11y` no serious/critical axe violations; csl-tokens.css byte-identical to admin.
* `src-tauri`: clippy `-D warnings` clean; `cargo test` **50 passed**. Screenshots 01/08/09/27 reviewed.

### 2026-12-06 — lead verification after T2.9 merge (F-27 sha256 verifier, F-31 revocation)
* fmt OK; clippy clean; `cargo test --workspace` (PG 16 + moto): **502 passed, 0 failed, 8 ignored**.
* `tools/qa/e2e.sh`: 1 passed (57.6 s); revoked socket Goodbye after **0.0 s** (was up to 60 s). QA-E2E-01 still printed by the e2e until F-39 updates it (service-level tests t29_backend.rs / r2_storage.rs cover quarantine).

### 2026-12-06 — lead verification T2.11 uploader (F-35)
* fmt OK; clippy (csl-uploader) clean; `cargo test -p csl-uploader` with moto: unit 14, e2e_memory 10, e2e_moto 1 (ran), e2e_reasons 4 — **all passed**.

### CI (T2.14, 2026-12-07)
* `rust-linux`: moto started before `cargo test --workspace`; `CSL_REQUIRE_S3=1` turns S3-test skips into failures; storage/uploader emulator step fails on any `SKIP` marker.
* `e2e`: `tools/qa/e2e.sh --strict` (PG 16 service + cached moto/botocore venv); part of `ci-ok`.
* `rust-windows`: also `cargo check`/`clippy --target x86_64-pc-windows-msvc` for apps/desktop/src-tauri (real csl-recorder.exe staged as sidecar).
* `security` (blocking): cargo-audit + cargo-deny for root and desktop locks (`.github/deny-desktop.toml`, no ignores), `pnpm audit --prod` for both apps. Expected red until the desktop lock update (T2.13c, SEC-203).
* `lint-meta`: `.github/scripts/check-updater-config.sh` (SEC-216).
* Local: actionlint clean; e2e.sh --strict 1 passed (56.5 s, 0 findings); root audit/deny clean; desktop lock: 4 advisories (RUSTSEC-2026-0459/-0009/-0194/-0195).

### 2026-12-07 — lead verification after T2.13a merge (+ CSL_REQUIRE_E2E fix)
* fmt OK; clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace` (PG 16 + moto): **529 passed, 0 failed, 9 ignored** (e2e skipped cleanly without CSL_REQUIRE_E2E).
* `tools/qa/e2e.sh --strict`: 1 passed (57.7 s), findings 0; ADR-0012a: staff 0 mid-round / 9 at round end; GDPR delete leaves 0 highlight rows.

### 2026-12-07 — lead verification T2.12 (upload reasons, quarantine UX, drift guards)
* `apps/admin`: typecheck/lint OK; vitest **197 passed** (incl. `fixturesSync.test.ts` drift guard vs golden fixtures); build + check-no-fixtures clean; a11y 0 violations.
* `apps/desktop`: typecheck/lint OK; vitest **314 passed** (incl. `goldenContracts.node.test.ts`, 148 golden files vs contracts.ts); build + prod-bundle check clean; a11y no serious/critical.
* `apps/desktop/src-tauri`: clippy clean; `cargo test` **53 + 2 passed**.
* Contract drift guards: admin needs `pnpm fixtures:sync` whenever golden fixtures change; desktop must classify each new golden fixture.

## 2026-12-07 — lead verification T2.13b (recorder/audio round-2) merge

Merged `worktree-agent-a0439455920c7ba6b` plus lead fixes 2874aad (desktop core literals) and c9d418b (TS mirrors of
`AudioTrackInfo.sources`, regenerated desktop fixtures, admin `fixtures:sync`).

- `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --workspace` (PG 16 + moto): 548 passed, 0 failed, 8 ignored (sec2_206 now runs).
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets`: OK.
- `tools/qa/e2e.sh --strict`: `findings reproduced: 0`, 1 passed.
- Desktop core: clippy clean; `cargo test`: 53 passed; fixtures 2 passed (after `pnpm fixtures`).
- Desktop: typecheck OK, lint OK, prettier OK, `Tests 316 passed (316)`.
- Admin: typecheck OK, lint OK, prettier OK, `Tests 197 passed (197)`.
- Drift guards caught the new field as designed (9 desktop failures before the TS mirror was added).
- Not verified here: Windows pipe peer check, drive/junction checks (hardware checklist 27–31).

## 2026-12-07 — lead verification T2.15 (backend follow-ups) merge

Merged `worktree-agent-a3b266454fde67130` (40e3209..4e6cd72) on top of T2.13b; lead commit 58efa80 (report + env.example).

- `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `CSL_REQUIRE_S3=1 cargo test --workspace` (PG 16 + moto :5121): 568 passed, 0 failed, 8 ignored.
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`: OK.
- `tools/qa/e2e.sh --strict`: 1 passed, `findings reproduced: 0`.
- Desktop core `cargo check --tests`: OK.
- Admin: typecheck OK, `Tests 197 passed (197)`, build OK. Desktop: typecheck OK, `Tests 316 passed (316)`, build OK.

## 2026-12-07 — lead verification T2.13c (desktop round-2 + installer), T2.19 (admin), T2.17 (backend)

T2.13c merged at 3365081, T2.19 merged, T2.17 merged, plus lead commit 6071b7c (admin shows `contains_private_audio`, `maintenance_job_panics`).

- Desktop (after T2.13c): typecheck, lint OK; `Test Files 19 passed (19)`, `Tests 339 passed (339)`; build OK (no dev fixtures in the bundle); a11y: no serious or critical violations.
- Desktop core: fmt and clippy clean; `cargo test` 70 passed + fixtures 2 passed; `cargo audit`: 0 vulnerabilities, 4 allowed warnings (chrono RUSTSEC-2026-0543, zbus_names/zvariant/zvariant_derive RUSTSEC-2026-0371/0370/0372; no fixed release); `cargo deny … check advisories licenses bans sources`: all ok; `check-updater-config.sh`: OK; `security_round2`: 8 passed.
- Admin (T2.19 + lead additions): typecheck, lint OK; `Tests 231 passed (231)`; build clean; a11y 0 violations.
- Workspace after T2.17: fmt and clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace` 572 passed, 0 failed, 8 ignored; Windows-target check OK; `e2e.sh --strict` 1 passed, `findings reproduced: 0`; desktop core `cargo check --tests` OK; admin 231 passed and build OK; desktop 339 passed and build OK.
- Not verified here: NSIS pages, Apps & features publisher, `GetNamedPipeServerProcessId` and local-drive checks (Windows hardware / CI `rust-windows`).

## 2026-12-07 — lead verification T2.16 (uploader) + T2.18 (highlights)

Merged T2.16 (04dd4be..1af5946) plus lead fix (desktop test literals for `next_retry_at` and `UploadFailure` fields) and T2.18 (9435b76..2b3f15b).

- `cargo fmt --all --check`: clean; `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `CSL_REQUIRE_S3=1 cargo test --workspace` (PG 16 + moto): 608 passed, 0 failed, 11 ignored.
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`: OK.
- `tools/qa/e2e.sh --strict`: 1 passed, `findings reproduced: 0`.
- Desktop core: clippy clean, `cargo test` 70 passed + fixtures 2 passed; `cargo check --tests` OK.
- Admin `Tests 231 passed (231)`, build OK; desktop `Tests 339 passed (339)`, build OK.

## 2026-12-07 — lead verification T3.1c (security round 3), T2.22 (benchmarks), T2.21 (backend F-60)

- `cargo fmt --all --check`: clean; `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `CSL_REQUIRE_S3=1 cargo test --workspace` (PG 16 + moto): 614 passed, 0 failed, 12 ignored (new ignored: `security_round3::sec3_313_*`, known-open until T2.23).
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`: OK.
- `tools/qa/e2e.sh --strict`: 1 passed, `findings reproduced: 0`.
- `tools/perf` release build: OK (harness fixed for `EncodedPacket.sources`).
- Desktop core `cargo check --tests` OK; admin `Tests 231 passed (231)`, build OK; desktop `Tests 339 passed (339)`, build OK.

## 2026-12-07 — lead verification T2.20 (desktop F-59/SEC-302/303/312), T2.23 (SEC-301/313/309), T2.25 (admin F-62)

After T2.20 merge + lead sec3_ok_211 update:
- Workspace `CSL_REQUIRE_S3=1 cargo test --workspace`: 614 passed, 0 failed, 12 ignored; e2e --strict 1 passed, findings 0.
- Desktop: `Tests 347 passed (347)`, build OK, a11y OK; core `cargo test` 78 + 2 passed; `cargo audit` 0 vulnerabilities (4 allowed warnings); `cargo deny` all ok; updater config OK; `security_round2` 8 passed; `security_round3` 6 passed (sec3_ok_211 now asserts the desktop `compile_error!` guard and that every `allow_loopback_http` call is feature-gated).

After T2.23 merge + lead integration 868c4f4 (desktop status fixture, TS mirrors for `GameAudioMode`/`allow_system_loopback_fallback`, admin `mayContainVoice` mirrors the contract):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 628 passed, 0 failed, 11 ignored (`sec3_313` un-ignored and passing).
- Windows-target check for csl-capture/csl-audio OK; `cargo test -p csl-capture --features dev-synthetic`: 65 passed (1 ignored), 1, 6 passed.
- e2e --strict: 1 passed, `findings reproduced: 0`.
- Desktop `Tests 349 passed (349)`, build + a11y OK; core 78 + 2 passed; audit/deny/updater OK.
- Admin `Tests 234 passed (234)`, build OK.

After T2.25 merge: admin typecheck, lint OK; `Tests 242 passed (242)`; build clean; a11y every route `0 violations`.

## 2026-12-07 — lead verification T2.24 (desktop SEC-301 UI) + T2.26 (devops)

- Desktop: typecheck, lint OK; `Test Files 21 passed (21)`, `Tests 362 passed (362)`; build OK (no dev fixtures); a11y no serious/critical (incl. `home-whole-pc`, `settings-audio`).
- Desktop core: fmt and clippy clean; `cargo test` 82 passed (incl. `sec_301_*`) + fixtures 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` all ok; updater config OK; `security_round2` 8 passed.
- T2.26: `actionlint` clean; `shellcheck .github/scripts/*.sh infra/deploy/*.sh` clean; `check-release-features.sh` OK.

## 2026-12-07 — lead verification T2.29 (uploader SEC-304b/302), T2.30 (backend SEC-307/308/305 parser), T2.31, T2.28 (desktop SEC-315/310/F-63)

After T2.29/T2.30/T2.31 merges (backend + uploader):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 651 passed, 0 failed, 13 ignored; Windows-target check OK; e2e --strict 1 passed, `findings reproduced: 0`.
- Admin `Tests 244 passed (244)`, build OK; desktop `Tests 362 passed (362)`, build OK; desktop core 82 + 2 passed.

After T2.28 merge + lead 7165aba (behavioural pins for SEC-304(b)/SEC-310):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 653 passed, 0 failed, 11 ignored; Windows-target check OK; e2e --strict 1 passed, `findings reproduced: 0`.
- Admin `Tests 244 passed (244)`, build OK.
- Desktop typecheck, lint OK; `Test Files 21 passed (21)`, `Tests 370 passed (370)`; build OK (no dev fixtures); a11y no serious/critical.
- Desktop core fmt/clippy clean; `cargo test` 88 passed + fixtures 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` advisories/bans/licenses/sources ok; updater config OK; `security_round2` 8 passed; `security_round3` 16 passed, 0 ignored.

## 2026-12-07 — lead verification T2.32-T2.39 (SEC-305 wiring F-65/F-66/F-67, P-H4, SEC-304c, F-56)

After merging T2.32 (contracts), T2.33 (storage tap, uploader guard), F-56, T2.35 (backend file audio check), T2.37 (admin), T2.38 (desktop):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 671 passed, 0 failed, 11 ignored; e2e --strict 1 passed, `findings reproduced: 0`.
- Admin `Tests 272 passed (272)`, build OK; desktop `Tests 389 passed (389)`, build, a11y OK; core 88 + 2 passed; audit/deny/updater OK; `security_round2` 8, `security_round3` 16 passed.
- `.github/scripts/assert-release-guard.sh`: OK (release builds of csl-uploader and the desktop with `dev-loopback` are both rejected).

After merging T2.36 (capture vocabulary + latency histogram) and T2.39 (non-faststart scan, recheck CLI) + lead sec3_301 rewrite:
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 688 passed, 0 failed, 12 ignored; Windows-target check for csl-capture/csl-audio OK; e2e --strict 1 passed, `findings reproduced: 0`.
- `cargo test -p csl-capture --features dev-synthetic`: 74 passed (2 ignored), 1, 6 passed.
- Admin `Tests 272 passed (272)`, build OK. Desktop typecheck, lint OK; `Tests 389 passed (389)`; build OK (no dev fixtures); a11y no serious/critical; core 88 + 2 passed; updater config OK; `security_round2` 8, `security_round3` 16 passed, 0 ignored.
- `cargo audit` (desktop) flagged RUSTSEC-2026-0649 (serde_json RawValue, published 2026-12-06). Lead bumped serde_json 1.0.155/1.0.156 → 1.0.157 in the root, desktop and tools/perf locks; then `cargo audit` root and desktop: 0 vulnerabilities; desktop `cargo deny`: all ok; root `cargo deny check`: all ok; desktop core `cargo test` 88 passed; contracts + integration tests 146 passed.
- Known: `cargo check --target x86_64-pc-windows-msvc -p csl-telemetry` (and `-p csl-uploader`) cannot build `aws-lc-sys` in the Linux container (no Windows C toolchain) → F-69.

Note (review R-13, T2.44): `cargo test --release -p csl-uploader` (and `cargo test --release --workspace`) is unsupported: the crate's self dev-dependency enables `dev-loopback` for its tests, and the release guard (`build.rs` + `compile_error!`) refuses that feature in any release-profile build. Run uploader tests in the dev profile only. Release guard re-checked after T2.44: `cargo build --release -p csl-uploader --features dev-loopback` fails with the guard message.

## 2026-12-07 — lead verification after T2.42-T2.54 (review fixes, monitoring credential, refresh fixes)

After merging T2.42/T2.43/T2.44 (review fixes), T2.46 (monitoring credential backend), T2.49 (desktop token store), T2.50 (admin cross-tab refresh):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace`: 717 passed, 0 failed, 12 ignored; Windows-target check OK.
- e2e --strict in that run: `findings reproduced: 0` but `1 failed` after 13 s. Cause: an agent's e2e run overlapped and both use the default DB `csl_qa_e2e` / moto port 5131 (the agent saw the same once). Rerun alone: `1 passed`, `findings reproduced: 0`. Isolation fix → F-72 (T2.56).
- Admin `Tests 291 passed (291)`, build OK, a11y 0 violations on every page (incl. telemetry, tournaments). Desktop `Tests 390 passed (390)`, build, a11y OK; core 94 + 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` all ok; updater config OK; `security_round2` 8, `security_round3` 16 passed.
- `infra/deploy/poll-admin-alerts.sh --self-test`: 8 cases, self-test passed; `shellcheck infra/deploy/*.sh` clean.

After merging T2.48 (family re-read after the token lock; no-store) and T2.53 (admin monitoring page), plus lead `no_store` on the monitoring-credential routes: `cargo test -p csl-api` 225 passed, 0 failed (PG + moto); admin typecheck OK, `Tests 306 passed (306)`.

Note (F-72, T2.56): `tools/qa/e2e.sh` and `verify-all.sh` are now safe to run concurrently (separate worktrees): each run uses its own database `csl_qa_<run>_<pid>_<epoch>_<rnd>` (dropped at exit; stale ones from dead pids are pruned after 6 h) and its own free moto port; `CSL_QA_E2E_DB` / `CSL_QA_E2E_PORT` / `CSL_QA_S3_PORT` override both. Agent proof: two concurrent `e2e.sh --strict` runs both `1 passed`, `findings reproduced: 0`.

## 2026-12-07 — lead verification after T2.55-T2.60 (ADR-0017 retry window, follow-ups, env reference)

After merging T2.55 (ADR-0017 refresh retry window, default `CSL_REFRESH_GRACE_S=0`) and T2.57 (Agent 11 implementation review: approve):
- fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace` (PG16 + moto): **755 passed, 0 failed, 12 ignored**; Windows-target check for csl-capture/csl-audio OK; desktop `cargo check` OK.
- `tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `test result: ok. 1 passed; 0 failed` (57.39 s; runs with G=0).
- Admin `Tests 306 passed (306)`, build OK. Desktop typecheck/lint OK, `Tests 390 passed (390)`, build OK, no dev fixture data in the bundle, no serious/critical axe violations; desktop core 94 + 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` advisories/bans/licenses/sources ok; updater config OK; security_round2 8 passed; security_round3 16 passed.

After merging T2.58 (F-73 two deterministic tests for the successor `FOR SHARE` lock order, mutation-checked; F-74 epoch keys unusable 2G after their draw, idle tick `clamp(G/4, 1, 5)` s; process-wide log capture fixes a pre-existing ~1-in-4 flake of `no_token_material_in_logs_or_audit_rows`): fmt/clippy clean; `cargo test -p csl-api` **264 passed, 0 failed, 1 ignored** (agent: `t255_refresh_window` 31 passed, 8 consecutive runs).

After merging T2.59/T2.60 (runbook gate, env.example): `infra/deploy/check-env-reference.sh` → `env reference is in sync (71 variables)` (it failed before with 23 undocumented variables; it runs in CI).

After merging T2.63 (admin F-09d), T2.65 (crash folder), T2.66 (e2e placeholders removed) and the lead's F-80 (`forbid(unsafe_code)` in five crates): admin typecheck/lint OK, `Tests 315 passed (315)`, build OK (agent: a11y 0 violations); `cargo test` for contracts/highlights/telemetry/storage/uploader 248 passed, 0 failed; csl-integration-tests clippy clean; `tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `1 passed; 0 failed` (57.74 s).

After merging T2.64 (F-77 upload reaper, 7 new tests in `services/api/tests/f77_upload_reaper.rs`): fmt/clippy clean; `cargo test -p csl-api` (moto 5121) **271 passed, 0 failed, 1 ignored**; `check-env-reference.sh` → `in sync (74 variables)`.

After merging T2.67 (desktop F-81 crash folder, P-H6 replay estimate): desktop typecheck/lint OK, `Test Files 23 passed (23)`, `Tests 405 passed (405)`, no dev fixture data in the bundle, no serious/critical axe violations (15 pages); desktop core fmt/clippy clean, `97 passed` + fixtures 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` ok; updater config OK; security_round2 8 passed.

T2.71 (P-RERUN, Agent 10): H1 telemetry ingest medians 8648 / 15248 / 17385 / 14228 events/s (1x1x500, 4x4x500, 16x16x500, 16x16x100; 3 runs each, ranges in BENCHMARKS.md), H2 admin queue p50 1.5-5.3 ms at 1 in flight, H8 idle Home 0.8 % of a core in headless Chromium; all reproduce the earlier "after" figures. `cpusplit.sh` self-check passes; tools/perf fmt/clippy and shellcheck clean.

## 2026-12-07 — lead full verification after T2.58-T2.74 (HEAD 35fbc5f)

fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test --workspace` (PG16 + moto): **765 passed, 0 failed, 8 ignored** (ignored down from 12: the four e2e placeholders were removed in T2.66); Windows-target check OK; `tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `1 passed` (56.07 s); desktop `cargo check` OK. Admin `Tests 315 passed (315)`, build OK. Desktop typecheck/lint OK, `Tests 405 passed (405)`, build OK, no dev fixtures in the bundle, no serious/critical axe violations; desktop core 97 + 2 passed; `cargo audit` 0 vulnerabilities; `cargo deny` ok; updater config OK; security_round2 8 passed; security_round3 16 passed.

After merging T2.75 (csl-clock, packet arena) and T2.76 (event-driven audio engine): fmt/clippy clean; `cargo test -p csl-clock -p csl-capture -p csl-audio` 152 passed, 0 failed, 3 ignored; Windows-target check and clippy for csl-capture/csl-audio/csl-clock clean; desktop `cargo check` OK. The Windows code paths are type-checked only.

After merging T2.78 (F-84): `t278_gin_fastupdate` failed on the lead's warm target directory (reloptions empty) because `sqlx::migrate!` embeds the migrations at compile time and nothing told cargo to rebuild when a migration file was added. Fixed by `services/api/build.rs` (`cargo:rerun-if-changed=migrations`); the test then passed (1 passed), clippy clean. Clean builds (CI) were not affected, but a warm dev or cached CI target could have run stale migrations.

After merging T2.79 (admin T77-01/12): admin typecheck/lint OK, `Tests 318 passed (318)`, build OK. After merging T2.80 (reaper race/backoff, key ticker task): fmt/clippy clean, `cargo test -p csl-api` (moto 5121) **278 passed, 0 failed, 1 ignored**; `check-env-reference.sh` in sync (75 variables). T2.81 (Agent 10): replay ring with PacketArena 1.02-1.06x RSS/payload (3 runs per profile, deterministic to 0.0002; allocated worst case 1.117x); Vec mode reproduces T3.2. Lead T77-06/07: `bytes >= 1.7`, arena docs; `cargo test -p csl-capture --lib arena` 3 passed, clippy clean.

After merging T2.82 (desktop replay factor 1.02-1.12x, installed-RAM check): desktop typecheck/lint OK, `Tests 415 passed (415)`, build OK, no dev fixtures in the bundle, no serious/critical axe violations; desktop core fmt/clippy clean, `100 passed` + fixtures 2 passed; `cargo audit` 0 vulnerabilities (569 crates); `cargo deny` ok; updater config OK; security_round2 8 passed. The Windows `GlobalMemoryStatusEx` path is type-checked only.

After merging T2.83 (env reference scans linked crates) and T2.85 (ObjectHead.last_modified, reaper stale-object rule): `check-env-reference.sh` in sync (75 variables, 5 source roots); installer branding tests 4 passed; security_round3 16 passed; fmt/clippy clean; `cargo test -p csl-storage -p csl-api` (moto 5121) **326 passed, 0 failed, 1 ignored**.

After merging T2.84 (audio wake granularity, emission-lateness stats, stop tests 500 ms; agent: 10/10 loop runs of the csl-audio suite passed): fmt/clippy clean; `cargo test -p csl-audio -p csl-capture` 152 passed, 0 failed, 3 ignored; Windows-target check OK; desktop `cargo check` OK.

After merging T2.86 (ADR-0018 phase 0) and T2.88 (ops docs): `check-env-reference.sh` in sync (77 variables); fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (PG16, moto 5121) **294 passed, 0 failed, 1 ignored** (11 new `adr0018_phase0` integration tests, 1 CLI test, 2 unit tests). Agent: `tools/qa/e2e.sh --strict` findings reproduced: 0.

After merging T2.90 (F-03d multi voice app capture; agent: csl-audio 80 passed 5/5 loop runs, 4 h two-app skew simulation within bounds): fmt/clippy clean; `cargo test -p csl-audio -p csl-capture` **164 passed, 0 failed, 3 ignored**; Windows-target check of csl-audio/csl-capture OK; desktop `cargo check` OK. Windows WASAPI glue not run on hardware (checklist step 14).

After merging T2.89 (ADR-0018 phase 1a), T2.91 (desktop voice apps help; agent: desktop 416 passed, a11y OK) and T2.92 (audio feed stop summary; agent: csl-capture 80 passed): fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **329 passed, 0 failed, 1 ignored**; `adr0018_phase1a` 3/3 extra runs 29 passed; `tools/qa/e2e.sh --strict` findings reproduced: 0.

After merging T2.93 (ADR-0018 phase 1b) and T2.94 (Agent 11 review; 2 ignored demo tests): fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **352 passed, 0 failed, 3 ignored** (1 doctest + the R94-01/R94-02 demo tests); `adr0018_phase1b` 3/3 extra runs 23 passed; `tools/qa/e2e.sh --strict` findings reproduced: 0; env reference in sync (77).

After merging T2.95 (R94 review fixes) and T2.96 (ADR-0018 amendment): fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **358 passed, 0 failed, 1 ignored** (doctest; R94-01/02 demo tests now active and passing); `adr0018_phase1a` 3/3 extra runs 29 passed; `adr0018_review_t294` 5 passed (67 s); `tools/qa/e2e.sh --strict` findings reproduced: 0. Agent loops: phase1a 10/10, phase1b 5/5, review 5/5.

After merging T2.98 (R97-01 cancel-safe BusTx, R97-02, R97-06, R97-07 log) and T2.99 (ADR-0018 amendment): fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **365 passed, 0 failed, 1 ignored** (doctest only; all R94/R97 demo tests active); `adr0018_review_t297` 3/3 runs 4 passed, `adr0018_t298` 3/3 runs 3 passed; `tools/qa/e2e.sh --strict` findings reproduced: 0. R97-01 release blocker closed.

After merging T2.100 (ADR-0018 phase 2a): fmt/clippy clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **391 passed, 0 failed, 1 ignored** (doctest); `adr0018_phase2a` 3/3 extra runs 23 passed; `tools/qa/e2e.sh --strict` findings reproduced: 0. Agent loops: phase2a 5/5, phase1a 3/3, phase1b 3/3.

After merging T2.101 (cluster health contract), T2.102 (review), T2.103 (ADR amendment) and T2.104 (ADR-0018 phase 2b; `serve` runs postgres mode): full verification. fmt/clippy clean; `cargo test --workspace` (PG16, moto 5121) **977 passed, 0 failed, 8 ignored**; Windows-target check OK; `tools/qa/e2e.sh --strict` findings reproduced: 0; desktop `cargo check --tests` OK; admin typecheck/build OK, **318 passed**; desktop typecheck/build OK, **416 passed**; env reference in sync (77). Agent loops: phase1a/2a/2b/2b_fenced/2b_engine/2b_serve/review_t2102 5/5 each.

After merging T2.107 (R105 fixes; release build fixed) and T2.108 (CI release gate): full verification. fmt/clippy clean; `cargo test --workspace` **981 passed, 0 failed, 8 ignored**; `cargo build --release -p csl-api` OK (R105-01 closed); e2e findings reproduced: 0; admin **318 passed**, desktop **416 passed**, both build; `adr0018_phase2b_fenced` 3/3 runs 8 passed. **Found:** `cargo check --release --workspace --all-targets --locked` (the new CI step) fails: csl-uploader's self dev-dependency enables the dev-only `dev-loopback` feature, whose build guard refuses release; CI step fix ▶ T2.111.

After merging T2.111: the CI release steps run clean locally: `cargo check --release --workspace --locked` and `cargo check --release --locked -p csl-api --all-targets` (no errors).

After merging T2.109 (fenced row-error test log capture made process-wide): `adr0018_phase2b_fenced` 3/3 runs 8 passed (agent: 10/10 loop, 2 full csl-api runs 444 passed).

After merging T2.112/T2.116 (docs, contract doc comments) and T2.113 (R105-08, R102-10, services/api docs): fmt/clippy clean; release check of csl-api (all targets) clean; `CSL_REQUIRE_S3=1 cargo test -p csl-api` (moto 5121) **446 passed, 0 failed, 1 ignored** (doctest). Note: the R105-08 test shows the new ordering is safe but cannot reproduce the old ordering (its pause hook sits after the moved step).

# Agent 13 - DevOps and Distribution

## 2026-12-06 - T2.5 CI/CD (round 1)

### Tasks completed
* CI workflow (`ci.yml`): rust-linux, rust-windows, web (desktop/admin, guarded), desktop-check
  (guarded), plugin compile, security, lint-meta, aggregate `ci-ok`.
* Release workflow (`release.yml`) and channel manifest workflow (`update-channels.yml`).
* Backend container: `services/api/Dockerfile` + `Dockerfile.dockerignore`.
* `infra/deploy/`: README with decision matrix / migrations / backups, compose + Caddy, Fly example,
  env reference + drift check, backup script.
* `docs/release/`: `ci-cd.md`, `versioning.md`, `release-checklist.md`, `updates-and-rollback.md`,
  `crash-reporting.md`, `code-signing.md`, `tauri-bundle-config.md`.

### Files
`.github/workflows/{ci,release,update-channels}.yml`, `.github/dependabot.yml`, `.github/deny.toml`,
`.github/scripts/{fetch-plugin-refs,compile-plugin,sync-version,release-attach}.sh`,
`services/api/Dockerfile`, `services/api/Dockerfile.dockerignore`,
`infra/deploy/*`, `docs/release/*`, this file.

### Validation performed (Linux container)
| Check | Result |
|---|---|
| `actionlint` 1.7.12 on all three workflows (includes shellcheck on `run:` blocks) | clean |
| `shellcheck` on `.github/scripts/*.sh`, `infra/deploy/*.sh` | clean |
| `hadolint` on `services/api/Dockerfile` | clean (two documented `DL3008` ignores) |
| `docker compose config` on `docker-compose.prod.yml` with `env.example` | valid |
| TOML parse of `fly.toml.example`, `deny.toml` | valid |
| `infra/deploy/check-env-reference.sh` | in sync (25 variables) |
| `sync-version.sh --check --expect v0.1.0` / `v0.2.0` | passes / fails as intended |

### NOT validated (needs a real GitHub run / Docker daemon / Windows)
* Every workflow job has never executed. In particular: the `plugin` job (SteamCMD + Oxide.Rust
  asset names are guesses, hence advisory until `CSL_PLUGIN_JOB_BLOCKING=true`), `rust-windows`
  (first link of Windows-only code; tests needing devices may need `skip` handling), `release.yml`
  (tauri-action inputs, `--config` override merge, signing steps), `cargo deny` config schema.
* `docker build` (no daemon here): cargo-chef flow, the `apps/admin/dis[t]` optional-COPY idiom, base
  image tag `rust:1.97-slim-bookworm`.
* NSIS hook snippet and updater channel logic (documents only).

### Outstanding issues
1. Backend release binary cannot start until `R2Store` is wired in `build_store()` (Agent 08/06).
2. The backend does not serve the admin SPA; image sets `CSL_ADMIN_DIR=/srv/admin` as the proposed contract.
3. Hosting provider undecided; code-signing credential and updater key pair do not exist.
4. Action versions are major tags, not SHAs (see `ci-cd.md`).

### Dependencies on other agents / proposed changes
* **Lead (root files):** add `/apps/desktop/src-tauri/binaries/` to `.gitignore`; apply
  `docs/release/tauri-bundle-config.md` to `tauri.conf.json` once the desktop agent merges; add
  `externalBin` placeholder handling if `desktop-check` complains; create branch protection requiring
  `ci-ok`; set secrets/variables from `ci-cd.md`; decide hosting (ADR).
* **Desktop (07):** scripts `typecheck`/`test`/`build`(/`lint`); `packageManager` field in
  package.json; sidecar spawning + updater channel setting; no update while recording; crash-folder UI.
* **Admin (09):** same pnpm scripts; `dist/` is the artifact consumed by the Docker build.
* **Backend (08):** serve `CSL_ADMIN_DIR` under `/admin`; `migrate` subcommand; wire R2; optional
  `GET /version` and `POST /v1/crash-reports` (design in `crash-reporting.md`).
* **Recording (02):** crash handler / minidump writer, version resource for `csl-recorder.exe`,
  device-less test skips on hosted Windows runners.
* **QA (12):** Windows tests must skip, not fail, without GPU/audio endpoints.

### Recommended next steps
1. Push the branch, watch the first CI run, fix the unavoidable first-run issues listed above.
2. Make `ci-ok` the required check; flip `security` and `plugin` to blocking after a clean baseline.
3. Choose hosting and signing path; dry-run `release.yml` with a `v0.1.0-beta.1` tag on an unsigned build.

## 2026-12-07 - T2.14 CI hardening (M-2, m-14, SEC-203 CI part, SEC-216)

### Tasks completed
* **M-2**: `rust-linux` starts moto before `cargo test --workspace` (venv cached), job env
  `CSL_REQUIRE_S3=1`; storage/uploader emulator step now tees output and fails on any `SKIP`
  marker; new job `e2e` runs `tools/qa/e2e.sh --strict` (PG 16 service, moto+botocore venv, cargo
  cache) and is in `ci-ok`. `e2e.sh --strict` also exports `CSL_REQUIRE_S3=1`.
* **m-14**: `rust-windows` builds the desktop frontend and runs `cargo check` and `cargo clippy
  --all-targets --target x86_64-pc-windows-msvc` in `apps/desktop/src-tauri`. externalBin: the real
  `csl-recorder.exe` built earlier in the same job is staged as
  `binaries/csl-recorder-x86_64-pc-windows-msvc.exe` (as release.yml does); no placeholder on
  Windows. Linux `desktop-check` keeps its empty placeholder.
* **SEC-203 (CI)**: `security` job is blocking and covers both locks: `cargo audit` (desktop run
  from `apps/desktop/src-tauri` so the root `.cargo/audit.toml` ignores are not applied),
  `cargo deny ... advisories licenses bans sources` for root and desktop (new
  `.github/deny-desktop.toml`: no ignores, `licenses` with MPL-2.0 and Apache-2.0 WITH
  LLVM-exception added), `pnpm audit --prod` for both apps. RUSTSEC-2026-0459 ignore reason in
  `deny.toml` and `.cargo/audit.toml` corrected to "root lock only".
* **SEC-216**: new `.github/scripts/check-updater-config.sh` (in `lint-meta`): fails if
  `tauri-plugin-updater` is linked with an empty pubkey, an endpoint is not https, or
  `dangerousInsecureTransportProtocol` is set. Negative cases verified in a scratch tree.
* Docs: `docs/release/ci.md` (new), job map in `docs/release/ci-cd.md` updated.

### Files created / modified
Created: `.github/deny-desktop.toml`, `.github/scripts/check-updater-config.sh`,
`docs/release/ci.md`. Modified: `.github/workflows/ci.yml`, `deny.toml`, `.cargo/audit.toml`,
`tools/qa/e2e.sh` (exports `CSL_REQUIRE_S3=1` under `--strict`), `docs/release/ci-cd.md`.
Test-side change (outside my paths, minimal, env-gated): `services/api/tests/r2_storage.rs` and
`tests/integration/tests/e2e_server_pipeline.rs` now fail instead of printing SKIP when
`CSL_REQUIRE_S3` is set. Unset (default) behaviour is unchanged. Owners 08/12 please review.

### Tests performed
* `actionlint`: clean (exit 0). `shellcheck .github/scripts/*.sh tools/qa/*.sh
  crates/csl-storage/tests/run-emulator-tests.sh infra/deploy/*.sh` (the CI step's file set): exit 0.
* Guard: `CSL_REQUIRE_S3=1` without endpoint: `r2_storage` -> `test result: FAILED. 0 passed; 1
  failed`. With moto: `cargo test -p csl-api --test r2_storage -p csl-storage --test s3_emulator
  -p csl-uploader --tests` all `test result: ok` (no SKIP), also with parallel threads.
* `tools/qa/e2e.sh --strict` (local PG 16 + moto): `findings reproduced: 0`, `test result: ok. 1
  passed; 0 failed ... finished in 56.52s`, rc=0.
* `cargo audit --file Cargo.lock` (root): clean. `cargo deny --config deny.toml check advisories
  licenses bans sources`: `advisories ok, bans ok, licenses ok, sources ok`.
* Desktop lock (from `apps/desktop/src-tauri`): `error: 4 vulnerabilities found!` (RUSTSEC-2026-0459
  libsqlite3-sys 0.30.1, -0009 time 0.3.45, -0194/-0195 quick-xml 0.38.4) + 4 unmaintained warnings.
  `cargo deny --manifest-path ... --config .github/deny-desktop.toml`: `advisories FAILED, bans ok,
  licenses ok, sources ok`. So the blocking `security` job is **red until T2.13c lands**.
* `pnpm audit --prod` (desktop, admin): `No known vulnerabilities found` (both).
* `check-updater-config.sh`: OK on the repo; 3 negative cases exit 1, positive case exit 0.
* `cargo fmt --all --check`, `cargo clippy -p csl-api -p csl-integration-tests --tests -D warnings`: clean.
* Not run: the workflow on GitHub; the Windows desktop check (no Windows runner here; the Linux
  host cannot link/compile the Windows target of the desktop crate without MSVC SDK).

### Outstanding issues
1. `security` fails until the desktop lock is updated (Agent 07, T2.13c). The desktop lock still
   resolves rusqlite 0.32.1 / libsqlite3-sys 0.30.1 (the root ignore reason was wrong for it).
2. First-run risks: `rust-windows` desktop steps (pnpm on Windows, tauri-build), moto venv cache.
3. MinIO leg of F-33 (signature enforcement) not done.
4. Release signing secrets are repo-level; a protected `release` environment is recommended.

### Dependencies on other agents
* **07**: T2.13c desktop lock update (`cargo update -p rusqlite --precise 0.43.x`, `-p time`
  >= 0.3.47, quick-xml fix); keep `Cargo.lock` committed.
* **08/12**: review the two `CSL_REQUIRE_S3` test-side checks.
* **Lead**: update TESTING.md CI section (jobs `e2e`, `security` blocking, `CSL_REQUIRE_S3`, local
  commands above); mark R-M2, F-33 (partly: MinIO leg open), m-14, SEC-203 CI part, SEC-216 guard
  done in TASKS.md; create repo environment `release` if desired; branch protection on `ci-ok`.

### Recommended next steps
Push and watch the first run (Windows desktop steps first); land T2.13c so `security` turns green;
add the MinIO leg.

## 2026-12-07 - T2.26 R-DEV, CSL_UPLOAD_HOSTS, F-58 alerting, F-61 installer inputs

### Tasks completed
* R-DEV: `docs/release/dev-loopback.md` (how to run `pnpm tauri dev --features dev-loopback`).
  New `.github/scripts/check-release-features.sh` (job `lint-meta`): fails on `dev-loopback` or
  `--all-features` in release.yml/update-channels.yml, on ci.yml lines that combine them with a
  bundle/release build, on `default` features enabling it, and on tauri.conf.json build hooks.
  New `.github/scripts/assert-release-guard.sh` (job `desktop-check`, Linux): requires
  `cargo check --release --features dev-loopback` to fail with the guard message.
* CSL_UPLOAD_HOSTS: `docs/release/upload-hosts.md`; `release.yml` passes repository variable
  `vars.CSL_UPLOAD_HOSTS` to the tauri-action build and a `Check CSL_UPLOAD_HOSTS` step emits a
  warning (not a failure) when empty. SEC-304 residual documented.
* F-58: `docs/release/ops-alerting.md` runbook (thresholds, actions, credential caveat, cron and
  Fly examples) and `infra/deploy/poll-admin-alerts.sh` (curl + jq, placeholders only; token via
  env, passed to curl on stdin not argv).
* F-61: `docs/release/installer-open-inputs.md` (legal entity, signing certificate, SEC-311
  written CSL confirmation; no values invented); four new unchecked items in
  `release-checklist.md` section 0; pointer in `docs/release/ci.md`.

### Files
Created: `.github/scripts/{check-release-features,assert-release-guard}.sh`,
`infra/deploy/poll-admin-alerts.sh`, `docs/release/{dev-loopback,upload-hosts,ops-alerting,installer-open-inputs}.md`.
Modified: `.github/workflows/{ci,release}.yml`, `docs/release/{ci,release-checklist}.md`, this file.

### Tests performed
* `actionlint`: clean. `shellcheck .github/scripts/*.sh infra/deploy/*.sh`: clean.
* `check-release-features.sh`: `OK` on the repo; negative cases (dev-loopback line appended to
  release.yml; `cargo tauri build --all-features` appended to ci.yml) each exit 1 with the expected error.
* `assert-release-guard.sh` run locally (webkit present; temporary dist/ and sidecar placeholder,
  throw-away CARGO_TARGET_DIR, all removed): `OK (release build with dev-loopback is rejected by the guard)`.
* `poll-admin-alerts.sh` against a local mock server: healthy -> `OK`, rc 0; 2000 s backlog + 50
  stale -> `PAGE`/`WARN` lines, rc 2; bad token -> `PAGE: cannot poll`, rc 3.
* Not run: the workflows on GitHub; the release.yml variable wiring (Windows runner).

### Outstanding issues
1. SEC-304 residual stays: `url_policy.rs` always allows `*.r2.cloudflarestorage.com`, so an
   explicit `CSL_UPLOAD_HOSTS` adds hosts but does not remove the wildcard.
2. The poller needs an admin token. Access tokens last 15 min; there is no service account today.
3. F-61 inputs are human decisions (see installer-open-inputs.md).

### Dependencies on other agents
* **07 / 05 (desktop, csl-uploader)**: when `CSL_UPLOAD_HOSTS` is non-empty at compile time, drop the
  R2 wildcard from `host_allowed` (desktop `url_policy.rs`) and the uploader policy, to close the
  SEC-304 residual. Apply the legal entity name to `bundle.copyright`/`publisher` once known.
* **08 (backend)**: a long-lived, admin-scoped, read-only monitoring credential (or documented
  refresh flow); correct the README line "service account with the admin role" and point
  "Monitoring and alert thresholds" at `docs/release/ops-alerting.md`.
* **Lead**: mark R-DEV, F-58 (alert wiring), and the doc part of F-61 done in TASKS.md (F-61 human
  inputs remain open); set the repository variable `CSL_UPLOAD_HOSTS` before the first release.

### Recommended next steps
Push and watch `desktop-check` (the guard-proof step adds one `cargo check --release` of the
desktop crate; it fails fast at the guard) and `lint-meta`.

## 2026-12-07 T2.52: alert poller and runbook on the read-only monitoring credential (ADR-0016)

### Tasks completed
* `infra/deploy/poll-admin-alerts.sh` now uses `CSL_MONITOR_TOKEN` (`csl_mon_...`) against
  `GET /v1/monitor/storage` and `/v1/monitor/telemetry`; `CSL_ADMIN_TOKEN` and the staff
  refresh-token workaround are gone. Token still goes through a header on stdin and is never printed.
* Status mapping with `curl -sS -D <hdr> -o <body> -w '%{http_code}'`: 401 page (exit 2,
  "credential rejected"), 403 page (exit 2, "wrong route"), 429 warn (exit 1; `Retry-After` is
  stored and later polls print `SKIP:` and exit 0 until it passes), other failures exit 3.
  `X-CSL-Credential-Expires-At` (Unix ms) under `EXPIRY_WARN_DAYS` (default 14) raises a warn.
* Fix found on the way: `sha256_oldest_pending_at` is Unix ms in the API (`Option<i64>`), but the old
  script fed it to `date -d`, which fails and fell back to "now", so the verifier-backlog alert never
  fired. It now handles Unix ms (and still accepts an ISO string).
* `--self-test`: a python http.server fake in a heredoc; 8 cases (below).
* `docs/release/ops-alerting.md`: Credential section rewritten (create with step-up and 1-90 days,
  max 5 active, secret store, rotation, leak response with the audit actions
  `monitoring_credential.use` / `.rejected` (also `.create` / `.revoke`), secret-scanning pattern);
  endpoints, poll-failure row, expiry row, examples and Fly commands updated. The F-67 section is untouched.
  `infra/deploy/env.example` had no poller variables, so it is unchanged.

### Tests performed
```
shellcheck infra/deploy/*.sh                              clean (no output)
infra/deploy/poll-admin-alerts.sh --self-test
ok   200 healthy (exit 0)             ok   200 expiring in 3 days (exit 1)
ok   200 backlog 40 min (exit 2)      ok   401 bad credential (exit 2)
ok   403 wrong route (exit 2)         ok   429 polling too fast (exit 1)
ok   429 backoff skips the poll (exit 0, SKIP)   ok   503 could not poll (exit 3)
self-test passed
```
The self-test also asserts that no output contains `csl_mon_`.

### Outstanding issues
* Not run against a real API (T2.46 is not merged/deployed here); the fake follows the T2.46 report
  (401/403/429 + `Retry-After`, expiry header in Unix ms).
* The `curl` create example uses bash process substitution for the header so the staff token stays off argv.

### Dependencies on other agents
* **Lead / 08**: `services/api/README.md` "Monitoring and alert thresholds" should still be pointed at
  the runbook and say "monitoring credential" (earlier request stands, now satisfiable).
* **Lead**: add the secret-scanning pattern to repo scanning config if one exists (not in `.github/` today).

### Recommended next steps
After the T2.46 deploy: create the first credential, run the poller once by hand, then retire the staff refresh token.

## 2026-12-07 — T2.59 (F-75): ADR-0017 refresh retry window runbook

### Tasks completed
* `infra/deploy/env.example`: added `CSL_REFRESH_GRACE_S=0` (active, default off) and commented
  `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP=false` ("NEVER in production"), plus commented
  `CSL_TRUSTED_PROXIES` and `CSL_CLIENT_IP_HEADER` (the gate needs them; they were undocumented).
* Runbook "Refresh retry window (ADR-0017)" in `infra/deploy/README.md` (Agent 08's gate text, with
  I-06 origin lock and concrete check commands for Caddy compose and Fly, I-05 prune must stay
  enabled, how to read the `refresh counters` log line, how to turn it off). G=0 stays the shipped
  default; the gate is per deployment and after any proxy/edge change. First-deployment checklist
  item 9 added. Linked from `docs/release/ops-alerting.md` (new short section).
* Checked `docker-compose.prod.yml` and `fly.toml.example`: neither publishes the API port (compose:
  `api` has no `ports:`, only `caddy` publishes 80/443, `api` sits on `backend` (internal) and
  `edge`; Fly: only `[http_service]`, no `[[services]]`). No fix needed.

### Files
Modified: `infra/deploy/env.example`, `infra/deploy/README.md`, `docs/release/ops-alerting.md`, this report.

### Tests performed + results
* `bash infra/deploy/check-env-reference.sh`: the four new/related names (`CSL_REFRESH_GRACE_S`,
  `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP`, `CSL_TRUSTED_PROXIES`, `CSL_CLIENT_IP_HEADER`) are no longer
  reported. The script was already failing before this task with 27 other missing names; 23 remain
  (below). It does scan `services/api/src` for quoted `"CSL_*"` names, so the new ones are covered.
* Compose/Fly checks are by reading the files; no Docker daemon or Fly here, commands in the runbook
  are unrun.

### Outstanding issues
* Pre-existing env.example gaps (script exit 1): `CSL_ADMIN_DIR, CSL_AUTO_MIGRATE, CSL_CLIP_OBJECT_LIFETIME_DAYS,
  CSL_DAILY_UPLOAD_PLAYER_BYTES, CSL_DAILY_UPLOAD_ROSTERED_BYTES, CSL_GIT_SHA, CSL_HIGHLIGHT_SNAPSHOT_S,
  CSL_HIGHLIGHT_TICK_MS, CSL_MAX_PENDING_DEVICE_REQUESTS, CSL_QUOTA_PLAYER_BYTES, CSL_QUOTA_ROSTERED_BYTES,
  CSL_R2_PATH_STYLE, CSL_R2_REGION, CSL_RETENTION_AUDIT_AUTH_DAYS, CSL_RETENTION_AUDIT_DAYS,
  CSL_RETENTION_HIGHLIGHT_DAYS, CSL_RETENTION_TELEMETRY_DAYS, CSL_RL_MONITOR_PER_MIN,
  CSL_RL_UPLOAD_COMPLETE_PER_MIN, CSL_RL_UPLOAD_CREATE_PER_MIN, CSL_SECRET_ROTATION_GRACE_S,
  CSL_STAFF_REAUTH_WINDOW_S, CSL_STAFF_REFRESH_IDLE_S, CSL_STAFF_SESSION_MAX_S`. Suggest a follow-up
  task (needs the defaults from `services/api/README.md`).
* The Fly origin check relies on Fly's network model (no public path to the machine except the
  proxy); verify once on the real app.

### Dependencies on other agents
* None required. Lead: close F-75; optionally schedule the env.example gap follow-up above.

### Recommended next steps
Run the gate on the first real deployment before setting `CSL_REFRESH_GRACE_S=60`.

## 2026-12-07 — T2.60 (F-76): check-env-reference.sh exits 0

### Tasks completed
* Merged the lead branch (`claude/csl-capture-multi-agent-9c4sq9`, contains T2.59 as d7a7047), no conflicts.
* Documented 23 missing names in `infra/deploy/env.example` (commented, defaults and meaning read from
  `config.rs`, `quota.rs`, `account.rs`, `auth/browser.rs`, `admin.rs`, `services/api/README.md`):
  * object storage: `CSL_R2_REGION=auto`, `CSL_R2_PATH_STYLE=true`;
  * auth/admin: `CSL_STAFF_REFRESH_IDLE_S=43200`, `CSL_STAFF_SESSION_MAX_S=604800`,
    `CSL_STAFF_REAUTH_WINDOW_S=600`, `CSL_MAX_PENDING_DEVICE_REQUESTS=10000`,
    `CSL_SECRET_ROTATION_GRACE_S=900`;
  * runtime: `CSL_ADMIN_DIR`, `CSL_AUTO_MIGRATE=true`, `CSL_HIGHLIGHT_TICK_MS=500`, `CSL_HIGHLIGHT_SNAPSHOT_S=5`;
  * limits: `CSL_QUOTA_PLAYER_BYTES`, `CSL_QUOTA_ROSTERED_BYTES` (unset = `CSL_USER_QUOTA_BYTES`),
    `CSL_DAILY_UPLOAD_PLAYER_BYTES`, `CSL_DAILY_UPLOAD_ROSTERED_BYTES`, `CSL_RL_UPLOAD_CREATE_PER_MIN=30`,
    `CSL_RL_UPLOAD_COMPLETE_PER_MIN=60`, `CSL_RL_MONITOR_PER_MIN=30`;
  * new heading "retention (SEC-009)": `CSL_RETENTION_AUDIT_AUTH_DAYS=90`, `CSL_RETENTION_AUDIT_DAYS=365`,
    `CSL_RETENTION_TELEMETRY_DAYS=90`, `CSL_RETENTION_HIGHLIGHT_DAYS=90`, `CSL_CLIP_OBJECT_LIFETIME_DAYS=90`.
* One exclusion in `check-env-reference.sh`, commented: `CSL_GIT_SHA` is a build-time variable
  (`option_env!` in `main.rs`, shown by `--version`), not a runtime operator setting.

### Tests performed + results
* `bash infra/deploy/check-env-reference.sh` final output: `env reference is in sync (71 variables)`, exit 0.

### Outstanding issues
None. Dependencies on other agents: none.

## 2026-12-07 - T2.65 (F-78): one crash folder

### Tasks completed
* `apps/desktop/src-tauri/windows/installer-hooks.nsh`: WER `DumpFolder` changed from `...\crashdumps` to
  `%LOCALAPPDATA%\CSL Capture\crashes`, matching `crash_dir()` in `crates/csl-capture/src/crash.rs`. No Rust change.
* Uninstall review: `NSIS_HOOK_POSTUNINSTALL` deletes the whole `LocalDumps\csl-recorder.exe` key (covers
  DumpFolder/DumpCount/DumpType, all added by POSTINSTALL, both guarded by `AllUsers`). It never deletes crash
  files; this is now stated in the hook comments and in the doc.
* `docs/release/crash-reporting.md` rewritten to the actual state (panic report, in-process minidump, WER fallback
  for fast-fail/abort on per-machine installs, one folder, local only, no upload) with file references and a
  "Not built yet" list. `docs/release/tauri-bundle-config.md`: same folder fix, and "in-process handler required"
  reworded as implemented.
* Release checklist (`release-checklist.md` lines 23, 75, 94): generic, no folder name; consistent, unchanged.

### Findings
* Desktop does not open/list the crash folder: `FolderKind` is `clips|logs|data` (`contracts_ext.rs:127`,
  `commands.rs:230`, `contracts.ts:598`); Settings only shows the crash count. Nothing mismatches.
* WER dumps are named `csl-recorder.exe.<pid>.dmp`; `prune()` only matches `crash-*`, so WER files are rotated by
  WER (`DumpCount` 5) only, not by the 10 files / 100 MB cap.

### Tests performed
No NSIS toolchain and no Windows host here: review only, nothing compiled or run. The hook change is a string
literal plus comments. `grep crashdumps` over the repo now hits only the privacy inventory (not my area).

### Outstanding issues
* Installer hook still untested on Windows.

### Dependencies on other agents
* Agent 07: add `Crashes` to `FolderKind` (resolve via `csl_capture::crash::crash_dir()`), an "Open crash folder"
  button in Settings, and optionally link it from the "recorder stopped unexpectedly" notice.
* Lead / privacy owner: `docs/security/privacy-data-inventory.md` item 19 still says `...\crashes\ (+ ...\crashdumps via WER)`
  and "design: 5 files / 100 MB"; should say one folder `crashes`, in-process rotation 10 files / 100 MB, WER 5 dumps.
* Agent 02: none (folder name already `crashes`).

### Recommended next steps
Verify on a Windows per-machine install that a forced `abort()` in the recorder yields a dump in `crashes`.

## 2026-12-07 - T2.83 (review nits T77-09 script part, T77-10)

### Tasks completed
* T77-09: `infra/deploy/check-env-reference.sh` now scans `services/api/src` plus every `csl-*` crate the API
  links (transitive, `[dependencies]` only: contracts, highlights, storage, telemetry), so `csl-storage`'s
  `CSL_R2_*` consts are covered. Checks: (1) every read name is in env.example, (2) every env.example name is
  read, (3) new non-failing warning for `CSL_*` names that occur only in source comments or `infra/*.md` and are
  neither read nor documented. The build-time variable exclusion is kept. No new env.example entries were needed
  (all R2 names were already documented; `CSL_RL_DEVICE_POLL_IP_PER_MIN` is now read by config.rs:447). Scanning
  all of `docs/` was tried and dropped: it flagged ~25 desktop/QA/test-only names (not backend settings).
* T77-10: `docs/release/crash-reporting.md` documents the shared folder, separate rotation per mechanism
  (`prune()` 10 files/100 MB vs WER `DumpCount` 5), that WER's effect on `crash-*.dmp` is unverified, and that
  `CSL_CRASH_DIR` affects only the in-process handler. Comment added above `NSIS_HOOK_POSTINSTALL`.

### Files modified
`infra/deploy/check-env-reference.sh`, `docs/release/crash-reporting.md`,
`apps/desktop/src-tauri/windows/installer-hooks.nsh` (comment only), this report.

### Tests performed
`infra/deploy/check-env-reference.sh`: exit 0, "env reference is in sync (75 variables; scanned
services/api/src,crates/csl-contracts/src,crates/csl-highlights/src,crates/csl-storage/src,crates/csl-telemetry/src)".

### Outstanding issues
WER `DumpCount` vs in-process `crash-*.dmp` interaction still needs a Windows check (P-WIN checklist, with 02).

### Dependencies on other agents
None new. Lead: add the WER/`crash-*.dmp` rotation check to the P-WIN checklist.

### Recommended next steps
Verify on a Windows per-machine install with more than 5 in-process dumps.

## 2026-12-07 - T2.88 ADR-0018 phase-0 guard ops docs

### Tasks completed
* `infra/deploy/README.md`: new "Connection sizing (ADR-0018)" (+1 idle session connection per
  instance in phase 0, later phases add LISTEN + leader session; session URL must be direct or
  session-mode pooler, never transaction mode) and an upgrade checklist for migration
  20261219100001 (expand-only, no downtime).
* `docs/release/ops-alerting.md`: new "Cluster guard" section with the exact error text
  (`SINGLE_CONFLICT_MESSAGE`) and the reconnect warn text, operator actions.
### Tests performed
`check-env-reference.sh`: fails only with "missing from infra/deploy/env.example: CSL_CLUSTER_MODE, CSL_DATABASE_SESSION_URL" (lead is adding them to env.example; not in this worktree).
### Outstanding issues
The README had no existing pool-size text; `CSL_DB_MAX_CONNECTIONS` is referenced by name, verify it matches env.example.
### Dependencies on other agents
None.
### Recommended next steps
Update the sizing note when ADR-0018 phases 1-2 add LISTEN and leader connections.

## 2026-12-07 - T2.106 ADR-0018 phase 2 ops docs

### Tasks completed
* `docs/release/ops-alerting.md`: replaced the stale "refuses to start until phases 1-2" text;
  added "Cluster alerts (ADR-0018 phase 3, not active)" from `ClusterHealth` fields plus literal
  cluster log strings. Thresholds only from the ADR/field docs, else "TBD with Agent 10's budget".
* `infra/deploy/README.md`: connection sizing now single = pool+1, postgres = pool+2 (no guard,
  R94-07); phase-3 note: probe `/health/ready` every >=10 s, timeout >=5 s. Live configs untouched.
* grep of infra/deploy and docs/release found no other stale phase statements.
### Tests performed
`bash infra/deploy/check-env-reference.sh` (result in commit run).
### Outstanding issues
Duration thresholds for listener/leader-session/bus-degraded logs are TBD.
### Dependencies on other agents
* Agent 08: `services/api/README.md` line ~67 still says postgres is "not implemented yet".
* Agent 10: budget for the TBD thresholds.
### Recommended next steps
Make the phase-3 alerts live and validate Caddy with several upstreams before allowing N = 2.

## 2026-12-07 - T2.108 release compile gate (R105-01)

### Tasks completed
* `.github/workflows/ci.yml`: new job `rust-release-check` (own rust-cache prefix `v1-linux-release`):
  `cargo check --release --workspace --all-targets --locked` (superset of the Dockerfile's
  `cargo build --release --locked -p csl-api --bin csl-api`) and
  `cargo check --release --locked --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`.
  Added to `ci-ok` needs. Runs on every PR and push to main.
* Docker image build is not run in CI (only hadolint); documented in `docs/release/ci-cd.md`
  (job table row added). `check` rather than `build` chosen for cost.
### Tests performed
actionlint / YAML validation (see commit run).
### Outstanding issues
The new job will FAIL until Agent 08's T2.107 (fix of the debug-only hook E0560) merges; do not
merge this before it, or expect `ci-ok` red.
### Dependencies on other agents
Agent 08: T2.107. Optional: a docker build job on PRs could be added later if wanted.
### Recommended next steps
Add the new job to branch protection only via `ci-ok` (already aggregated).

## 2026-12-07 - T2.111 release check without dev-only features

### Tasks completed
* `rust-release-check` no longer uses `--workspace --all-targets` (it enabled csl-uploader's dev-only
  `dev-loopback` via its self dev-dependency, tripping the correct build guard). Now:
  `cargo check --release --workspace --locked` (libs + bins) and
  `cargo check --release --locked -p csl-api --all-targets`; Windows release check unchanged.
  Docs updated in `docs/release/ci-cd.md`. The build guard is untouched.
### Tests performed (local, all pass)
* `cargo check --release --workspace --locked` -> Finished in 1m42s
* `cargo check --release --locked -p csl-api --all-targets` -> Finished in 19s
* `cargo check --release --locked --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio` -> Finished in 38s
* actionlint on `.github/workflows/ci.yml`: clean.
### Outstanding issues
Test targets of other crates are not release-checked (intentional; only csl-api has release-relevant hooks).
### Dependencies on other agents
None. Recommended: if another crate gains release-relevant test hooks, add it to the csl-api style step.

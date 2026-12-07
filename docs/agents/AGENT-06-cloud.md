# Agent 06 — Cloud infrastructure & Cloudflare R2

## 2026-12-06 — Task T1.06

### Tasks completed
1. **csl-storage**: `R2Store` (rusty-s3 0.12 sans-IO signing + reqwest 0.13 rustls) implementing the frozen
   `ObjectStore` trait unchanged; `R2Config`/`Secret` (redacted Debug), env loading; key scheme
   `clips/{user}/{clip}.mp4` (+ `approved/…`) with validation; part planner (8 MiB preferred, >= 5 MiB,
   <= 10,000 parts, equal parts but the last) and TTL clamps (parts <= 15 min, GET <= 10 min);
   paginated ListParts; 200-with-error-body detection on CompleteMultipartUpload and CopyObject; S3 error
   mapping (NoSuchUpload -> `NotFound`, InvalidPart/EntityTooSmall -> `InvalidRequest`); path-style and
   virtual-host addressing. `InMemoryStore` behind feature `test-util` (mimics R2 part rules; URLs
   forwardable to a test HTTP server). Added inherent `R2Store::copy_object` (approve = copy to `approved/`
   + delete).
2. **csl-uploader** (no Tauri): `BackendClient` trait + `ReqwestBackend` (token provider trait/closure, one
   refresh on 401, local path stripped); `UploadStateStore` trait + `JsonFileStateStore` (atomic
   tmp+fsync+rename, corrupt file moved aside) + `InMemoryStateStore`; streaming SHA-256; `Uploader` queue
   (FIFO, one clip at a time, 2–4 concurrent parts, batched presign, backoff with jitter, re-presign on 403 /
   near expiry, multipart session restart on 404, dedupe on 409, pause/resume/cancel/retry, auto re-queue of
   retryable failures, `UploadEvent` channel carrying `UploadProgress`); `BandwidthLimiter` (shared token
   bucket, runtime-adjustable, 0 = unlimited, `apply_settings(UploadSettings, match_live)`; kbps = 1000 bit/s).
3. **infra/terraform/r2**: provider `cloudflare ~> 5.30`; bucket (location hint, jurisdiction, storage
   class), lifecycle (abort multipart 3 d; expire `clips/` after N d, default 90, 0 disables; `approved/`
   untouched), optional CORS (default none, reasoning in README), bucket-scoped Object Read & Write account
   token with derived S3 credentials, outputs (`backend_env` etc.), README with apply steps + cost model.

### Files
`crates/csl-storage/{Cargo.toml,src/{lib,config,keys,plan,r2,memory}.rs,tests/{s3_emulator.rs,run-emulator-tests.sh}}`,
`crates/csl-uploader/{Cargo.toml,src/{lib,backend,config,error,limiter,state,transfer,worker}.rs,tests/{e2e_memory.rs,e2e_moto.rs,support/*}}`,
`infra/terraform/r2/*`, this report. `Cargo.lock` changed (unavoidable; regenerate on merge conflicts).

### Tests (all run in this worktree, `CARGO_BUILD_JOBS=2`)
* `cargo fmt --all --check` clean; `cargo clippy -p csl-storage -p csl-uploader --all-targets -- -D warnings` clean.
* csl-storage: 24 unit tests + 6 moto integration tests (`full_multipart_flow` [create -> presign 3 parts ->
  raw PUT -> list_parts -> complete -> head size -> presigned GET sha256 equal -> delete], abort,
  resume via fresh store, ListParts pagination, bad complete input, copy_object) — **moto ran and passed**.
* csl-uploader: 12 unit + 10 in-process e2e (InMemoryStore + raw TCP part server with failure injection:
  mid-body connection drop, 500/503, 403 expired URL, backend 5xx on every endpoint, resume after restart
  verifying completed parts are never re-PUT, dedupe 409, pause/resume/cancel, fatal 4xx not retried,
  401 refresh) + 1 moto e2e (real presigned URLs, 12 MiB, restart mid-upload, content verified).
  Limiter accuracy: 3 MB through 3 parallel parts at 8000 kbit/s measured 1,034,239 B/s (+3.4 %, target +-10 %);
  lifting the limit mid-upload takes effect immediately.
* Run emulator suites: `crates/csl-storage/tests/run-emulator-tests.sh` (moto from `/tmp/a06-venv`, port 5101;
  tests skip with a message when `CSL_S3_TEST_ENDPOINT` is unset).
* Terraform 1.13.0: `fmt -check` passes. `init`/`validate` **not possible** here (registry.terraform.io and the
  provider download are blocked by the egress proxy); schema checked by hand against the v5.30 docs.

### Decisions / findings
* `rusty-s3` emits `CreateMultipartUpload` as `?uploads=1`; moto (and possibly strict S3 clones) only route
  `?uploads`. `R2Store::create_multipart` therefore signs with `rusty_s3::signing::sign` using the canonical
  `uploads=` form that all AWS SDKs send. Other actions use rusty-s3 directly.
* moto 5.2.6 answers CompleteMultipartUpload for an unknown upload id with HTTP 500 (moto bug); the test uses
  ListParts for the NoSuchUpload mapping instead.
* Part PUT bodies are streamed from disk (32 KiB chunks, limiter acquired per chunk) with an explicit
  `Content-Length` (verified: no chunked encoding), so memory use is independent of part size.
* `abort_multipart` returns `NotFound` for an already-aborted upload (S3 semantics); `delete` is idempotent.
* `complete_multipart` requires part numbers 1..=n (rusty-s3 numbers the body by position).
* A restart re-queues retryable failures; permanently failed and paused items keep their state.
* Lifecycle is prefix-based (R2 has no tag rules): "approved" = key prefix `approved/`; backend must call
  `R2Store::copy_object` + `delete` on approval.

### Contract change requests (none required; suggestions, all additive)
1. API.md/`csl_contracts::api`: define the `409` body of `POST /v1/clips` precisely, e.g. an `ApiError` with an
   optional `existing_clip_id: Option<ClipId>` (`#[serde(default)]`). The uploader currently accepts either an
   existing `ClipMetadata` body, an `existing_clip_id`/`existing_id` field, or a UUID inside `message` with
   `code` containing `duplicate`.
2. `PresignedPart.expires_at` is trusted as server time; the uploader treats it relative to receipt time, so
   clock skew is harmless.

### Dependencies on other agents
* **Backend (Agent 08)**: implement the endpoints per API.md using `R2Store`; `create_upload` must return
  `completed_parts` from `list_parts` on resume and a `part_size` that matches `csl_storage::plan_parts`
  (>= 5 MiB, equal parts); 409 body (above); on approval call `copy_object` + `delete`. `InMemoryStore`
  (`features = ["test-util"]`) is available for unit tests.
* **Desktop (Agent 07)**: supply a `TokenProvider`; forward `UploadEvent`s to `app://upload-progress` /
  `app://status`; call `Uploader::apply_settings` on settings change and when `LiveMatch` toggles; run hashing
  at low OS I/O priority if desired (`hash_chunk_pause` knob exists).
* **localdb (Agent 08/P2)**: implement `UploadStateStore` (3 methods) over SQLite.
* **DevOps (Agent 13)**: CI job that runs `run-emulator-tests.sh` (needs Python + `moto[server]`).

### Outstanding issues / next steps
* Live R2 validation (ADR-0009 milestone): run `s3_emulator.rs` logic against a real bucket (R2 specifics:
  `uploads` query form, ETag quoting, 200-with-error bodies, multipart size rules).
* `terraform init/validate/plan` with network access, commit `.terraform.lock.hcl`; confirm permission-group
  names ("Workers R2 Storage Bucket Item Read/Write") and re-verify pricing against the live page (could not
  fetch it from the sandbox).
* If `complete_upload` succeeds server-side but the response is lost, the retry gets 404 and the item restarts
  as a new session; backend should make `complete` idempotent (return the clip if already complete).
* Uploads are processed one clip at a time; multi-clip parallelism is a config knob away if needed.

## 2026-12-06 — T2.11 uploader: API `reason`, `Retry-After`, capacity waits (F-35, + T2.9 `quarantined`)

Merged `claude/csl-capture-multi-agent-9c4sq9` (5d781cf, then cedd244 with T2.9).

### Tasks completed
* `ApiReason` (new, `csl-uploader`): typed, forward compatible (`NotMp4`, `QuotaExceeded`,
  `DailyUploadCap`, `UploadCapacity`, `Quarantined`, `Other(String)`). `BackendError::Api` now
  carries `reason: Option<ApiReason>` and `retry_after: Option<Duration>`; helpers `reason()`,
  `retry_after()`, `is_capacity()`, `BackendError::api(status, error)`. The error text includes
  `(reason: x)`, so the existing `UploadStatus::Failed.error` string already carries it.
* `Retry-After` parsed in `ReqwestBackend::send` for 429/503 (delta-seconds and HTTP-date, via
  `httpdate`).
* Worker policy (`Inner::retrying`): 429 `upload_capacity` waits `max(Retry-After, backoff)` x
  jitter(1.0..1.25), does not consume `max_attempts`, total capped by new
  `UploaderConfig::max_capacity_wait` (6 h default), then fails retryable (queue auto-retry takes
  over). Other retryable errors honour `Retry-After` (min backoff, max `max_retry_after`, 15 min
  default) and count against attempts. 400 `not_mp4` and 409 `quarantined` are non-retryable
  (explicit in `is_retryable`, independent of status) and keep their reason. 413
  `quota_exceeded` stays permanent.
* Typed state exposed on `QueueEntry` (from `Uploader::snapshot()`): `waiting_for_capacity: bool`
  and `failure: Option<UploadFailure { reason, http_status, retry_after, retryable }>`.

### Deliberate deviations (to keep the desktop workspace compiling)
I did NOT change `csl-contracts`:
* `ApiError` has no `reason`; adding a field breaks struct literals in
  `apps/desktop/src-tauri` (auth.rs test, fixtures). The uploader parses `reason` from the body
  itself (`ReasonBody`), so no golden fixture / round-trip change was needed.
* `UploadStatus` got no new variant and `Failed` no new field: the desktop matches
  `UploadStatus` and `UploadEvent` exhaustively and builds `Failed` literals
  (`uploads.rs:77,139,166,670`, `fixtures/samples.rs`), and `csl-localdb::upload_state_name` is
  exhaustive. A "waiting for capacity" item is therefore still `Queued` in events/persistence,
  distinguished only by `QueueEntry.waiting_for_capacity`.

### Files
Modified: `crates/csl-uploader/{Cargo.toml (httpdate), src/{backend,config,error,lib,worker}.rs,
tests/support/fake_backend.rs (inject_full: reason + Retry-After)}`, `Cargo.lock`.
Created: `crates/csl-uploader/tests/e2e_reasons.rs`.

### Tests
* `cargo test -p csl-uploader`: unit 14 passed; e2e_memory 10 passed; e2e_moto 1 passed (skips
  without `CSL_S3_TEST_ENDPOINT`; moto not started); e2e_reasons 4 passed.
  e2e_reasons: `Retry-After: 2` honoured (>= 2 s, real time, not paused: reqwest I/O);
  5 capacity 429s with `max_attempts = 2` still succeed (6 create calls) while 5 plain 429s fail
  after 2; `waiting_for_capacity` visible then cleared; capacity cap -> retryable failure with
  `ApiReason::UploadCapacity`; `not_mp4` (complete), `quarantined` (create and complete),
  `quota_exceeded` are non-retryable, called once, reason carried.
* `cargo fmt --all --check` OK; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `cargo test --workspace --no-fail-fast` (PG up): no failures. One earlier run had
  `csl-audio engine::tests::threaded_engine_runs_live_volume_and_stops` fail under load (not my
  area); passes alone and in the rerun.
* `cd apps/desktop/src-tauri && cargo check`: Finished, no errors.

### Outstanding / dependencies on other agents
* Lead / Agent 07: to show reason-specific text and a "waiting for capacity" state in the UI, the
  desktop should read `Uploader::snapshot()` (`QueueEntry.failure`, `.waiting_for_capacity`) or, if
  a contract change is wanted, coordinate (ADR) these additive edits together with the desktop
  changes: `csl-contracts` `ApiError.reason: Option<String>` (`#[serde(default,
  skip_serializing_if)]`), `UploadStatus::Failed { reason: Option<String> }` (serde default) and
  optionally `UploadStatus::WaitingForCapacity`. A new tagged variant is NOT safe for older
  clients (no `#[serde(other)]` on `UploadStatus`). If done, TS mirrors to update:
  `apps/desktop/src/lib/contracts.ts:126` and `contracts.test.ts:88`,
  `apps/admin/src/api/contracts.ts:117` (`failed` gets `reason?: string`; new
  `{ type: 'waiting_for_capacity' }` variant), plus golden fixtures
  `tests/integration/fixtures/contracts/{api/api_error,clip/*upload*}.json`, contract_cases.rs,
  contract_props.rs and `csl-localdb::upload_state_name`.
* Player-facing mapping (suggested): not_mp4 -> "This file is not a valid MP4", quarantined ->
  "This clip was blocked after an integrity check", quota_exceeded / daily_upload_cap -> quota
  messages, upload_capacity -> "Servers are busy, will retry automatically".
* Capacity wait cap is per backend call (not per clip lifetime); the queue auto-retry then applies.

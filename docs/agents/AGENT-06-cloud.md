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

## 2026-12-07 — T2.16 uploader F-50, F-55 (Agent 06 part), SEC-211 URL policy

### Tasks completed
**F-50 (csl-uploader)**
- `UploadFailure` (now `Default`, serde) gains `limit_bytes: Option<u64>`, `tier: Option<String>`, `auth_failed: bool`. Parsed from the error body the API sends for `quota_exceeded` (413) and `daily_upload_cap` (429): `{code, message, reason, tier, limit_bytes, used_bytes}` (`services/api/src/quota.rs`). Parsing is lenient (a malformed extra never hides the reason) and only applied to those two reasons. `used_bytes` is sent by the server but not typed yet (add if the UI wants it). `BackendError::Api` carries it in a boxed `QuotaDetail` (accessors `limit_bytes()`, `tier()`).
- `QueueEntry` (now serde) gains `next_retry_at: Option<UnixMillis>` (`#[serde(default)]`): end of the current capacity wait while `waiting_for_capacity`, or the scheduled automatic retry of a failed item. Additive only; nothing renamed.
- Daily cap: a `429 daily_upload_cap` is no longer retried inside the run (it used to burn 6 attempts in ~90 min); the item fails as retryable and the queue's auto-retry waits `Retry-After + 1 s`, capped by new `UploaderConfig::max_daily_cap_wait` (default 25 h). Without `Retry-After` the generic backoff applies. Still consumes one of `auto_retry.max_retries`.
- Auth-failed uploads, decision: **re-queued, once per failure episode**. New `Uploader::auth_restored() -> usize` re-queues items that failed with `Unauthorized`/`Auth` (typed via `failure.auth_failed`, or by the persisted error text after a restart). An item re-queued this way that fails auth again without sending data is NOT re-queued by the next `auth_restored()`; the user retries manually (`retry()` re-arms) or restarts the app (a restart re-queues auth failures once as well). No timers, so no loop. Call it after a successful sign-in, not on every token refresh.
- `UploadError::UrlPolicy`, `BackendError::is_auth/is_daily_cap`, `UploadError::is_auth` added.

**F-55 (my part)**
- Uploader `ApiReason::parse`/`as_str` delegate to `csl_contracts::api::ApiReason`; `Other(String)` kept verbatim (also `"unknown"`, empty, wrong case). Added `to_contract()` (Other -> `Unknown`) and serde as the wire string.
- Vocabulary pin tests (`error::tests`): exhaustive match without wildcard over the contracts enum (compile error when a reason is added), every `ApiReason::ALL` value maps to a typed variant, round-trips string/serde/contract; unknown reasons stay verbatim.
- csl-storage helpers (new `crates/csl-storage/src/fetch.rs`, re-exported at the crate root). `services/api/src/store.rs` untouched.

**SEC-211 follow-up (uploader URL policy)**
- `UrlPolicy` (`url_policy.rs`): presigned part URL must be `https`, no user info, host = API host | `*.r2.cloudflarestorage.com` | configured extras. Fails closed with `UrlPolicyError { Invalid, Credentials, NotHttps, HostNotAllowed(host) }`, surfaced as `UploadError::UrlPolicy` (permanent, not retried), checked on every presigned part URL right after presign and before any byte is sent.
- Presigned URLs in this client are the part `PUT`s only; complete and abort are authenticated API calls to the API base (not presigned URLs), so there is nothing to check there. Redirects are never followed: `Uploader::start`'s part client and `ReqwestBackend::new` use `redirect::Policy::none()` (a 3xx on a part is a permanent failure).
- No production bypass: `http` loopback is allowed only through `UrlPolicy::allow_loopback_http()`, which exists only with cargo feature `dev-loopback` (own dev-dependency enables it for the crate's tests; `tests/support::fast_config()` uses it for moto / in-memory fixtures).

### API for Agent 07 (desktop wiring)
```rust
let policy = csl_uploader::UrlPolicy::for_api(&api_base, csl_uploader::parse_host_list(option_env!("CSL_UPLOAD_HOSTS").unwrap_or("")));
// debug builds against a local http backend: enable feature `dev-loopback` of csl-uploader in
// the desktop's debug profile only, then `policy.allow_loopback_http()`.
let cfg = UploaderConfig { url_policy: policy, ..UploaderConfig::default() };
```
`UploaderConfig::default().url_policy` is `UrlPolicy::default()` = R2 hosts only (fail closed), so until wired the desktop accepts only `*.r2.cloudflarestorage.com`. After a successful sign-in call `uploader.auth_restored().await`. If the desktop passes its own client to `start_with_client`, it must use `redirect::Policy::none()`. `limit_bytes`/`tier` surface via `snapshot()[i].failure`; the desktop's `UploadDetail` can add them (additive). `next_retry_at` is a ready absolute Unix ms time (the desktop's own `retry_after_at` computation can use it).

### csl-storage helper API (for Agent 08 to replace the duplicate in `services/api/src/store.rs`)
```rust
use csl_storage::{ObjectDigest, StreamHasher, ranged_get, streaming_sha256};
pub struct ObjectDigest { pub sha256: [u8; 32], pub bytes: u64 }   // .sha256_hex(), .exceeded(max_bytes)
StreamHasher::new(max_bytes: u64); .update(&[u8]) -> bool /*false = limit reached, stop reading*/; .bytes(); .finish() -> ObjectDigest
async fn streaming_sha256(url: &str, max_bytes: u64) -> Result<Option<ObjectDigest>, StorageError>
async fn ranged_get(url: &str, len: u32) -> Result<Option<Vec<u8>>, StorageError>
```
Semantics are identical to `store.rs`: the hasher reads at most `max_bytes + 1` bytes (`bytes > max_bytes` means "longer than declared"); `streaming_sha256` = plain GET, `404 -> None`, other non-200 -> `StorageError::Backend{status}` (the caller disambiguates `403` with `head()` as `Store::hash_object` does), 60 s read timeout, redirects off, no total timeout; `ranged_get` = `Range: bytes=0-{len-1}`, 200/206 accepted, at most `len` bytes buffered, `404 -> None`, `416 -> Some(vec![])`, 30 s total timeout (`len == 0` returns empty without a request). `csl-storage` gained a normal dependency on `sha2`; `ObjectDigest` there is the same shape as `store::ObjectDigest` (Agent 08 can re-export it). Agent 08 also keeps `read_prefix` / `hash_object` defaults, just calling these.

### Files
Created: `crates/csl-storage/src/fetch.rs`, `crates/csl-uploader/src/url_policy.rs`, `crates/csl-uploader/tests/e2e_f50.rs`. Modified: `crates/csl-storage/{Cargo.toml,src/lib.rs}`, `crates/csl-uploader/{Cargo.toml,src/{lib,backend,config,error,worker}.rs,tests/support/{mod,fake_backend}.rs}`, `Cargo.lock`.
Commits: `04dd4be` storage helpers; `570fde9` ApiReason delegation + quota details; `5671bf3` F-50 + URL policy; `6cdd084` box quota detail (clippy `result_large_err`).

### Tests
New: storage `fetch::tests` (6, local TCP server: hash vs one-shot, `max+1` cap, 404/403/416/500 mapping, Range header sent, body capped when range ignored); uploader unit (pin tests, quota parsing, auth text, URL policy 5); `e2e_f50` (7: typed quota/daily-cap details, daily-cap waits for `Retry-After` with exactly one call before it and `next_retry_at` ~3 s, capacity wait exposes `next_retry_at`, auth re-queue once, no re-queue loop, non-auth failures untouched, non-allowed URL refused before any PUT). 
```
cargo fmt --all --check: clean
cargo clippy --workspace --all-targets -- -D warnings: Finished, no warnings
cargo test --workspace (PG 16 + own moto on :5191): rc=0, 619 passed, 0 failed, 9 ignored
cd apps/desktop/src-tauri && cargo check --tests: 3 x E0063 in src/uploads.rs tests (struct literals, fix above); lib itself compiles
```

### Outstanding issues
- **Desktop test compile break (needs Agent 07 / lead)**: adding the fields breaks 3 struct literals in `apps/desktop/src-tauri/src/uploads.rs` tests (`details_carry_reason_capacity_wait_and_a_stable_retry_time`, lines ~1027, 1040, 1047). `cargo check --tests` in `apps/desktop/src-tauri` reports exactly these 3 `E0063` errors (the non-test lib compiles). Fix: add `next_retry_at: None,` to both `QueueEntry` literals and `..UploadFailure::default()` to the `UploadFailure` literal (`UploadFailure` now derives `Default`). I did not edit the desktop.
- `UploadItem` was not extended (desktop builds it with literals), so the auth-failure marker of a persisted item is the error text (`is_auth_failure_text`, pinned by a test against the real `Display`).
- `max_daily_cap_wait` and `url_policy` are new `UploaderConfig` fields (all in-repo users use `..Default`).

### Dependencies on other agents
- Agent 07 / lead: the desktop test fix above; wire `UrlPolicy` (SEC-211) and call `Uploader::auth_restored()` after sign-in; optionally show `limit_bytes`/`tier`/`next_retry_at` in `UploadDetail`.
- Agent 08: switch `services/api/src/store.rs` to `csl_storage::{streaming_sha256, ranged_get, ObjectDigest, StreamHasher}` and drop its two `LazyLock` clients.

### Recommended next steps
Type `used_bytes` too if the UI wants "x of y used"; consider a persisted failure kind on `UploadItem` (contracts/desktop literal change) to replace the text match.

## 2026-12-07 — T2.29 F-63 / SEC-304(b) R2 wildcard, SEC-302 owner field

### Tasks completed
- **F-63 / SEC-304(b)** (`crates/csl-uploader/src/url_policy.rs`): `UrlPolicy::for_api(api_base, extra_hosts)` with a non-empty list (blank entries ignored) now accepts exactly the API host plus those hosts; `.suffix` entries still allow sub-domains; the `*.r2.cloudflarestorage.com` wildcard is dropped. Empty list and `UrlPolicy::default()` keep the wildcard. New `UrlPolicy::uses_r2_wildcard()` tells callers whether the wildcard default is active. Semantics are in the module docs. `Default` is now a manual impl (wildcard on).
- Tests: `explicit_list_drops_the_r2_wildcard` (other account rejected), `empty_list_keeps_the_wildcard`, `suffix_entry_works_without_wildcard`; `allows_api_r2_and_configured_hosts_over_https` split so R2 hosts are checked against an empty-list policy. e2e_f50 (moto, dev-loopback) unchanged and passing.
- **SEC-302 owner field (done, additive)**: `UploadItem.owner: Option<String>` (`#[serde(default)]`; old persisted items load with `None`). New `Uploader::enqueue_for(clip, owner)` (`enqueue` = `enqueue_for(clip, None)`) and `Uploader::auth_restored_for(owner: Option<&str>)`. With `Some(o)` only items whose owner equals `o` are re-queued; other accounts' items and owner-less items stay failed. `auth_restored()` is unchanged (= `auth_restored_for(None)`, no filter), so the desktop call site `uploads.rs:907` keeps compiling. Test `auth_restored_for_requeues_only_the_signed_in_owner`.

### Files modified
`crates/csl-uploader/src/{url_policy,state,worker}.rs`, `crates/csl-uploader/tests/e2e_f50.rs`, this report.

### Tests performed
- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: `Finished`, 0 warnings.
- `cargo test -p csl-uploader -p csl-storage`: all `test result: ok` (csl-uploader lib 26 passed incl. 3 new url_policy tests; e2e_f50 10 passed incl. the new owner test).
- `cargo test --workspace` (Postgres 16, own moto on 127.0.0.1:5192, then stopped): 61 `test result: ok`, 0 failed.
- `(cd apps/desktop/src-tauri && cargo check --tests)`: **fails as expected** with one error, `E0063 missing field owner in initializer of UploadItem` at `src/uploads.rs:350` (the lib; the test literal below was not reached). I did not touch apps/*.

### Lead must apply (apps/desktop/src-tauri/src/uploads.rs)
- `:350` in `out.push(UploadItem { ... })`: add `owner: None,` after `completed_parts,` (or map the desktop's own owner column once it stores one).
- `:1479` in test helper `fn item(c: ClipMetadata) -> UploadItem`: add `owner: None,` after `completed_parts: Vec::new(),`.
- I could not confirm that nothing else in the desktop fails after those two, because my attempt to apply them temporarily was blocked; re-run `cargo check --tests` after applying.

### Outstanding issues
- `ClipMetadata.owner` (contracts) is server-filled `UserId`; `UploadItem.owner` is deliberately a separate caller-chosen string.
- Desktop still has its own owner table (SEC-302 flow); switching to `enqueue_for` / `auth_restored_for` is optional and later.
- `target/` deleted at the end.

### Dependencies on other agents
- Agent 07: the two literal fixes above; build the policy as `UrlPolicy::for_api(base, parse_host_list(option_env!("CSL_UPLOAD_HOSTS")))` and, in release, refuse or warn when `uses_r2_wildcard()` is true. Its own `url_policy.rs` must mirror "non-empty list drops the wildcard".
- Lead / Agent 13: `docs/release/upload-hosts.md` "SEC-304 residual" says the wildcard stays regardless of `CSL_UPLOAD_HOSTS`; once the desktop adopts this, update it (outside my paths).

### Recommended next steps
Desktop adopts the shared uploader policy and `auth_restored_for(Some(account))` after sign-in; add a `compile_error!` for dev-loopback in release (SEC-304 c) if wanted.

## 2026-12-07 — T2.33 (SEC-305 chunk tap, SEC-304c uploader release guard)

### Tasks completed
1. `csl-storage`: `streaming_sha256_with(url, max_bytes, on_chunk: &mut (dyn FnMut(&[u8]) + Send))`. `streaming_sha256` is now a thin wrapper (callers unchanged). The callback sees every body byte exactly once, in order, from the same single `GET`; it never sees the one sentinel byte (`max_bytes + 1`) that is hashed only so `ObjectDigest::exceeded` works. 404 and non-200 return before any callback; a mid-stream transport error returns `Err` after the callback saw the bytes received so far. The future is `Send` (pinned by a test). Re-exported from `csl_storage`.
2. `csl-uploader`: `#[cfg(all(feature = "dev-loopback", not(debug_assertions)))] compile_error!(...)` in `src/lib.rs`, mirroring the desktop guard (SEC-211).

### Files
Modified: `crates/csl-storage/src/fetch.rs`, `crates/csl-storage/src/lib.rs`, `crates/csl-uploader/src/lib.rs`. Commits: 36862bd (storage), 4779ca2 (uploader).

### Tests
* New fetch tests: tap sees all bytes in order (200 KB body); nothing past `max_bytes` (and exact-length case not exceeded); 404, 403, connection-refused and truncated-body paths; `Send` assertion. `cargo test -p csl-storage fetch`: 10 passed. Existing tests unchanged (moto S3 tests are not affected: no S3 code touched, so moto was not needed).
* `cargo build --release -p csl-uploader`: Finished (dev-dependency self-feature is not built for a plain build).
* `cargo build --release -p csl-uploader --features dev-loopback` fails: `error: the `dev-loopback` feature of csl-uploader is dev only (http loopback upload storage); never build a release with it` (`crates/csl-uploader/src/lib.rs:19`).
* `cargo test -p csl-uploader` (debug, self dev-dependency enables the feature): ok (26 + 8 + 10 passed in the first three result lines).
* fmt / clippy / workspace test results: see the summary in the hand-back.

### dev-loopback usages across the repo (not edited)
* `apps/desktop/src-tauri/Cargo.toml:25`: `dev-loopback = ["csl-uploader/dev-loopback"]`, already guarded by the desktop's own `compile_error!`; with this change the uploader also refuses it, so the guard now holds at both levels.
* `crates/csl-uploader/Cargo.toml:32`: self dev-dependency enabling the feature. Consequence: `cargo test --release -p csl-uploader` (and `--workspace`) now fails to compile. No CI job does this (the only release test is `-p csl-audio`), but nobody should run uploader tests with `--release`.
* `tests/integration/tests/security_round3.rs` greps manifests for the feature and the desktop guard text; it does not require anything of csl-uploader, and still passes.
* Optional for Agent 13: extend `.github/scripts/assert-release-guard.sh` with `cargo check --release -p csl-uploader --features dev-loopback` (grep for `feature of csl-uploader is dev only`).

### Outstanding
None for this task.

### Dependencies on other agents
* Agent 08 (backend, `services/api`): `Store` lives in `services/api/src/store.rs`, so only the csl-storage piece is done. Exact change: import `streaming_sha256_with` alongside `streaming_sha256` and add to the `Store` trait a defaulted
  `fn hash_object_with<'a>(&'a self, key: &'a str, max_bytes: u64, on_chunk: &'a mut (dyn FnMut(&[u8]) + Send)) -> BoxFuture<'a, StoreResult<Option<ObjectDigest>>>`
  whose body is the current `hash_object` body with `streaming_sha256_with(&url, max_bytes, on_chunk)` (keep the 403 -> `head` disambiguation; the callback is only invoked on a 200, so a retried call after 403 is not double-fed). Then make the default `hash_object` call `hash_object_with(key, max_bytes, &mut |_| {})`. `DevStore::hash_object` (dev_store.rs:426) needs a matching `hash_object_with` that feeds the in-memory object bytes (up to `max_bytes`) to `on_chunk`, otherwise the default (presigned GET) is used. In `verifier.rs:230` feed an `Mp4Scanner` from the callback. Note: the callback must be reset/ignored if the verifier retries `hash_object` after a transport error (a retry restarts the stream from byte 0), so create the scanner inside each attempt.

### Recommended next steps
Agent 08 wires the hook as above; Agent 13 adds the uploader guard to the release-guard script.

## 2026-12-07 T2.44: `dev-loopback` guard hardening (review R-08, R-13)

### Tasks completed
* R-08: new `crates/csl-uploader/build.rs`. When `CARGO_FEATURE_DEV_LOOPBACK` is set and cargo's `PROFILE` is `release`, it prints the error and exits 1. Cargo sets `PROFILE=release` for `release` and for every custom profile that inherits it, independent of debug assertions (verified with a custom profile below). `PROFILE=debug` for dev/test, so `cargo test` (self dev-dependency) is unaffected. The `cfg(all(feature = "dev-loopback", not(debug_assertions)))` `compile_error!` in `lib.rs` is kept (defence in depth). Rule documented in the `lib.rs` crate docs. `OPT_LEVEL` is deliberately not used: a dev profile with `opt-level > 0` is legitimate for tests.
* R-13: decision = release tests of csl-uploader are UNSUPPORTED (documented in the crate docs). A `#[cfg(debug_assertions)]` gate on the loopback tests does not help: the self dev-dependency enables the feature for the whole test build, so the guard still fires. Avoiding that would mean dropping the self dev-dependency and passing `--features dev-loopback` explicitly in every test invocation, which is worse (plain `cargo test --workspace` would stop covering the uploader). No CI job runs uploader tests with `--release`.

### Files
Created `crates/csl-uploader/build.rs`; modified `crates/csl-uploader/src/lib.rs` (docs only).

### Proof
```
cargo build --release -p csl-uploader --features dev-loopback                       exit=101 (error: the `dev-loopback` feature of csl-uploader is dev only ...)
CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo build --release ... --features dev-loopback   exit=101 (same error)
CARGO_PROFILE_CUSTOMREL_INHERITS=release CARGO_PROFILE_CUSTOMREL_DEBUG_ASSERTIONS=true cargo build --profile customrel ... --features dev-loopback   exit=101
cargo build --release -p csl-uploader                                               exit=0 (Finished `release` profile)
cargo test -p csl-uploader                                                          26+8+10+1+4 passed, 0 failed
cargo fmt --all --check                                                             clean
cargo clippy --workspace --all-targets -- -D warnings                               clean
cargo test --workspace                                                              688 passed, 0 failed
```

### Outstanding issues
None. `cargo test --release -p csl-uploader` fails by design (R-13); Agent 12/lead should mention it in TESTING.md.

### Dependencies on other agents
* Agent 07 (desktop, `apps/desktop/src-tauri`): same hardening. `build.rs` already exists there (`fn main()` calls `ensure_sidecar_placeholder()` then `tauri_build::try_build`). Add at the top of `main()`:
```rust
    println!("cargo:rerun-if-env-changed=PROFILE");
    if std::env::var_os("CARGO_FEATURE_DEV_LOOPBACK").is_some()
        && std::env::var("PROFILE").as_deref() == Ok("release")
    {
        eprintln!("error: the `dev-loopback` feature is dev only (http loopback upload storage); never build a release (PROFILE=release, including custom profiles inheriting release) with it");
        std::process::exit(1);
    }
```
  Keep the existing `compile_error!` in `src/lib.rs:10`. Note the desktop feature forwards to `csl-uploader/dev-loopback`, so the uploader build script already blocks the release case; the desktop copy is for the desktop's own guard message and independence. Prove with `cargo check --release -p <desktop crate> --features dev-loopback` (plain and with `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`).
* Agent 13: optionally add `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo check --release -p csl-uploader --features dev-loopback` (must fail) to `assert-release-guard.sh`.

### Recommended next steps
Agent 07 applies the desktop change above.

## 2026-12-07 - T2.85 (F-86): `ObjectHead.last_modified`, reaper stale-object check

### Tasks completed
* `csl-storage`: `ObjectHead.last_modified: Option<SystemTime>`. R2 store fills it from the HEAD `Last-Modified` header (RFC 7231 IMF-fixdate, parsed with `jiff::fmt::rfc2822`; `None` on absence, garbage or out-of-range). In-memory store stamps put/complete time (`set_last_modified` test helper). Trait otherwise unchanged.
* `services/api` (authorised cross-area change, limited to the new field): `uploads.rs` reaper skips a row as "assembled at provider" only if HEAD size matches AND (`last_modified` is None OR `>= created_at - 5 min`). 7-day hard bound kept. `dev_store.rs` (test double) sets the field and has `set_last_modified`.

### Tests
* csl-storage unit: `parses_imf_fixdate`, `garbage_is_none` (missing is covered by the `text()` None path and the dev-store None test). moto: `s3_emulator` HEAD asserts `Last-Modified` present and recent (moto does send it: verified).
* csl-api: `a_same_size_object_older_than_the_upload_does_not_pin_it` (stale reaped; fresh and header-less skipped).
* fmt clean; clippy --workspace --all-targets -D warnings clean; `cargo test -p csl-storage -p csl-api` with PG16, own moto on 5193, CSL_REQUIRE_S3=1: all pass, 0 failed.

### Outstanding issues
* A missing `Last-Modified` falls back to size-only (up to the 7-day bound).

### Dependencies on other agents
* Lead: API.md reaper sentence: "The stuck-upload reaper never aborts an upload the storage provider has already assembled (after a NoSuchUpload it HEADs the object; it counts as assembled only if its size matches and its Last-Modified is not older than the upload's creation minus 5 minutes, otherwise the stale object is ignored and the upload reaped; a matching object never pins an upload beyond 7 days); a provider failure backs that upload off 15 min doubling up to 24 h, and a run stops after 10 provider failures or 10 minutes."

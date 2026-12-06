# Agent 05 - CSL Tournament Integration (T1.05)

## 2026-12-06

### Tasks completed
* `csl-telemetry`: `batch` (validation), `replay` (SeqGuard + in-memory windowed impl +
  `filter_fresh`), `ingest` (`verify_request`), `directory` (trait, `StaticDirectory`,
  `HttpCslDirectory`), signature vectors + sample contract tests. `signing` untouched.
* `plugins/oxide-csl-telemetry/CSLTelemetry.cs` + README + samples (+ `gen_samples.py`).
* `docs/csl-integration-spec.md`.

### Files
Created: `crates/csl-telemetry/src/{batch,replay,ingest,directory,contract_tests}.rs`,
`crates/csl-telemetry/testdata/{signature_vectors.json,gen_signature_vectors.py}`,
`plugins/oxide-csl-telemetry/{CSLTelemetry.cs,README.md,samples/*}`,
`docs/csl-integration-spec.md`, this report.
Modified: `crates/csl-telemetry/{Cargo.toml,src/lib.rs}`; `Cargo.lock` (auto-updated by cargo for
the new deps reqwest/tokio/async-trait; unavoidable, lead should keep it).

### Tests
`cargo test -p csl-telemetry`: 36 passed, 0 failed. `cargo clippy -p csl-telemetry --all-targets
-- -D warnings` clean; `cargo fmt --check` clean. C# SHA-256/HMAC verified by a line-by-line
JavaScript port against all 10 vectors (incl. unicode secret/body, 6 KB body); the selftest
literals in the C# match the vectors file. **C# was not compiled**: .NET/Mono install attempted
paths were blocked (dotnet download host not allowed by the proxy; apt install denied).

### Design decisions
* Public API for the backend: `ingest::verify_request(&headers, raw_body, |ServerId| ->
  Option<Vec<Vec<u8>>>, now_ms) -> Result<TelemetryBatch, IngestError>` (`IngestError::http_status()`
  gives 400/401/413). Secret lookup returns a list so rotation can have a grace window. Then
  `replay::filter_fresh(&batch, &guard)` returns fresh events + duplicate/too-old counts.
  `verify_request` takes `now_ms` (the task said `now`; ms matches `occurred_at`).
* `SeqGuard` is synchronous (`check_and_record(server, seq) -> Result<SeqOutcome, SeqGuardError>`);
  seq older than the 1024-wide window is `Err(TooOld)` because it cannot be told apart from a
  replay. A Postgres impl maps to `INSERT (server_id, seq) ON CONFLICT DO NOTHING`.
  Plugin keeps queue order strictly, so legitimate retries never fall outside the window.
* Empty batches are valid (heartbeat). Batches may not contain duplicate `event_id`s. Events
  older than 72 h or more than 60 s in the future are rejected.
* Plugin uses pure-C# SHA-256/HMAC rather than `System.Security.Cryptography`: could not verify
  whether Oxide's compiler whitelist permits it, and the pure version is verified against vectors.
* Plugin builds JSON by hand (key order fixed, no JSON.NET dependence, lowest allocation) and
  stores events as pre-serialized strings, which also makes spill files trivial.
* Directory: GET retried (default 2 retries, exponential), POST never retried; 404 -> `None`;
  results (including misses) cached with TTL; api key redacted in `Debug`.
* Carbon detection uses `#if CARBON` (assumption that Carbon's compiler defines it; otherwise
  `plugin_version` says "Oxide", which is cosmetic).
* Web research: no public info on CSL/8v8.gg found (see spec section 1). uMod docs host was
  unreachable; hook signatures come from search snippets of uMod/Oxide forum threads
  (`OnPlayerWound(BasePlayer, HitInfo)`, `OnPlayerRecovered`/older `OnPlayerRecover`,
  `OnPlayerRevive` reported flaky, `OnPlayerDeath(BasePlayer, HitInfo)`).

### Contract change requests
None required. Observations: `TelemetryEvent` has no field for the plugin to say which team a
kill/death belongs to (backend derives it from `MatchStarted` rosters, fine). Optional future
additive: heartbeat/`server_clock_ms` in the response of `/v1/telemetry/batch` for clock checks.

### Dependencies on other agents
* Agent 08 (backend): wire `verify_request` + `filter_fresh` into `POST /v1/telemetry/batch`;
  implement Postgres `SeqGuard`; secret storage with rotation grace (two secrets); admin
  `POST /v1/admin/servers` returning `{server_id, secret}` once; response `{accepted, duplicates}`.
  Note that `Cargo.lock` gained reqwest/tokio (rustls) via this crate.
* Agent 12 (QA): can reuse `signature_vectors.json` and `samples/*.json` for the simulator.

### Outstanding issues / blockers for humans
* C# plugin never compiled or run; first install must be staged (checklist in plugin README).
* Hook names/signatures need confirmation on a real server; `OnPlayerRevive` may not fire.
* CSL authorization, server access, match-control method, match ids, optional directory API and
  account linking are all open (spec sections 3 and 7).
* Persisted queue loses at most one batch interval of events on hard crash.
* `HttpCslDirectory` is validated only against a local mock of the **proposed** API.

### Recommended next steps
Backend wiring (Agent 08); staging install with CSL; decide match-control method; if CSL has
accounts, agree OAuth/OIDC shape for linking.

## 2026-12-06 (T2.7 small integration fixes)

* **SEC-016 fixed** (`directory.rs`): `HttpCslDirectory::new`/`with_client` require https
  (loopback `localhost`/127.0.0.0/8/`::1` allowed); `new_insecure_for_tests` allows any http;
  redirects disabled; JSON bodies capped at 1 MiB (Content-Length and streamed). Tests added; the
  `sec_016` integration test is un-ignored and passes.
* **SEC-020 fixed** (plugin): `IsAdmin` now requires `authLevel >= 2` (owner), moderators need `csl.admin`.
  Secret-in-config risk stays documented.
* **Plugin per AGENT-04/ADR-0011**: batch interval clamped to <= 2 s (default 2); immediate flush on
  match start, round start/end, match end; `match_key` is a UUID (C-11); `round_started` emitted for
  every round (warmup kills carry `round: null`); `seq` persistence verified (reservation blocks of
  100). Clock requirements documented in README and spec. Samples + signatures regenerated
  (`gen_samples.py`), contract tests green. C# still not compiled (no .NET available).
* Tests: `cargo test -p csl-telemetry -p csl-integration-tests` pass; clippy `-D warnings` and fmt clean.

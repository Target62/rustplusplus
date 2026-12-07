# ADR-0018 implementation review: phase 1b (T2.93) and the R94 fixes (T2.95)

Task T2.97. Reviewer: Agent 11 (independent review). Date: 2026-12-07. Code read at `a02e5f9`
(T2.93 merged at `6c650ac`, T2.95 at `a02e5f9`).

Read for this review:
* DECISIONS.md ADR-0018 in full, including the T2.87 and T2.96 amendments and the lead
  decisions after each.
* My design review `docs/reviews/adr-0018-design-review-2026-12-07.md` §12 (with A.8 and B.8)
  and my implementation review `docs/reviews/review-2026-12-07-adr0018-phase0-1a.md` (T2.94).
* Agent 08's report sections T2.93 and T2.95. I checked each claim against the code and the
  diffs `451ad00..6c650ac` and `6c650ac..a02e5f9`, and did not rely on the reports.
* Code: `cluster/txn.rs`, `cluster/bus.rs`, `cluster/runtime.rs`, `cluster/handlers.rs`; the
  producers `auth/mod.rs` (`revoke_family`, `revoke_user_families`), `auth/refresh.rs`
  (`rotate_refresh`, reuse branch), `verifier.rs` (`quarantine_from`/`quarantine_tx`),
  `telemetry.rs` (`ingest`, `persist_batch`/`persist_in`); `hub.rs`
  (`goodbye_all_keep_serving`); migration `20261220100001_adr0018_outbox_event_matches.sql`;
  sqlx 0.8.6 (`sqlx-core/src/pool/connection.rs` `return_to_pool`,
  `sqlx-postgres/src/transaction.rs`) for R97-01.
* Tests `tests/adr0018_phase1b.rs`, `tests/adr0018_phase1a.rs`, `tests/adr0018_review_t294.rs`.

No production code was changed. New tests are in `services/api/tests/adr0018_review_t297.rs`:
three `#[ignore]`d demonstrations (R97-01 twice, R97-02), each failing against the reviewed
code at its requirement assertion, and one passing guard test for R94-10 (§5).

## Verdict

* **Phase 1b (T2.93): accepted with one blocker fix.** The producers send inside the
  transaction that makes their fact true, every one goes through the RE-9 helper, the handlers
  re-read the deciding facts from the rows, `in` never reads `telemetry_events.match_id`, and
  the outage `Goodbye` follows the ADR rule. `single` mode sends nothing and writes no cluster
  rows. **But** the new helper `Bus::transact_owned` is not cancel-safe (R97-01): a producer
  request cut by the request timeout or by a client disconnect returns its pool connection
  **inside the open transaction**. That is a regression of the default `single` mode on every
  revocation, refresh, quarantine and ingest path, already on `main`.
* **R94 fixes (T2.95): all majors closed.** R94-01, R94-02, R94-03, R94-04, R94-05, R94-09,
  R94-10 and R94-14 are closed; R94-12 is closed for `Bus::transact` only, which no producer
  uses (R97-02). R94-06 is closed. R94-07, R94-08, R94-11 and R94-13 remain open as planned.
* **Phase 1 is functionally complete.** Phase 2 work may start now. Conditions:
  * **R97-01 must be fixed before the next release of `services/api`, independent of
    phase 2**, because it affects `single` mode. Its two demonstration tests must pass with
    `#[ignore]` removed.
  * The phase-2 change that lifts the `serve` refusal of `postgres` must not land before
    R97-01 and R97-02 are fixed.
  * R97-03 needs an ADR decision (Agent 01) before phase 3; R97-04..R97-07 before phase 3 at
    the latest, or are optional as marked.

## 1. Findings

Severities as in T2.94: **blocker** must be fixed now (merged work); **major** before
`postgres` mode can start (phase 2); **minor** before phase 3; **nit** optional.

| Id | Severity | Summary |
|---|---|---|
| R97-01 | blocker | `Bus::transact_owned` opens its transaction with a raw `BEGIN` on a `PoolConnection`. A dropped future (request timeout, client disconnect) returns the connection to the pool inside the open transaction: row locks stay held, and the next borrower's `COMMIT` commits the half-done body. Default `single` mode; all five producers (demonstrated twice). |
| R97-02 | minor | The R94-12 fix (re-run only after a notification was sent) is in `Bus::transact`, which no producer uses. `Bus::transact_owned` still re-runs any body whose commit fails with `54000`, counts it as a full-queue re-run and raises the RE-18 flag (demonstrated). |
| R97-03 | minor (ADR) | When both dedicated connections of an instance are down (its session endpoint is unreachable, the main URL works), the outage rule sends `Goodbye` but readiness stays 200 (condition 1 needs a successful `hb` send), so the clients may reconnect to the same instance. |
| R97-04 | nit | The outage clock measures "not listening", not "no echo": a half-open listener starts it only after the watchdog (about 12.5 s later), and a listener that reconnects but never echoes resets it every cycle. |
| R97-05 | nit | With R94-04, catch-up now polls every 5 s for the whole of a listener-only outage, so R94-11's step-3 repeats (about 13 per highlight) happen for that whole time, not once. |
| R97-06 | nit | `PgBus::send_on` raises the RE-18 flag on an encode error **before** the fact commits (and also when the body later rolls back). Unreachable today. |
| R97-07 | nit | `single`-mode differences that are benign but not "byte-for-byte": `BEGIN`/`COMMIT`/`ROLLBACK` go over the extended protocol, the verifier's no-op path now `COMMIT`s, and `quarantine_from` logs `notified_sockets = 0` in `postgres` mode. |

### R97-01 (blocker): `transact_owned` leaks an open transaction into the pool when its future is dropped

*Where:* `cluster/txn.rs:81-111` (`run_once`: `sqlx::query("BEGIN").execute(&mut *conn)`, the
body owns the `PoolConnection` inside `BusTx`, `COMMIT`/`ROLLBACK` only on the normal return
paths) and `txn.rs:119-158`. Callers: `auth/mod.rs:352` (`revoke_family`), `:403`
(`revoke_user_families`), `auth/refresh.rs:227` (`rotate_refresh`), `verifier.rs:501`
(`quarantine_from`), `telemetry.rs:273` (`persist_batch`).

*Mechanism:* sqlx tracks a transaction only when it is opened through its transaction manager
(`Connection::begin`, `Pool::begin`): `transaction_depth` is raised there
(`sqlx-postgres-0.8.6/src/transaction.rs:23-41`), and the `Drop` of a `Transaction` queues a
`ROLLBACK` that the pool's release ping flushes. A raw `BEGIN` leaves `transaction_depth` at 0.
When a `PoolConnection` is dropped, `return_to_pool` (`sqlx-core-0.8.6/src/pool/connection.rs:275-326`)
only runs `ping()` (a `Sync`, which drains a statement still in flight) and returns the
connection to the idle queue. It does not look at the server's transaction status. So if the
`transact_owned` future is dropped after `BEGIN` and before `COMMIT`/`ROLLBACK`, the connection
goes back to the pool **idle in transaction**.

Futures are dropped on two ordinary paths for all five producers:
* `TimeoutLayer` (`app.rs:329`, `CSL_REQUEST_TIMEOUT`, default 30 s) drops the handler future.
  The producers wait on row locks by design: the refresh token row `FOR UPDATE OF t`, the
  family row (`revoke_*`, the clamp update), the seq-guard row (ingest), the collection rows
  (quarantine).
* hyper drops the handler future when the client closes the connection (HTTP/1 half-close is
  off by default): a desktop that gives up on a slow refresh, a plugin whose HTTP client times
  out on a batch.

*Consequences*, in the default `single` mode (and in `postgres` mode):
* The cut request's row locks stay held (the family row, the refresh token row, the seq-guard
  row of a game server). Every later request on those rows blocks until it is itself cut by the
  timeout, which leaks another connection the same way. With `CSL_DB_MAX_CONNECTIONS` small,
  a few cuts exhaust the pool.
* The next borrower of that connection runs inside the leaked transaction:
  * a `pool.begin()` gets PostgreSQL's "there is already a transaction in progress" warning
    and its `COMMIT` **commits the cut request's half-done writes** (atomicity lost: a
    revocation without its access-token delete, a partial ingest, an issued successor without
    the old token marked used);
  * autocommit statements (`execute(&state.db)`, e.g. the audit insert, `first_used_at`) run
    inside the leaked transaction and are **silently rolled back** if a later borrower's
    `Transaction` is dropped on an error, or committed with someone else's work.
* Before T2.93 every one of these paths used `state.db.begin()` and was cancel-safe. The ADR's
  Constraints ("with the default configuration a single instance must behave exactly as
  today") and §12 item 7 are therefore not met.

*Evidence* (`tests/adr0018_review_t297.rs`, both `#[ignore]`d with R97-01, both fail):
* `r97_01_a_cancelled_transact_owned_body_never_commits`: a one-connection pool, a body that
  updates a row and is cancelled after 300 ms. The control with `pool.begin()` leaves nothing
  behind. Through `transact_owned`: `the cancelled body's transaction was still open when the
  connection was reused (true), and an unrelated COMMIT committed its write (v = 1)`.
* `r97_01_a_logout_cut_by_the_request_timeout_leaves_no_open_transaction`: the real router with
  `request_timeout = 500 ms`; another session holds the family row; `POST /v1/auth/logout`
  returns 408; after the holder commits: `1 pool connection(s) idle in transaction; family row
  lockable: false`.

*Fix* (any one; the first is the smallest):
* Make `BusTx` own the "transaction open" state and close the connection if it is dropped
  while open: set `open = true` after `BEGIN`, `false` after `COMMIT`/`ROLLBACK` returned, and
  `impl Drop for BusTx { if self.open { self.conn.close_on_drop() } }`. The server rolls the
  transaction back when the session ends. The `run_once` paths that move `tx.conn` out need the
  same guard (keep the connection inside the guard until the outcome is known). A `COMMIT` that
  fails for a reason other than a server error (I/O, a client-side cancel) also leaves the state
  unknown: close the connection then too.
* Or open the transaction with sqlx's transaction manager on the owned connection
  (`<Postgres as Database>::TransactionManager::begin`), so `transaction_depth` is right, and
  still close on drop: the pool's release does not roll back by depth alone.
* Tests: un-ignore both demonstrations. Add the same cancellation case for the re-run path
  (cancel during the second run).

### R97-02 (minor): the R94-12 fix does not cover `transact_owned`

*Where:* `bus.rs:460` (`Bus::transact` re-runs only if `notifier.sent() > 0`) against
`txn.rs:135-156` (`transact_owned` re-runs on any commit-time `54000` when the bus is
`postgres`). `BusTx` counts no sends. All five producers use `transact_owned`; no production
code calls `transact`.

*Effect:* a body that sent nothing (the quarantine no-op path, a refresh rotation, an ingest
with no fresh event) and whose commit fails with `54000` for another reason (a deferred
trigger or constraint raising a program-limit error) is re-run, counted as a full-queue re-run,
logged at `error` as "notification queue full", and raises the RE-18 flag, which makes every
instance run catch-up. Today no production trigger raises `54000`, so the impact is misleading
logs and counters, not wrong data. It is minor because the review T2.94 asked for one policy
and the ADR (amendment item 2) says the two entry points share it.

*Evidence:* `r97_02_transact_owned_does_not_rerun_a_body_that_sent_nothing`: `runs 2, re-runs
1, flag true, result Ok(())`.

*Fix:* count sends in `BusTx` (`send`, `send_rf`, as `Notifier` does) and re-run only if the
first run sent at least one. Better: let both entry points share one function for the policy
decision. Un-ignore the test.

### R97-03 (minor, ADR): the outage `Goodbye` without readiness when the session endpoint is down

*Where:* `runtime.rs:1065-1070` (`local_fault` requires `own_send_ok`), `runtime.rs:857-862`
(`leader_task` sets `own_send_ok = false` while the leader session is down),
`runtime.rs:1143-1182` (outage rule: listener down, pool answers, peer healthy).

*Scenario:* instance A cannot reach the session endpoint (`CSL_DATABASE_SESSION_URL`, e.g. a
direct endpoint whose route from A's host is broken) while its main URL works and B is
healthy. A's listener and leader session are both down. After 30 s the outage rule sends
`Goodbye{server_shutdown}`, as the ADR says. But readiness condition 1 is "this instance's own
`hb` send succeeded and no echo came", and A's sends fail, so A stays at 200. The load balancer
keeps routing reconnects to A, so about 1/N of the clients land on A again, and no second
`Goodbye` follows in this outage. They get delivery only from catch-up and revalidation.

The code follows the ADR text: RE-10 deliberately keeps a failed `hb` send from being a
readiness event (a full queue fails every instance's send). But that reason does not apply
when condition 2 holds: another instance's bus works, so the fault is local.

*Fix (Agent 01, ADR):* let condition 1 also hold when the listener has not been listening for
longer than the readiness window. Condition 2 still has to hold, and the main pool must answer
(the same inputs as the outage rule). Or document that the `Goodbye` is best-effort in this
case. Test: both dedicated connections cut, peer healthy, so `ready()` is false and the
`Goodbye` goes out.

### R97-04 (nit): the outage clock follows `listening()`, not the echo

*Where:* `runtime.rs:1143-1153`.

* A half-open listener stays `listening()` until the watchdog drops it (echo timeout 10 s plus
  up to one 2.5 s period). The `Goodbye` therefore goes out about 42 s after a silent loss,
  not 30–31 s (amendment item 13 says "30–31 s after the listener failed").
* A listener whose every new connection goes half-open again resets the clock at each
  `LISTEN` (`*o = OutageState::default()`), so it never sends the `Goodbye`. Readiness does
  go to 503 here (`unechoed_since` is not reset by a reconnect), so new clients are steered
  away, but the sockets already on A stay.

*Fix (optional):* start the clock at the last echo (`unechoed_since` or `echo_at`) instead of
the first tick that sees `!listening()`. Reset it only after an echo has arrived on the new
listener. Or amend the ADR's "30–31 s" to "30–31 s after detection".

### R97-05 (nit): R94-04 makes R94-11's repeats last for the whole listener outage

*Where:* `runtime.rs:617-622` and `:768-774` (a loss on every failed attempt and on every
watchdog period while the listener is down), `handlers.rs:352-375` (step 3).

The catch-up storm is bounded: `catch_up_due` (`runtime.rs:453-478`, `last_run` set at `:484`) lets one run start per
`catch_up_interval` (5 s), because `last_run` is set when a run starts. The watchdog reports
every 2.5 s, failed reconnects at most every 5 s (backoff), and each run is one query per step
plus the new outbox rows. That is the intended poll.

But each run resends every `detected`/`delivered` highlight of the last `60 s + 5 s` to its
local owner (R94-11). Before T2.95 that happened once per listener loss. Now it happens every
5 s for as long as the listener stays down: about 13 pushes per highlight. Each push also runs
a no-op `UPDATE … WHERE status = 'detected'`. The desktop drops repeats, so this is not wrong,
but R94-11's delivered-here set is now worth doing before phase 3.

### R97-06 (nit): the encode-failure flag is raised before the fact commits

*Where:* `bus.rs:357-364`. `send_on` calls `flag_raise()` inside the transaction, before
`COMMIT`. If a flagged `hb` is sent while the body is still running, it announces (and clears)
the flag before the fact is visible, and the receivers' catch-up misses it. A body that rolls
back afterwards leaves a spurious flag.

It is unreachable today: only `Rf` can exceed the cap, and both `BusTx::send` and
`Notifier::send` chunk it (150 ids measure 5,915 bytes). The only over-cap path,
`send_standalone` with an unchunked `Rf`, carries no fact.

*Fix (optional):* record "an encode failed" in `BusTx`/`Notifier`, and raise the flag in the
helper after the commit succeeded, as for the `54000` re-run.

### R97-07 (nit): benign `single`-mode differences

* `run_once` sends `BEGIN`, `COMMIT` and `ROLLBACK` with `sqlx::query(...)`, i.e. as prepared
  statements over the extended protocol. `pool.begin()` sent them as simple queries. The
  semantics are the same. Each pool connection caches three more statements.
* `quarantine_tx` returns `None` on `changed == 0` and the helper `COMMIT`s the transaction
  (locked collection rows, nothing written). Before, it called `tx.rollback()`. This is the
  same as amendment item 4 for refresh, but item 4 does not mention the verifier.
* `quarantine_from` (`verifier.rs:516-526`) logs `clip quarantined notified_sockets = 0` in
  `postgres` mode, where delivery is the listener's. Log `delivery = "bus"` instead.
* `rotate_refresh`'s invalid paths now bump the counter after the `COMMIT`. If that `COMMIT`
  fails (connection lost), the client gets 500 instead of 401. This is negligible.

## 2. Status of the T2.94 findings

| Id | Status | Evidence (code at `a02e5f9`) |
|---|---|---|
| R94-01 | **closed** | `enqueue` stores `t_lost_at_receipt` (`runtime.rs:549-561`). `handler_failed` → `report_loss_at(Some(t))` takes `min(pending, t, t_lost)` (`:442-450`, `:818`, `:827-831`). `rf` uses the current value (step 1 has no window). Both R94-01 tests pass. With the fix reverted locally, the scaled test (4 s queue, 1 s margin) **fails** (§5), so it guards the fix without the 65 s run. |
| R94-02 | **closed** | `ready()` evaluates `peer_healthy()` also while latched; without a healthy peer it unlatches and answers 200 (`runtime.rs:1092-1125`). My T2.94 test is un-ignored and unchanged and passes. |
| R94-03 | **closed** | The `pending_loss()` term is gone. Release = echo since the latch, `catch_up_ok_gen >= reconnect_gen`, no fault (`:1106-1112`). With the fix reverted the test failed 2 of 3 runs: it guards the fix probabilistically (§5). |
| R94-04 | **closed** | `SessionEnd::Failed` reports a loss (`:617-622`). The watchdog also reports one every period while the listener is down after it has worked (`:768-774`). This is needed because sqlx's pool connect retries inside `connect_timeout`. It is bounded to one run per 5 s (R97-05). The test fails with the fix reverted (§5). |
| R94-05 | **closed** | `catch_up_completed()` is incremented with the `RunRecord` (`:500-511`). All five predicates and the review test wait on it. `adr0018_phase1a` passed 5 of 5 here (Agent 08: 10 of 10). |
| R94-06 | **closed** | `BusTx::send` and `Notifier::send` chunk `Rf`. An encode error is logged, counted and flagged, and returns `Ok` (`bus.rs:357-364`). Test `an_encoder_error_never_aborts_the_fact`. See R97-06 for the flag's timing. |
| R94-07 | open (phase 2, planned) | The ADR adopted it as task 11 (amendment item 16). |
| R94-08 | open | `probe_task` is still not stop-aware inside `probe_once`. `Cluster::shutdown` still drops, not aborts, a handle whose 6 s expired (`runtime.rs:1484-1485`). The `AppState → ClusterStatus → StateHandlers → AppState` cycle remains. Before phase 3. |
| R94-09 | **closed** | `c >= 1` is the flag (`bus.rs:207`). Unit test `the_decoder_accepts_any_catch_up_value_from_one`. |
| R94-10 | **closed** | `sent` is cleared when `LISTEN` is (re-)established, before `listening` is set (`runtime.rs:669-675`). T2.95 had no dedicated test. My guard `r94_10_stale_registrations_do_not_kill_the_fresh_listener` passes on the reviewed code and failed 3 of 3 runs with the fix reverted (§5). |
| R94-11 | open (nit) | Unchanged; more frequent now (R97-05). |
| R94-12 | **partially closed** | Fixed in `Bus::transact`, with the same-backend assertion, no flag after a failed re-run, and no re-run without a send (phase1a case 4–5). Not fixed in `transact_owned`, which every producer uses: R97-02. |
| R94-13 | open (optional) | Unchanged; the ADR accepts the `cfg(debug_assertions)` gate (amendment item 14). |
| R94-14 | **closed** | `log_degraded_if_due` runs in the watchdog and queries the peer only when a log is due (`:721-745`, `:767`). The degraded test waits for the log without polling readiness. Agent 13's `health_uri` note is still pending (phase-3 docs). |

## 3. Checklist (§12 items 1–16, A.8, B.8) for phase 1 as a whole

| # | Item | Status |
|---|---|---|
| 1 | `rf` in-transaction; local close direct; handler predicate = `family_alive` | **OK.** `send_rf` inside the body, before the helper's `COMMIT`, at all three sites (`auth/mod.rs:355,421`, `refresh.rs:367`); `hub.revoke_families` after the helper returns, in both modes (`auth/mod.rs:363,429`, `refresh.rs:244`). Handler: `ALIVE_FAMILIES_SQL`, a missing row counts as dead (fail closed); a database error is a loss (`priority_task`), retried by step 1. Rolled-back revocations send nothing (test). No other revocation site exists (`grep` of `revoked_at =` and `revoke_*`). |
| 2 | Every `Err`/missed heartbeat is a loss; supervised; readiness follows the heartbeat | **OK**, including failed reconnects (R94-04) and the latch (R94-02/03). |
| 3 | Leader session, fencing, demotion, lease check | `PgConnection`: OK. The rest: **N/A until phase 2.** |
| 4 | Encoder only enum fields; decoder ignores/counts unknown `v`/`k`; size test at 1,000 | **OK**, now also through `send` (R94-06). |
| 5 | No snapshot/stats writes over the pool in `postgres` mode | **N/A until phase 2** (`main.rs` `sink.flush()` still on the pool; `serve` refuses `postgres`). |
| 6 | Key ring and refresh counters on their own tickers | **OK** (unchanged). |
| 7 | `single`: suite unchanged, guard only in `serve`, new tables empty | No NOTIFY and no cluster row on any producer path (test `single_mode_producers_send_no_notify_and_write_no_cluster_rows`). The order of the direct hub calls is unchanged: commit → hub (revocations), commit → counters → hub (reuse), commit → deletion queue → hub (quarantine), persist → `publish_ingest` → `run_highlights` (ingest). The non-ADR test suites are unchanged. **Not met: R97-01** (cancellation now leaks a transaction). See also R97-07. |
| 8 | `54000` re-run on every `NOTIFY` transaction; the leader does not demote | `rf` ×3, `cq`, `in`: **OK** through `transact_owned`; each has a trigger-forced `54000` test where the fact commits (revocations close the origin's sockets, the plugin gets its ack). `hl` producer and demotion: **N/A until phase 2.** R97-02 for the no-send case. |
| 9 | `hb` inline; overflow without reconnect; readiness and the RE-6 `Goodbye` use other instances' `echo_at` | **OK.** The `Goodbye` checks `peer_healthy()` (`echo_at` within 30 s) and that the pool answers (`db_now` within the 3 s op timeout); see R97-03 for readiness. |
| 10 | Fenced upserts in `INSERT … SELECT … WHERE` form | **N/A until phase 2.** |
| 11 | Handler database errors set `t_lost` | **OK** (R94-01 closed). |
| 12 | `hb` own transaction, `synchronous_commit = off`, `lock_timeout`; only lease errors, connection failure or client timeout close | **OK** (unchanged). |
| 13 | `c` set after a re-run, cleared only by a successful flagged send, decoded inline | **OK.** `transact_owned` raises the flag only after the re-run commits (`txn.rs:146-149`). Encode errors: R97-06. |
| 14 | `S` before step 1; `t_lost` advances after all steps; captured `t_lost` survives failed runs | **OK** (unchanged). |
| 15 | The re-run re-executes the whole body from `BEGIN`; in-memory effects after the final commit | **OK.** `transact_owned` calls the closure again. The refresh body recomputes `now` and re-reads every row. After the rollback the verdict reaches `Reuse` again. The one exception: time passing `t_exp`/`f_exp` between the two runs turns it into `Invalid` (401, no revocation), the same verdict a request arriving those milliseconds later gets today. Counters, `hub.revoke_families`, the verifier's `hub.send` and `delete_queued`, and the ingest fan-out all run after the helper returns (`Effect`, `quarantine_from`, `ingest`). |
| 16 | `54000` on the startup probe does not fail startup | **OK** (unchanged; R94-08 open). |

## 4. Specific checks requested

**Single mode byte-for-byte.** No `NOTIFY`, no outbox row, the same direct hub calls in the
same order after commit (§3 item 7). Revocation: `hub.revoke_families` still runs after the
commit (`auth/mod.rs:363,429`), and for reuse after the counter (`refresh.rs:241-245`), as
before. Differences: R97-01 (blocker) and R97-07 (benign).

**RE-9 on every NOTIFY-carrying transaction.** All four phase-1 producers (`rf` at three
sites, `cq`, `in`) go through `transact_owned`. A commit-time `54000` re-runs the body once,
from `BEGIN` on the same connection, without notifications; the RE-18 flag is raised after the
re-run commits. A second failure is returned. Encode errors never abort the fact (R94-06). The
re-run of `persist_in` rebuilds `IngestOutcome` from scratch (counters, `event_matches`), so
the ack is not doubled. The outbox row is written in the re-run too, so catch-up finds it.

**`rf` handler fails closed.** Yes: only families held by a local socket are checked; a family
that is missing, revoked or expired is closed; a database error is a loss, and catch-up step 1
checks every local family when the database answers (test
`an_rf_handled_while_the_pool_is_failing_closes_the_socket_by_catch_up`).

**`hl`/`cq` owner and horizons.** Both take the owner from the row (`user_id`, `owner_id`),
never from the payload. They ignore `hl` unless `status IN ('detected','delivered')` and
`created_at > now − 300000`, and `cq` unless `quarantined_at > now − 600000`
(`handlers.rs:270-317`). Both skip the read when the instance has no socket. `cq`'s reason is
the single constant (`REASON_SHA256_MISMATCH`), the only reason `quarantine_from` writes.

**`in` handler and `event_matches`.** `fan_out` reads `seqs` and `event_matches` from the
outbox row, loads only `payload, seq` from `telemetry_events` by primary key, and maps each
event's match id by `seq` (`handlers.rs:178-204`). It never reads `telemetry_events.match_id`.
`event_matches` is pushed in the same loop iteration as `accepted` (`telemetry.rs:453-454`), so
the arrays are parallel. A NULL column means no per-event match. The seq conversion
(`i64::try_from(..).unwrap_or(i64::MAX)`) matches the one of the event insert. The 10 min
horizon applies outside catch-up only; the processed set keeps a repeated `in` from fanning out
twice (test). The migration is expand-only: a nullable `uuid[]` without a default, so no
rewrite. Older builds ignore the column.

**Refresh endpoint and the empty `COMMIT`.** The early returns that used to drop the
transaction are the token-not-found case (no row, so no lock) and the family-gone case (token
row `FOR UPDATE`, successor `FOR SHARE`, a clamp `UPDATE` that matched no row). They now end
with `COMMIT` of a transaction that wrote nothing.
* Locking: the locks end at `COMMIT` instead of at the deferred `ROLLBACK`. Before, that
  rollback was flushed by the pool's release ping after the response; now the locks are
  released *earlier* (before the response).
* Isolation: the default READ COMMITTED, as before.
* Timing: one awaited round trip on the not-found path, which makes it closer to the paths that
  already committed, not further apart.
* Reuse detection: it depends on the committed `used_at`/`successor_id` and on the row locks,
  and an empty `COMMIT` changes neither. The verdict is unchanged in the re-run (§3 item 15).
I see no security implication. The cancellation hazard of the same change is R97-01.

**Outage `Goodbye` (30 s, pool answers, peer healthy, once per outage).** The rule is
implemented as written (`runtime.rs:1143-1182`):
* a 1 s poll starts the clock at the first tick that sees `!listening()`;
* `!sent` and 30 s are checked under the lock;
* the pool is checked with `db_now` within the op timeout;
* `peer_healthy()` is checked;
* `listening()` and `sent` are re-checked before sending;
* `goodbye_all_keep_serving` does not mark the hub closing;
* the state lives in the status, so a supervised restart cannot send twice.
The five tests cover the positive case, the background task, no peer, every listener down, and
the database unreachable. Gaps: R97-03 (readiness) and R97-04 (clock start).

**New defects from the fixes.** The watchdog reports a loss every period while the listener is
down (R94-04). Catch-up is still at most one run per 5 s (`catch_up_due`, `last_run` set at the
start of a run, also for failed runs). Each failed run re-arms `pending` and notifies, but waits
out the interval, so there is no busy loop. A run that takes longer than 5 s to fail (a pool
acquire timeout) is followed by the next at once, bounded by that timeout. No storm. The
side effect is R97-05. The R94-10 clear can drop the registration of an `hb` that commits just
after `LISTEN`; its echo is then ignored, which is harmless.

## 5. Tests performed

PostgreSQL 16.15 local (`pg_ctlcluster 16 main start`), test databases per test as in
`tests/common`. No S3 emulator is needed for these suites. Build in a separate target
directory.

* `cargo test -p csl-api --test adr0018_phase1b`, 5 runs: `test result: ok. 23 passed; 0 failed`
  each (19.8–21.1 s).
* `cargo test -p csl-api --test adr0018_review_t294`, 3 runs: `test result: ok. 5 passed; 0
  failed` each (66.6–66.8 s).
* `cargo test -p csl-api --test adr0018_phase1a`, 5 runs: `test result: ok. 29 passed; 0 failed`
  each (13.6–14.3 s).
* `cargo test -p csl-api --test adr0018_review_t297 -- --include-ignored`: `1 passed; 3 failed`
  (the R94-10 guard passes; the three demonstrations fail at their requirement assertions, as
  quoted in §1). Without `--include-ignored`: 1 passed, 3 ignored.

**Fixes reverted locally** (the source was restored after each; nothing of it is committed):

| Fix reverted | Test | Result with the revert | Judgement |
|---|---|---|---|
| R94-01 (`handler_failed(…, None)`) | `r94_01_scaled_the_receipt_time_t_lost_is_used_for_any_margin` | 2 of 2 runs **failed** (assertion at `adr0018_review_t294.rs:199`, nothing delivered) | Guards the fix. The T2.95 caveat that the scaled variant was not run against old code is now settled. |
| R94-03 (`&& pending_loss().is_none()` restored) | `r94_03_the_latch_releases_although_a_loss_is_always_pending` | 2 of 3 runs **failed** ("timed out waiting for: A is ready again"), 1 passed | Guards it **probabilistically**. With the old term the release needs a moment when the flood has not yet re-armed `pending` after a run took it, which on the current-thread runtime does happen at times within 6 s. This is the T2.95 caveat. Acceptable as a regression test (it failed 2 of 3); optional hardening: count the `ready()` calls that see a pending loss and assert at least one returned `true`. |
| R94-04 (both `report_loss` calls removed) | `r94_04_catch_up_keeps_polling_while_only_the_listener_is_down` | **failed**: "0 runs in 3 s" | Guards the fix. |
| R94-10 (the clear at `LISTEN` removed) | my `r94_10_stale_registrations_do_not_kill_the_fresh_listener` | single-round version: 3 of 5 runs failed; final three-round version: 3 of 3 runs **failed** (rounds 0, 2 and 1) | Guards the fix. Whether the watchdog ticks before the first echo drains the stale entries is a race (the R94-10 effect itself is one), hence three rounds. On the reviewed code: 3 of 3 passes after the change, 5 of 5 for the single-round version, plus the runs below. |

Final runs of `adr0018_review_t297` on the reviewed code: three runs of `1 passed; 0 failed; 3
ignored`. With `--include-ignored`: `1 passed; 3 failed` (the three demonstrations).
`cargo fmt --all --check` passes. `cargo clippy -p csl-api --tests -- -D warnings` passes.

R94-02 was not reverted: its test is my T2.94 demonstration, which failed against the code
before the fix. R94-05 and R94-12 (`transact`) are test or bookkeeping changes that I checked by
reading. R94-09 has a unit test. R94-14's test waits for a log that only the watchdog now
emits.

## 6. Method notes

* R97-01 was found by reading `txn.rs` against sqlx 0.8.6's pool release path and confirmed by
  the two tests. `Bus::transact` (phase 1a) is not affected: it uses `conn.begin()`, whose
  `Transaction` queues the rollback on drop.
* The revert experiments use one-line source edits (scratch script, not in the repository),
  each followed by `git checkout` of `runtime.rs`.

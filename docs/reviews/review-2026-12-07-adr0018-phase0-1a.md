# ADR-0018 implementation review: phase 0 (T2.86) and phase 1a (T2.89)

Task T2.94. Reviewer: Agent 11 (independent review). Date: 2026-12-07. Code read at `451ad00`
(the last change under `services/api/src/cluster*` is `f7d4535`). Phase 1b (tasks 8–10 and 17)
is being built in parallel and is not reviewed here.

Read for this review:
* DECISIONS.md ADR-0018 in full, including the T2.87 amendment and both lead decisions.
* My design review `docs/reviews/adr-0018-design-review-2026-12-07.md`: §12 and the A.8 and B.8
  additions (items 1–16).
* Agent 08's report sections T2.86 and T2.89 (`docs/agents/AGENT-08a-backend-integration.md`).
  I checked each claim against the code and did not rely on the report's conclusions.
* Code: `services/api/src/cluster.rs`, `cluster/bus.rs`, `cluster/runtime.rs`,
  `cluster/handlers.rs`, the cluster parts of `config.rs`, `maintenance.rs` (prune),
  `state.rs` (`install_cluster`), `app.rs` (`/health/ready`), `lib.rs`, `main.rs`
  (`serve_api`), `hub.rs` (`local_families`), `realtime.rs` (`publish_inner`, `family_alive`),
  `telemetry.rs` (`persist_batch`, for ambiguity 7).
* Migration `20261219100001_adr0018_cluster.sql`.
* Tests `tests/adr0018_phase0.rs` and `tests/adr0018_phase1a.rs`.

No production code was changed. I added two demonstration tests in a new file,
`services/api/tests/adr0018_review_t294.rs`, both `#[ignore]`d with their finding ids (R94-01,
R94-02). Both fail against the code as reviewed, at the assertion that states the ADR's
requirement (method in §6).

## Verdict

* **Phase 0 (T2.86): accepted.** The guard, config, migration, prune and tickers match the
  ADR as amended in T2.87. `single` mode is unchanged. Its only extra connection is the guard's,
  opened from `serve` only. `postgres` still refuses to start in `serve`. I found no defect in
  phase 0. R94-07 is a planning note for phase 2.
* **Phase 1a (T2.89): accepted with fixes.**
  * The commit helper, encoder and decoder, inline `hb` handling, `hb` transaction, RE-18 flag
    and RE-21 bookkeeping are correct.
  * **Phase 1b may proceed now.** Its producers build on `Bus::transact`, which I found correct.
    R94-06 must be fixed together with the first producer.
  * **Phase 1a may proceed to phase 2 after R94-01, R94-02, R94-03, R94-04 and R94-05 are
    fixed.** The phase-2 change that removes the `serve` refusal must not land before these
    fixes. The two `#[ignore]`d tests must then pass with `#[ignore]` removed, and
    `adr0018_phase1a` must pass 10 runs in a row.
  * Fix R94-08..R94-14 before phase 3 at the latest.

## 1. Findings

Severities: **blocker** stops the merged work now; **major** must be fixed before `postgres`
mode can start (phase 2); **minor** should be fixed before phase 3; **nit** is optional.
I found no blocker.

| Id | Severity | Summary |
|---|---|---|
| R94-01 | major | A handler error takes `t_lost` when the handler fails, not when the message was received. After more than 60 s in the FIFO queue, a failed `in`/`hl` falls outside the catch-up window and is never delivered (demonstrated). |
| R94-02 | major | Once readiness is latched at 503, it ignores condition 2. If the healthy peer goes away, no instance is ready (demonstrated). |
| R94-03 | minor | Releasing the latch also requires `pending_loss() == None`, which any `CONNECT` role can keep false with a flood. |
| R94-04 | minor | Failed listener reconnects report no loss, so catch-up does not poll while only the listener is down. |
| R94-05 | minor | Flaky test: `two_losses_within_the_interval_give_one_run` failed in 1 of 10 runs. Its wait predicate also appears in four more tests. |
| R94-06 | minor | An encoder error in `Notifier::send` aborts the fact's transaction, so a notification decides whether its fact commits (against RE-9). |
| R94-07 | minor | The T2.89 report gives a `postgres`-mode connection budget of +3; the ADR's is +2. Phase 2 must not start the phase-0 guard in `postgres` mode. |
| R94-08 | minor | Shutdown leaks: `probe_task` can outlive `Cluster::shutdown`, and an `Arc` cycle keeps state and pool alive. |
| R94-09 | nit | The decoder accepts only `c == 1`. Accept any `c >= 1` now, for forward compatibility (helps the open point, §4 item 8). |
| R94-10 | nit | `hb` sends registered during a listener reconnect gap can make the watchdog kill the fresh listener. |
| R94-11 | nit | Catch-up step 3 resends the same highlights on every run (about 13 times in a 60 s bus outage). |
| R94-12 | nit | The commit helper re-runs on any commit-time `54000`, even when nothing was notified. Two test assertions are missing. |
| R94-13 | nit | Test hooks are gated by `cfg(debug_assertions)`. This is adequate; a dedicated feature would be cleaner. |
| R94-14 | nit | "cluster bus degraded" is logged only when something polls `/health/ready`. Compose and Caddy poll `/health`. |

### R94-01 (major): a handler error captures `t_lost` too late

*Where:* `runtime.rs:727-731` (`handler_failed` calls `report_loss`), `runtime.rs:394-401`
(`report_loss` captures the *current* `t_lost`), `runtime.rs:479-504` (enqueue keeps no
receive-time state), `runtime.rs:698-723` (FIFO worker).

*Failure scenario:* RE-12 says a failed handler "does not drop its message: it sets `t_lost`
and schedules catch-up". RE-21 says a loss captures `t_lost` "when it is detected". For a
handler error the code takes "detected" to mean the moment the handler fails.

The message may have waited in the 4,096-entry FIFO queue for a long time before its handler
ran. Meanwhile two things move `t_lost` past the message's commit:
* The listener keeps recording `hb` echoes inline, by design (RE-10).
* Catch-up runs on the same FIFO task advance `t_lost` to their start `S`.

The likely case: the main pool is saturated or slow. Handlers then queue behind pool acquire
timeouts, and that same condition is what makes them fail. The listener and the leader session
use dedicated connections, so echoes keep arriving: `a_saturated_main_pool_does_not_affect_the_echo`
tests exactly this. Once a message has queued for more than the 60 s margin, its handler's
failure produces this window:
`window_start = t_lost(now) − 60 s > created_at(row)`.

Step 2 then never selects the outbox row, and step 3 never selects the highlight. The batch's
`MatchUpdate`/feed and the `HighlightDetected` are lost on that instance, with no backstop:
revalidation covers only revocations.

The ADR's task-7 test ("a handler error during a 90 s database outage while echoes keep
arriving") is implemented as `handler_errors_during_an_outage_are_delivered_by_the_retry`. In
that test the handler fails at once, with no queueing, so it misses this case.

*Evidence:* `adr0018_review_t294::r94_01_a_handler_error_after_a_long_queue_wait_is_still_delivered`.
The `in` handler is blocked for 65 s while echoes continue, then fails once. Result: the run's
window starts at the failure time, and nothing is delivered:
`window start Some(RunRecord { window_start_us: 1796661494197056, started_us: 1796661494224444 }), got []`.

Controls, with the same test temporarily parameterized and then restored:
* 2 s of queueing and a failure: delivered by the retry (pass).
* 2 s of queueing and no failure: delivered live (pass).

*Fix:* capture `t_lost` when the message is received, and use it on failure.
* `dispatch` reads `t_lost` once per message and stores it in the queued item
  (`Fifo::In { outbox, t_lost_at_receipt }`, and the same for `Hl`/`Cq`).
* `handler_failed` calls a new `report_loss_at(t)`, which sets
  `pending = min(pending, t, current t_lost)`.
* `rf` needs no change (step 1 has no window), but may use the same API.
* Extend the existing test: block the handler for longer than one catch-up interval while
  echoes arrive and a catch-up runs, then fail it. Today's 60 s margin makes that real-time
  test slow. Make the margin a `ClusterConfig` field so the test can scale it down. The fix
  does not depend on the margin's size.

### R94-02 (major): the readiness latch ignores condition 2

*Where:* `runtime.rs:992-1006`.

*Failure scenario:* Decision 2 says `/health/ready` "answers 503 **only when both hold**":
(1) a local fault, and (2) another live instance's bus works. RE-10 exists so that the cluster
never ends up with no ready instance.

Once `latched` is set, `ready()` returns `false` until an echo has arrived and catch-up has
finished. It never evaluates condition 2 again. Scenario with N = 2:
1. A's listener path breaks (a half-open NAT path, or `max_connections` reached so the listener
   cannot reconnect). B is healthy, so A correctly goes to 503.
2. B then goes away: it crashes, or a rolling deploy replaces it.
3. Condition 2 is now false, but A stays at 503.
4. No instance is ready, although A serves HTTP normally. Fly routes nothing.

The ADR's hysteresis sentence ("returns to 200 only when an echo has arrived again and the
post-reconnect catch-up has finished") protects against flapping. It is not an exception to
"only when both hold".

*Evidence:* `adr0018_review_t294::r94_02_a_latched_instance_returns_to_200_when_no_peer_is_healthy`.
A's listener goes through a relay that stops; A reaches 503. B shuts down, and its row is
deleted. 300 ms later `ready()` is still `false` (assertion at line 300).

*Fix:* while latched, also evaluate `peer_healthy()`. If it is false, release the latch, return
`true` and log the throttled "cluster bus degraded" error. Keep the echo and catch-up conditions
for the case where a peer is healthy. Add the test above, un-ignored.

### R94-03 (minor): releasing the latch depends on `pending_loss()`, which an attacker can keep set

*Where:* `runtime.rs:998-1000` (`&& self.pending_loss().is_none()`).

*Failure scenario:* the latch is released only when `catch_up_ok_gen == reconnect_gen` **and**
no loss is pending. Several things set a pending loss again within microseconds of each run:
* a queue overflow during a notification flood, which any role with `CONNECT` can cause;
* a peer's repeated flagged `hb`;
* failing `hb` sends.

During such a period a latched instance (R94-02 aside) cannot return to 200, even after its echo
and its post-reconnect catch-up. The ADR requires only "the post-reconnect catch-up has
finished", and the generation comparison already expresses that.

*Fix:* drop the `pending_loss().is_none()` term. If the intent is "a catch-up that started after
the reconnect has finished", `catch_up_ok_gen >= reconnect_gen` already says so.

### R94-04 (minor): failed listener reconnects report no loss

*Where:* `runtime.rs:560-568`. The `SessionEnd::Failed` branch only sleeps. Losses are reported
only when an established session ends (`:636-647`) and after LISTEN is re-established
(`:610-615`).

*Failure scenario:* the listener cannot reconnect while the leader session still works. Example:
the server is at `max_connections`, which refuses new connections but keeps the existing leader
session. Then:
* catch-up runs once, at detection;
* `hb` sends succeed, so they report no loss;
* the watchdog acts only while `listening()`;
* so no further catch-up runs until the listener is back.

Effect while the listener stays down:
* A revocation for a local socket waits for revalidation (≤ 60 s). That is inside the ADR's "in
  any case" bound, but the catch-up bound of about 15 s does not hold.
* `hl` and `in` facts wait until the reconnect.

The leader side does the opposite on purpose: T2.89 ambiguity 6 counts every interval while it
is down as a failed send. The ADR's listener rows ("Missed notifications", Failure modes) expect
catch-up polling whenever notifications cannot arrive.

*Fix:* in the `Failed` branch, call `report_loss()`. Catch-up then polls every
`catch_up_interval`, at most once per 5 s by construction. Test: make the listener URL point to
a closed port after the first session, and assert that catch-up keeps running.

### R94-05 (minor): flaky test and a racy wait predicate

*Where:* `tests/adr0018_phase1a.rs:1717-1721`. The cause is in `runtime.rs:440` and `:456`:
`catch_up_runs` is incremented when a run *starts*, and the `RunRecord` is pushed when it *ends*.

*Failure:* I ran `cargo test -p csl-api --test adr0018_phase1a` ten times. Nine passed. Run 3
failed in `two_losses_within_the_interval_give_one_run`, with an index out of bounds at 1721:27.
The wait condition `catch_up_runs() == 1 && pending_loss().is_none()` is already true while the
run is still executing, so `s.runs()[0]` can be empty. Four more tests wait on the same predicate
before asserting effects:
* `catch_up_closes_a_socket_whose_family_row_is_gone`;
* `an_outbox_row_committed_during_the_gap_is_processed_once`;
* `catch_up_delivers_detected_and_delivered_highlights_of_local_users`;
* `handler_errors_during_an_outage_are_delivered_by_the_retry`, through its `pending_loss` wait.

Those four pass today only because a 300–400 ms drain follows. The T2.89 report says 10 of 10
consecutive runs passed; the race is still there.

*Fix:*
* Add a `catch_up_completed()` counter, incremented with the `RunRecord`, or wait on
  `runs().len()`.
* Use it in every "a run finished" predicate.
* Re-run the file 10 times.

### R94-06 (minor; fix with the first 1b producer): an encoder error aborts the fact

*Where:* `bus.rs:343-359` (`send_on` maps `EncodeError::TooLarge` to `sqlx::Error::Protocol`),
`bus.rs:474-483` (`Notifier::send` is public for every `Message`, `Rf` of any length included).

*Failure scenario:* a producer calls `notifier.send(tx, Message::Rf { families })` with more
than about 180 ids, instead of `send_rf`. The body then returns `Err` and the **revocation
rolls back**. RE-9's rule is that a notification never decides whether its fact commits.
`rf` is the only kind that can exceed the cap.

*Fix:*
* Make `Notifier::send` chunk `Rf` itself, or make `send` refuse `Rf` at the type level, for
  example with a separate `NotifyKind` without `Rf`.
* Also treat any encode error as "not notified": log `error` and raise the RE-18 flag, but
  return `Ok`. The fact then commits and catch-up announces it.
* Test: an `rf` of 1,000 ids through `send` commits.

### R94-07 (minor, phase-2 planning): connection budget and the guard in `postgres` mode

*Where:* AGENT-08a report line 1629 ("`CSL_DB_MAX_CONNECTIONS` + 2 … plus the phase-0 guard
connection"), compared with ADR-0018 Performance budget ("N × (`CSL_DB_MAX_CONNECTIONS` + 2) in
`postgres` mode … the guard check uses the leader session") and T2.87 item 5.

*Risk:* phase-2 serve wiring could keep `Guard::spawn` in `postgres` mode. The guard would then
be a third dedicated connection, and the `CSLSINGL` check would stay off the leader session.

*Fix:* in phase 2, start the `Guard` only in `single` mode. Run `single_instance_live` on the
leader session every 60 s (task 11). Agent 13 uses the ADR's figure, not the report's.

### R94-08 (minor): shutdown leaks

*Where:*
* `runtime.rs:1053-1080` and `:1289-1290`: `probe_task` is neither supervised nor stop-aware
  inside `probe_once`, which can wait for a pool acquire plus `probe_timeout`.
* `runtime.rs:1305-1309`: after the 6 s timeout the `JoinHandle` is dropped, not aborted.
* `state.rs:98` and `handlers.rs:84-88`: the reference cycle `AppState → ClusterStatus →
  StateHandlers → AppState`.

*Failure scenario:* during a full-queue incident, a shutdown can leave the background probe
running past `Cluster::shutdown`. It holds an `Arc<ClusterStatus>` and therefore the pool, and
it can send one more probe after the instance row was deleted. The `Arc` cycle keeps the state,
the hub and the pool alive after shutdown. That costs nothing in the binary, but each test that
installs a cluster leaks a pool.

*Fix:*
* Wrap `probe_once` in `select!` with `stopped`.
* Abort every handle whose timeout expired.
* Hold `Weak<Inner>` in `StateHandlers`, or let `AppState::install_cluster` store a `Weak`.

### R94-09 (nit): the decoder accepts only `c == 1`

*Where:* `bus.rs:206`. The check is `catch_up: obj.get("c").and_then(Value::as_u64) == Some(1)`.
A later sender that puts more information in `c` (see §4, item 8) would be read as "no flag" by
this build. Messages of a newer sender are meant to be covered by the backstops, but this would
silently drop the RE-18 announcement during a rolling deploy.

*Fix:* treat any `c >= 1` as set (`.is_some_and(|c| c >= 1)`), and add a unit test.

### R94-10 (nit): stale `hb` registrations after a listener reconnect

*Where:* `runtime.rs:838-846` registers every send, also while the listener is reconnecting.
`:636-647` clears `sent` only when a session *ends*, and `:664-674` checks only the front entry.

*Scenario:*
1. The listener reconnects with backoff, which takes a few seconds.
2. A send registered in that gap can never echo.
3. Once LISTEN is back, the watchdog can see that entry as overdue (more than 10 s) before the
   next `hb` echo drains it, and kill the fresh listener.

Effect: one needless reconnect, one catch-up, and a `reconnect_gen` bump that can hold a
readiness latch longer.

*Fix:* clear `sent` when LISTEN is (re-)established, before setting `listening`, or record the
listener generation in `Sent` and let the watchdog ignore older generations.

### R94-11 (nit): catch-up step 3 repeats deliveries

*Where:* `handlers.rs:321-343`. Each run sends every `detected`/`delivered` highlight of each
local user created after `max(t_lost − 60 s, now − 5 min)`. During a bus outage or a spoofed
flood, catch-up runs every 5 s and `t_lost` advances 5 s per run, so a highlight is sent to its
owner about 13 times.

The ADR accepts duplicates, and the desktop drops repeated ids. Step 2 has a processed set, so
step 3 could have one too.

*Fix (optional):* keep a "delivered here" set of highlight ids with a 5 min TTL, and skip those
ids in step 3 and in the `hl` handler.

### R94-12 (nit): commit helper details and test gaps

*Where:* `bus.rs:440-457`.

* The helper re-runs on a commit-time `54000` even when the body sent nothing (`enabled()` is
  true in `postgres` mode). A deferred trigger can raise another program-limit `54000`; the
  re-run then doubles the work and fails again, which is harmless but misleading in the log.
  *Fix:* count sends in `Notifier`, and re-run only if at least one was sent.
* Two properties are correct by inspection but not asserted in
  `the_commit_helper_reruns_once_without_notifications_on_54000`:
  * the re-run uses the same backend (`pg_backend_pid()` recorded in both bodies);
  * the RE-18 flag is **not** raised when the re-run fails. In case 4 the flag is already set
    from case 1, so the test cannot tell.
  *Fix:* add both assertions, and reset the flag (a new `PgBus`) before case 4.

### R94-13 (nit): gating the test hooks with `cfg(debug_assertions)` (T2.89 ambiguity 9)

*Assessment:* adequate for safety.
* `PgBus::set_test_hook` and `ClusterStatus::inject_listener_panic` have no production caller.
* The image is built with `cargo build --release` (`services/api/Dockerfile:42`), and the
  release profile keeps debug assertions off (`Cargo.toml:51-55`), so the hooks do not exist in
  the shipped binary.
* `lib.rs:11-12` already uses the same gate for the dev store, with a `compile_error!`.

Two weaknesses:
* `cargo test --release` no longer compiles `adr0018_phase1a`.
* Turning on `debug-assertions` in a release profile, for example to catch overflows, would
  silently compile the hooks in.

*Fix (optional):* a `cluster-test-hooks` feature, enabled by the test harness and guarded like
`dev-memory-store` with `compile_error!` when combined with `not(debug_assertions)`.

### R94-14 (nit): the degraded log and readiness depend on who polls

*Where:* `runtime.rs:1012-1024`. The log is emitted only inside `ready()`. Fly polls
`/health/ready` (`fly.toml.example:44`). Caddy (`Caddyfile:25`) and compose (image
`HEALTHCHECK`) poll `/health`. In a compose deployment with several replicas, the 503 would
never take an instance out of rotation, and "cluster bus degraded" would never be logged.

*Fix:*
* Log "cluster bus degraded" from the watchdog: condition 1 holds and the throttle allows it.
* Agent 13: for N > 1, Caddy's `health_uri` must be `/health/ready` (phase-3 deploy docs).

## 2. Checklist (§12 items 1–16, A.8, B.8)

| # | Item | Status in phase 0/1a |
|---|---|---|
| 1 | `rf` in-transaction; local close direct; handler predicate = `family_alive` | Handler: **OK**. `ALIVE_FAMILIES_SQL` (`handlers.rs:41-42`) is `family_alive`'s predicate (`realtime.rs:169-178`); a missing row counts as dead. Sending in-transaction and the direct local close are **N/A until 1b** (task 8). |
| 2 | Every `Err` and missed heartbeat is a loss; supervised; readiness follows the heartbeat | **OK** (`runtime.rs:616-633` `Ok(None)`/`Err` → loss; watchdog `:654-676`; `supervise` `:1126-1166`). See R94-04 for failed reconnects and R94-02/03 for readiness. |
| 3 | Leader session is a `PgConnection`; ownership predicate; demotion before reconnect; lease check | `PgConnection` and never a pool connection: **OK** (`:773-780`). Fencing, demotion and the lease check are **N/A until phase 2**. |
| 4 | Encoder emits only enum fields; decoder ignores/counts unknown `v`/`k`; size test at 1,000 families | **OK** (`bus.rs:109-143,156-213`; unit tests `:512-615`). See nit R94-09. |
| 5 | No snapshot/stats writes over the pool in `postgres` mode (incl. `sink.flush()`) | **N/A until phase 2.** `postgres` mode cannot start; `main.rs` still calls `sink.flush()` on the pool, which phase 2 must gate. |
| 6 | Key ring and refresh counters on their own tickers | **OK** (`maintenance.rs:405,426,453,462`; test `the_refresh_counter_ticker_is_independent_of_prune`). |
| 7 | `single`: suite unchanged, guard only in `serve`, new tables empty | **OK.** `Bus::local` in `single` (`state.rs:71-76`); `Guard::spawn` only in `serve_api` (`main.rs:213`); no `Cluster::start` in `serve`. Tests `single_mode_flow_never_writes_the_cluster_tables_and_takes_no_lock`, `the_local_bus_never_notifies_and_runs_the_body_once`, `building_states_starts_no_cluster_connections`. One extra connection (the guard), as the ADR allows. |
| 8 | `54000` re-run on every `NOTIFY` transaction; the engine leader does not demote | The helper is **OK**: re-run once from `BEGIN` on the same connection (`conn` reused, `bus.rs:433-456`), no notifications, flag only after the re-run commits, other errors not re-run. Call sites **N/A until 1b**; no demotion on a re-run **N/A until phase 2**. |
| 9 | `hb` in the receive loop; overflow does not reconnect; readiness and the RE-6 `Goodbye` use other instances' `echo_at` | `hb` inline (`:479-498,518-546`) and overflow without reconnect (`:506-516`): **OK**. Readiness uses `echo_at`: OK, but see R94-02/03. `Goodbye` is **N/A until 1b** (task 17). |
| 10 | Fenced upserts in `INSERT … SELECT … WHERE` form | **N/A until phase 2.** |
| 11 | Handler database errors set `t_lost` | They schedule catch-up (`:727-731`), but they capture the wrong `t_lost`: **R94-01 (major)**. |
| 12 | `hb` in its own transaction with `synchronous_commit = off` and `lock_timeout`; only lease errors, connection failure or client timeout close the session | **OK** (`:896-924`; any `Database` error rolls back, no close; a timeout or transport error is `Fatal`; a lease error closes, `:823-831`). Demotion is **N/A until phase 2**. |
| 13 | `c` set after a re-run; cleared only by a successful flagged send; decoded inline | **OK.** The `raised`/`announced` generation counters handle a re-run during an in-flight flagged send (`bus.rs:309-328`, `runtime.rs:834-861`); `c` from any sender, own included, schedules catch-up (`:542-545`). |
| 14 | `S` read before step 1; `t_lost` advances only after all steps; a captured `t_lost` survives failed runs | **OK** (`:433-473`). Captures by handler errors: R94-01. |
| 15 | The re-run re-executes the whole transaction from `BEGIN`; in-memory side effects after the final commit | Helper **OK** (closure re-run, documented `bus.rs:17-24,423-424`). Refresh verdict and side-effect placement at the call sites: **N/A until 1b**. |
| 16 | A `54000` on the startup probe does not fail startup | **OK** (`:1279-1296`; background probe `:1053-1080`). See R94-08 for its shutdown. |

## 3. Specific checks requested

**Commit helper (`bus.rs:425-459`).**
* Re-run once: yes; a second failure is returned (`tx.commit().await?`).
* Same connection: yes; `conn` comes from one `pool.acquire()` and both transactions begin on
  it.
* No notifications: yes; the re-run gets `Notifier { bus: None }`.
* RE-18 flag only after the commit: yes; `flag_raise()` follows a successful
  `tx.commit().await?`.
* Other errors not re-run: yes; body errors are returned before the commit, and non-`54000`
  commit errors in the `Err(e)` arm.
* After a failed `COMMIT`, sqlx's queued `ROLLBACK` is a harmless "no transaction in
  progress" warning. The test proves the re-run commits on that connection.
* Notes: R94-06 (encoder error), R94-12 (nits).

**Listener loss handling.**
* `Ok(None)` and every `Err` end the session as `Established`, then: loss reported, `sent`
  cleared, listener and private pool dropped, immediate reconnect, and a second loss after
  LISTEN (`:616-650,610-615`).
* Overflow drops the message and calls `report_loss` only; `listening` and the connection are
  untouched (`:506-516`; test `an_overflow_runs_catch_up_keeps_the_connection_and_the_echo`).
* `try_recv` is cancelled only by `stop` or `kill`, and both drop the listener. Correct.
* Gap: R94-04.

**`hb` inline before the queues.** Yes: `dispatch` handles `Hb` synchronously, takes no database
call, and only locks a mutex (`:479-498`).

**Echo registration and race.**
* The send is registered before `COMMIT` (`:838-846`), so an echo that arrives before `COMMIT`
  returns is matched.
* A failed send removes its entry (`hb_failed`, `:886-894`).
* The first `hb` of a leader session waits, up to `connect_timeout`, until the listener listens
  (`:806-813`).
* A spoofed echo can be matched only after the real send is registered, and it arrives after
  every notification committed before it. It therefore moves `t_lost` no further than a true
  echo would. I agree with the ADR's argument.
* Residual: R94-10.

**Readiness 503 conditions (`:963-1026`).**
* Condition 1: the latest send succeeded and the oldest successful unechoed send is older than
  15 s.
* Condition 2: `EXISTS` of a row with `id <> self` whose `echo_at` is within 30 s of
  `clock_timestamp()`. It reads the main pool and counts as false on error.
* Both are as specified. The latch: R94-02, R94-03. Lazy evaluation: R94-14.

**Catch-up (`:433-473`, `handlers.rs:299-343`).**
* `t_lost` and `S` semantics (RE-21) are correct:
  * a loss captures the current value;
  * merged losses keep the minimum;
  * a failed run restores its captured value with `min` and wakes the worker;
  * `S` is read with its own statement before step 1;
  * `t_lost = max(t_lost, S)` only after all three steps succeed;
  * echoes move only the current `t_lost`.
* Step 1 fails closed: it checks the families of every local socket, and missing, revoked or
  expired families are closed.
* Step 2 binds the cutoff, already reduced by the margin, as a `bigint` µs parameter through the
  immutable `to_timestamp(float8)`. The test `catch_up_step_2_as_sent_uses_the_created_at_index`
  shows it uses `realtime_outbox_created_idx` without `enable_seqscan` tricks. µs as `float8` is
  exact at today's magnitudes (about 1.8·10^15, under 2^53).
* Step 3 compares in `bigint` ms:
  `bound = max(window_us/1000 − 60000, now_ms − 300000)`, with `now_ms` from the instance
  clock, as the ADR says for instance-written columns.

**`single` mode** opens no connection besides the guard. `postgres` mode still refuses in
`serve` (`cluster.rs:81-96`; CLI test `serve_validates_the_cluster_mode_and_refuses_postgres_in_phase_0`,
which passed).

**`unsafe`/`unwrap`.**
* The crate has `#![forbid(unsafe_code)]` (`lib.rs:8`).
* Non-test code in the cluster module has two `expect`s, both with `// INVARIANT:`
  (`bus.rs:111-112,443-444`).
* The only `panic!` is the debug-only injected panic (`runtime.rs:625-628`).
* Mutexes recover from poisoning (`unwrap_or_else(|p| p.into_inner())`).

**Resource leaks on shutdown:** R94-08. Otherwise:
* every supervised task stops on `stop`, or is aborted after 3 s by its supervisor;
* the listener closes its private pool;
* the leader session sends Terminate;
* the instance row is deleted;
* the phase-0 guard closes its session and aborts after the grace period.

**Phase 0 guard.**
* It checks liveness and the pid on every tick (T2.87 item 3), including when it already holds
  every lock.
* Any error or timeout ends the session, with no retry on the same session.
* Backoff runs from 1 s to 60 s.
* `single_instance_live` filters `database` (T2.87 item 1).
* The guard is started only in `serve` and shut down after `sink.flush()`, so the role locks
  are released last.
* Phase-0 tests: 11 of 11 passed.

**Migration.** Matches the ADR's column types (T2.87 item 6) and indexes (RE-22, RE-23):
`api_instances` is UNLOGGED, and there are no foreign keys. Prune uses `now()` (T2.87 item 2),
and `the_outbox_prune_can_use_the_created_at_index` covers it.

## 4. Agent 08's twelve T2.89 ambiguities

1. **Probe = `hb` with `n = 0`, matched by `m`.** Agree. Other instances ignore it (no `c`), and
   a forged one cannot be matched without the random `m`.
2. **Echo registered before `COMMIT`; the first `hb` waits until the listener listens.** Agree,
   both are necessary. Residual: R94-10.
3. **A second loss after LISTEN is re-established; catch-up not gated on the listener.** Agree.
   Without the second loss the reconnect gap is not covered. Without ungated catch-up a long
   listener outage would delay step 1. See R94-04 for the missing polling.
4. **Minimal `api_instances` upsert in phase 1a.** Agree; condition 2 needs `echo_at`.
   `Cluster::shutdown` deletes the row, which is right for condition 2. Phase 2 must extend this
   upsert and must not add a second writer.
5. **TCP settings read back from `pg_settings`, not `SHOW`.** Agree; both read the same GUC
   state of the session. The listener cannot read back, but it uses the same startup options on
   the same URL, so the leader session's check stands in for it. Add a comment saying so.
6. **While the leader session is down every interval is a failed send; backoff capped at
   `hb_interval`.** Agree. The ADR says the same ("the leader session is down or
   reconnecting"). The listener should be symmetric: R94-04.
7. **`telemetry_events.match_id` equals `event_matches` for the scripted match.** Partly agree:
   one scripted match is not proof. In `persist_batch` the fixup writes `match_id`
   (`telemetry.rs:379-382`), while `event_matches` holds `resolved` (`:383-406`). They are equal
   only because `apply_state` returns its input, except for `MatchStarted`, where it returns the
   `RETURNING id` of the upsert. That id differs from `match_id` only if a match row for the key
   exists outside `existing`. Task 10 (1b) must either write `resolved` in the fixup or add
   `event_matches uuid[]` to the outbox, with a test over every event kind.
8. **Open: a flagged `hb` delayed more than 55 s.** Not a phase-1a defect; the lead carried it to
   the phase-2 review. My view, so phase 2 can decide early: the realistic trigger is this
   instance's leader session being down for more than 55 s while its main pool commits facts,
   for example when the session endpoint is unreachable from one instance. Backstops: `rf` is
   covered by step 1, which has no window, and by revalidation; `hl` and `in` have no backstop.
   Recommended fix:
   * `c` carries the whole seconds since the first un-announced re-run commit, at least 1,
     measured on the sender's monotonic clock from `flag_raise`;
   * receivers capture `min(t_lost, S_now − c s)` (`S_now` from the next run's database read,
     or `now_ms`);
   * this needs R94-09 now and a one-line ADR amendment by Agent 01.
   Otherwise I accept the backstops for `rf` only, and the gap stays documented for `hl`/`in`.
9. **`cfg(debug_assertions)` test hook.** Adequate (R94-13); a feature would be cleaner.
10. **A private one-connection pool for `PgListener`.** Agree. `max_lifetime(None)` and
    `idle_timeout(None)` keep it from recycling the session, and the loop drops it on every
    loss.
11. **The readiness latch is evaluated lazily, on request.** Agree for Fly. Two points:
    * The latch only matters to a poller that saw the 503.
    * The "degraded" log should not depend on polling: R94-14.
12. **503 body "cluster bus unavailable".** Agree. It keeps the `unavailable` code of the
    database case. Agent 01 adds it to API.md.

## 5. Tests performed

* `pg_ctlcluster 16 main start` (already running).
* `cargo test -p csl-api --test adr0018_phase1a`, 10 runs:
  * runs 1, 2, 4–10: `test result: ok. 29 passed; 0 failed; 0 ignored`, about 13.5–15.8 s each;
  * run 3: `test result: FAILED. 28 passed; 1 failed` (`two_losses_within_the_interval_give_one_run`,
    `adr0018_phase1a.rs:1721:27`, index out of bounds). See R94-05.
* `cargo test -p csl-api --test adr0018_phase0`: `ok. 11 passed; 0 failed`.
* `cargo test -p csl-api --lib cluster`: `ok. 9 passed; 0 failed`.
* `cargo test -p csl-api --test cli`: `ok. 6 passed; 0 failed`.
* `cargo test -p csl-api --test adr0018_review_t294 -- --ignored`: `FAILED. 0 passed; 2 failed`.
  This is expected: both fail at their requirement assertions (R94-01 line 179, R94-02
  line 300).
* R94-01 controls (temporary local edit, restored before commit): 2 s queueing with a failure:
  ok; 2 s queueing without a failure: ok.
* `cargo test -p csl-api --test adr0018_review_t294` (default, ignored):
  `ok. 0 passed; 0 failed; 2 ignored`.
* `cargo fmt --all --check`: clean. `cargo clippy -p csl-api --all-targets -- -D warnings`:
  clean.

## 6. Method notes

* The R94-01 test reproduces the failure in real time: 65 s, because the 60 s margin is a
  constant. With the fix, make the margin a `ClusterConfig` field so the regression test can
  scale it down, as the other timings already are.
* The R94-02 test reuses the TCP-relay technique of `a_half_open_listener_is_detected_and_readiness_follows_the_echo`.
* Both tests are in their own file, so Agent 08's parallel phase-1b edits to
  `adr0018_phase1a.rs` do not conflict with them. Agent 08 may move them into that file with
  the fixes.

# ADR-0018 implementation review: phase 2b (T2.104)

Task T2.105. Reviewer: Agent 11 (independent review). Date: 2026-12-07. Code read at `3e6e406`
(T2.104 merged; diff `ea32a40..3e6e406`).

Read for this review:
* DECISIONS.md ADR-0018 in full, with the T2.87, T2.96, T2.99 and T2.103 amendments and the
  lead decisions after each. Decision 4, Decision 2, tasks 14, 15, 16, 19 and 21, the T2.103
  rulings and the "Phase 3, supported" list are the reference.
* My reviews `review-2026-12-07-adr0018-phase0-1a.md` (T2.94), `…-phase1b.md` (T2.97) and
  `…-phase2a.md` (T2.102), in particular its §6.
* Agent 08's report "2026-12-07 - T2.104" (`docs/agents/AGENT-08a-backend-integration.md`).
  I checked every claim against the code and did not rely on the report.
* Code: `services/api/src/cluster/engine.rs` (new), `cluster/runtime.rs`, `cluster/leader.rs`,
  `cluster/health.rs`, `cluster/handlers.rs`, `cluster/bus.rs`, `cluster.rs`, `highlights.rs`,
  `maintenance.rs`, `telemetry.rs`, `seqguard.rs`, `hub.rs`, `state.rs`, `main.rs`,
  `admin.rs`, `monitoring.rs`, `crates/csl-contracts` (`ClusterHealth`), the migrations of the
  diff, `services/api/Dockerfile`, `.github/workflows/ci.yml`.
* Tests: `adr0018_phase2b.rs`, `adr0018_phase2b_fenced.rs`, `adr0018_phase2b_engine.rs`,
  `adr0018_phase2b_serve.rs` (new), the adapted `adr0018_phase2a.rs` and
  `adr0018_review_t2102.rs`.

No production code was changed. New tests are in `services/api/tests/adr0018_review_t2105.rs`:
three `#[ignore]`d demonstrations, R105-01..R105-03. Each asserts the required behaviour and
fails against the reviewed code at that assertion (§5). The fix for a finding removes the
`#[ignore]` of its test.

## Verdict

* **The release build of `csl-api` does not compile** (R105-01, blocker). A field declared
  under `#[cfg(debug_assertions)]` is initialised without the attribute. Every test, the e2e
  job and `tools/qa/e2e.sh` build the debug profile, so nothing in CI notices; the production
  image (`services/api/Dockerfile:42`, `cargo build --release`) cannot be built from `3e6e406`.
  The fix is one line. Until it lands, nothing from this tree can be deployed, in either mode.
* **Apart from that, phase 2b is accepted with fixes.** The design holds in the code:
  * Two instances can never both *write* as engine or maintenance leader. Every fenced write
    still carries the ownership predicate; the R102-06 lease statement now re-validates the
    roles against `pg_locks` on every tick; `DemoteOnDrop` demotes on panic and abort. In-memory
    overlap (two engines detecting at once) is bounded by one tick plus the lease, and writes
    nothing (§4.1).
  * The engine handover restores from the last snapshot with the outbox watermark read in the
    **same** `REPEATABLE READ` snapshot, and feeds the gap from there (§4.2). Watermark 0 for a
    server without a snapshot is correct.
  * `single` mode is unchanged apart from the guard's TCP options now set with `SET` (R102-08).
  * The final fenced flush runs before `Cluster::shutdown`, and no pool write of snapshots or
    stats is left in `postgres` mode.
  * All new transactions are cancel-safe (§4.5).
  * All R102 findings except R102-10 (nit) are closed, with their tests un-ignored and
    passing; reverting the R102-06 check makes `r102_06` fail (§5).
  * The fenced shutdown flush is guarded: with it removed locally,
    `a_restore_leaves_the_engine_counters_unchanged_…` failed 5 of 5 runs (§5).
* **Three minors in the engine feed and shutdown** (R105-02..R105-04) and **test gaps**
  (R105-05): the serve e2e test fully asserts only one of the four §6 item-4 properties (no
  guard); "pool + 2", "readiness installed" and "graceful handover" are not, or only weakly,
  asserted.
* **Phase 2 is complete when R105-01 is fixed** (and its demonstration un-ignored, plus a
  release `cargo check` in CI). R105-02..R105-05 should be fixed before phase 3 starts; none
  of them blocks a single-instance `postgres`-mode deployment. The phase-3 list is in §7.

## 1. Findings

| ID | Severity | Summary |
|----|----------|---------|
| R105-01 | **blocker** | `runtime.rs:2622` initialises `inject_leader_panic` unconditionally; the field is `#[cfg(debug_assertions)]` (`:396-397`). `cargo build --release -p csl-api` fails with E0560; the Dockerfile builds release. CI never builds `csl-api` in release (demonstrated). |
| R105-02 | minor | The seq guard serialises one server's batches per `(server_id, secret_epoch)` only. Across a secret rotation two batches of one server run concurrently, and outbox ids no longer commit in id order. The leader's watermark can pass a row that commits later; that row is never fed (demonstrated). |
| R105-03 | minor | A snapshot row skipped as a row error (T2.103 item 4) is not re-marked dirty, so it is not "retried every flush" as the ruling says: it is retried only when that server's engine changes again (demonstrated). |
| R105-04 | minor (R94-08 class) | `EngineDriver::shutdown` aborts only the outer `leader_loop` on timeout; the inner tenure task (`engine.rs:272`) is detached and keeps running. New `AppState → EngineDriver → AppState` cycle. |
| R105-05 | minor (tests) | The serve e2e test does not assert "pool + 2 connections per instance" or that readiness is installed, and does not distinguish a graceful handover from a crash. The flush-guarding engine test races the 500 ms periodic flush in principle. The stats-row assertion is conditional. |
| R105-06 | nit (tests) | `adr0018_phase2b.rs:679` relaxed the ppm assertion to `< 100_000`: a constant `0` passes. |
| R105-07 | nit | The engine tick, feed and publish run without the per-batch lease check Decision 4 lists; only the fenced writes check it. Safe, but differs from the text. |
| R105-08 | nit | `check_lease` demotes before it bumps `demote_tx` (`runtime.rs:1214-1224`): a tick in between can re-elect on the demoted session (the R102-03 window, much smaller). |
| R105-09 | nit | `begin_tenure` clears the engines before it takes the watermark lock; the tenure is not tied to a lock generation. Both are safe thanks to the fence. |
| R105-10 | nit (ADR) | Events that commit while no engine leader exists reach the new leader only through the restore replay, which RE-22 excludes from the counters: they never appear in the SEC-307 stats. The 5 s read cache makes the stats age 60–85 s, not 60–80 s. |
| R105-11 | nit | `on_in` and `publish` run on the FIFO task (head-of-line blocking on the leader); a deterministic engine panic loops the restore every second without backoff; a `cluster_health` error turns the whole storage route into 500; `prune_delivered_at` scans the whole map on every delivery. |

### R105-01 (blocker): the release build does not compile

`services/api/src/cluster/runtime.rs`:

```rust
// :394-397 (struct ClusterStatus)
    #[cfg(debug_assertions)]
    inject_listener_panic: AtomicBool,
    #[cfg(debug_assertions)]
    inject_leader_panic: AtomicBool,

// :2620-2622 (Cluster::start)
            #[cfg(debug_assertions)]
            inject_listener_panic: AtomicBool::new(false),
            inject_leader_panic: AtomicBool::new(false),
```

The `#[cfg]` on line 2620 covers only the next field. In a release build:

```
error[E0560]: struct `ClusterStatus` has no field named `inject_leader_panic`
    --> services/api/src/cluster/runtime.rs:2622:13
```

* **Effect.** `services/api/Dockerfile:42` runs `cargo build --release --locked -p csl-api`.
  The production image cannot be built from `3e6e406`, in `single` or `postgres` mode.
* **Why nothing caught it.** The verification list in CLAUDE.md, every `cargo test`, the CI
  `e2e` job and `tools/qa/e2e.sh:87` build the debug profile. CI builds `csl-recorder` and
  `csl-audio` in release, never `csl-api`. The Dockerfile is only linted (hadolint), not built.
* **Demonstration.** `r105_01_the_release_build_of_csl_api_compiles` runs
  `cargo check --release --locked -p csl-api --lib` into its own target directory and asserts
  success. It fails at that assertion with the error above.
* **Fix.** Add `#[cfg(debug_assertions)]` before line 2622 (Agent 08). Add
  `cargo check --release --locked -p csl-api` to the `rust-linux` CI job (Agent 13) (or build the image in
  CI) and to the CLAUDE.md verification list (lead). R94-13 (test hooks behind
  `debug_assertions`) is the root: every new hook is a chance to repeat this.

### R105-02 (minor): outbox ids of one server do not commit in id order across an epoch change

Task 14's gap-free feed relies on one invariant: for one server, outbox rows commit in id order,
because the seq guard serialises that server's batches (`seqguard.rs:35-60`: `SELECT … FROM
telemetry_seq_state WHERE server_id = $1 AND secret_epoch = $2 FOR UPDATE`, held to commit, and
the outbox insert is the last statement of the batch, `telemetry.rs:474-504`). The lock is per
`(server_id, secret_epoch)`. Ingest reads the epoch **before** its transaction
(`telemetry.rs:170`). Around a secret rotation, batch A (read epoch 1) and batch B (read
epoch 2) of the same server lock different rows and run concurrently. If A takes its outbox id
first and B commits first:

1. B's `in` reaches the leader; `feed_outbox(S, id_B)` feeds rows `id > wm AND id <= id_B`
   (A's row is not visible yet) and sets `wm = id_B` (`highlights.rs:502-571`).
2. A commits. Its `in` carries `id_A < wm`: nothing to feed. `servers_behind` compares
   `max(id)` with `wm`: not behind. A's events never reach the engine of this tenure.
3. A's row is replayed only if a later tenure restores from a snapshot taken before `id_A`
   (the snapshot's watermark is ≥ `wm`, so normally not).

The window is small (two concurrent batches of one server straddling a rotation commit), and
the lost events still count as stored telemetry; only highlight detection misses them.

* **Demonstration.** `r105_02_one_servers_outbox_ids_commit_in_order_across_a_secret_rotation`
  runs the ingest shape by hand: T1 (epoch 1) takes the guard and its outbox id and stays open
  1.5 s; T2 (epoch 2) runs in a task. T2 does not wait: it commits id 2 while T1 (id 1) is open;
  the leader feeds up to 2; T1 commits; `servers_behind` is empty. The test asserts T2 waits for
  T1 and fails there.
* **Fix**, any of: (a) in `postgres` mode take a per-server transaction lock before the guard
  (`pg_advisory_xact_lock(hashtext('CSLSRV'), hashtext(server_id))`, or `SELECT 1 FROM
  game_servers WHERE id = $1 FOR NO KEY UPDATE`); (b) read the epoch inside the transaction
  under that lock; (c) key the watermark by `(server_id, secret_epoch)`. (a) is the smallest and
  matches the ADR's wording ("one server's batches are serialised").

### R105-03 (minor): a skipped snapshot row is not retried at the next flush

T2.103 item 4: a row error skips the row, counts it and "the snapshot is retried every
flush". `EngineDriver::flush_snapshots` (`engine.rs:373-387`) takes the dirty rows
(`highlights.rs:592`, which clears the dirty flags) and re-marks them dirty only when the whole
call returns `Err`. `snapshots_op` (`runtime.rs:1796-1849`) answers a batch with a skipped row
as `Ok(Rows(n))`: the skipped server's slot stays clean. Its snapshot is written again only
when that server's engine changes. For an idle server whose last snapshot was skipped, the
stored snapshot stays behind the engine; a handover then restores the older state, and the
replay from its watermark rebuilds it (so no data is lost, but the replay is longer than the
ruling implies, and for a server that never gets a new event it can exceed outbox retention).

* **Demonstration.** `r105_03_a_skipped_snapshot_row_is_retried_at_the_next_flush`: a trigger
  raises `22023` for one server's snapshot; after the first skip it is dropped; the snapshot
  row is still missing three seconds (ten flushes) later.
* **Fix.** Return the skipped server ids from `snapshots_op` (e.g. `OpOutput::Rows(n,
  skipped)`) and `mark_dirty` them in `flush_snapshots`. The 10-minute log limiter already
  keeps the retry quiet.

### R105-04 (minor, R94-08 class): the tenure task outlives a timed-out driver shutdown

`EngineDriver::shutdown` (`engine.rs:124-134`) waits for each task with a timeout and aborts
it on expiry. The leader loop spawns the tenure as a separate task (`engine.rs:272`) and awaits
its `JoinHandle`. Aborting the loop drops that handle, which **detaches** the tenure: it keeps
its `Arc<EngineDriver>`, its engines and its fenced-write sender. Its writes are refused after
`Cluster::shutdown` (no session), so this is a leak, not a safety problem. In addition,
`state.install_engine` stores the driver in a `OnceLock` on `AppState`, and the driver holds
`AppState`: a new reference cycle beside the R94-08 one. `Cluster::shutdown` still waits up to
6 s per task in sequence.

* **Fix.** Keep the tenure's `AbortHandle` in the driver (or run the tenure inside the loop task
  with `catch_unwind` around it) and abort it with the loop; clear the `OnceLock` slot or hold
  a `Weak<AppState>` in the driver. Fold into R94-08 before phase 3.

### R105-05 (minor, tests): §6 item 4 is only partly asserted

`adr0018_phase2b_serve.rs` starts two real `csl-api` processes in `postgres` mode with
production timings. It asserts: one `api_instances` row each, both locks held by live
instances' `leader_pid`, no `csl-api-guard%` connection, four dedicated connections in total,
a revocation on A reaching B's socket, and B holding both locks after A's `SIGTERM` exit 0.
It does **not** assert:

* **"at most pool + 2 connections"** per instance: it counts the dedicated connections
  (listener + leader session) but not the pool's, so an extra pool-side or stray connection
  passes.
* **"the cluster status installed for `/health/ready`"**: readiness is never queried; a
  `postgres`-mode instance that answered 200 without the cluster status would pass.
* **"roles handed over on a graceful stop"**: any process exit releases session locks, so the
  final assertion also holds after `SIGKILL`. A graceful stop is visible as the fenced flush
  and an orderly unlock *before* the process exits; neither is checked, and the wait is up to
  90 s without a bound on the handover time.
* the engine path (an `in` reaching B's engine after the handover) is not exercised end to end.

The fenced shutdown flush itself (§6 item 3) is guarded by
`a_restore_leaves_the_engine_counters_unchanged_and_the_old_leader_drops_its_engines`
(`adr0018_phase2b_engine.rs:405`, assertion at `:424`): with the stop-branch flush removed
locally it failed 5 of 5 runs (§5). It relies on the stop following the feed within the 500 ms
`snapshot_every`; on a slow runner a periodic flush could write the row first and the test
would pass without the final flush. A `snapshot_every` of an hour in that test makes it
deterministic.
`adr0018_phase2b_engine.rs`'s stats-row test asserts only `if fed_at.elapsed() < delay`, so on
a slow runner it asserts nothing.

* **Fix.** In the serve test: poll `/health/ready` on both instances (200 expected; then make
  the leader connection fail via `pg_terminate_backend` and expect 503 and recovery); count
  `pg_stat_activity` rows per `application_name` prefix including the pool's; send `SIGTERM`
  and assert B takes both locks within `hb_interval` + one election tick (a `SIGKILL` control
  would need the 8 s lease plus the TCP timeouts). For the flush: `snapshot_every = 1 h` in
  the failover test. Make the
  stats test deterministic (a longer `delay`, or assert on the row's `as_of`).

### R105-06 (nit, tests): the relaxed ppm assertion

`adr0018_phase2b.rs:679` asserts `notify_queue_ppm < 100_000`. The reason in the comment is
right (`pg_notification_queue_usage()` is server-wide), but the bound accepts a constant 0 or a
wrong scale factor up to 10×. Read `pg_notification_queue_usage()` on a pool connection
immediately before and after the request and assert the reported ppm lies between the two
readings, rounded up (`health.rs` rounds up).

### R105-07 (nit): the engine's in-memory work has no lease check

Decision 4 lists "an engine tick batch" among the steps that check the lease first. The tenure
(`engine.rs:333-367`) ticks, feeds and publishes without `check_lease`; the fenced writes do
check it (`run_op`). Two leaders may detect the same highlight for up to one tick after a lease
expiry, and the fence drops the second write. Either add `check_lease(Role::Engine)` at the top
of each loop arm (cheap, in-memory) or amend the ADR text to "every fenced write".

### R105-08 (nit): demote before the bump in `check_lease`

`check_lease` (`runtime.rs:1214-1224`) calls `demote_all` and then bumps `demote_tx`. A tick
that runs between the two sees no change on `demote_rx.has_changed()` and may re-elect on the
session that is about to close (the R102-03 effect in a window of two statements). Bump first,
then demote.

### R105-09 (nit): tenure start-up ordering

`begin_tenure` (`highlights.rs:478`) clears the engines and only then takes each server's
watermark lock. A `feed_outbox` of the ending tenure that is in flight can finish after the
clear and leave a re-created engine with the old tenure's watermark, which the restore then
overwrites. The tenure also does not record the lock generation it started under: if the
roles watch coalesces a demote and a re-acquire, the tenure continues with its old engines.
Both are safe (the fence, and the restore on the next real loss), but clearing under the lock
and comparing a generation counter would make the tenure state exact.

### R105-10 (nit, ADR): stats while no leader exists, and the age bound

* Events ingested during a leaderless gap reach the next leader only through the restore
  replay, which RE-22 deliberately excludes from the counters. They are never counted in the
  SEC-307 ingest stats. Either count the replay of rows above the snapshot watermark (they were
  never counted before), or note the gap in the ADR.
* The stats row is written every 5 s and read through a 5 s cache on each instance, so the
  served stats are 60–85 s old, not 60–80 s. Agent 01 should state the bound in the ADR.

### R105-11 (nit): smaller points

* `StateHandlers::inbound` calls `engine.on_in` first, on the FIFO task; on the leader, a feed
  that publishes waits for fenced highlight writes, which wait for the leader loop. Realtime
  delivery of later messages waits behind it. Spawn the feed, or feed from a dedicated task.
* A deterministic panic in the engine restarts the tenure after `restore_retry` (1 s) forever,
  each time with a full restore. Add a backoff and a counter in `ClusterHealth`.
* `admin.rs:1040` and `monitoring.rs:50` use `cluster_health(&state).await?`: a failed health
  query turns the whole storage response into 500. Return the storage part with
  `cluster: null` and log instead.
* `prune_delivered_at` (`handlers.rs:133`) retains over the whole `delivered` map on every
  delivery; with many sockets this is O(n) per send. Prune on a timer.

## 2. Status of open R94, R97 and R102 findings

| ID | Status | Evidence |
|----|--------|----------|
| R94-07 | **closed** | `postgres` mode starts no guard (`main.rs` postgres branch); the serve test asserts no `csl-api-guard%` connection and four dedicated connections for two instances. The pool-side part of "pool + 2" is not asserted end to end (R105-05). |
| R94-08 | **open** (phase 3) | `probe_task` still not stop-aware inside `probe_once`; `Cluster::shutdown` waits ≤ 6 s per handle in sequence (`runtime.rs:2700-2709`); the `AppState` cycle remains, plus R105-04's tenure and `EngineDriver` cycle. |
| R94-11 | **closed** (task 21) | `delivered: HashMap<(highlight, conn), Instant>` with a 6-minute TTL in `StateHandlers`; step 3 sends through `hub.send_unseen` only to connections that have not had it. Test `a_highlight_reaches_each_connection_once_across_many_catch_up_runs` (`adr0018_phase2b.rs:1360`). |
| R94-13 | open (optional) | Unchanged, and now the cause of R105-01. A `test-hooks` feature (off in release) would make the gate explicit and let CI build both profiles deliberately. |
| R97-05 | **closed** (task 21) | Same mechanism as R94-11: repeated step-3 runs during a listener outage no longer resend. |
| R102-01 | **closed** | `DemoteOnDrop` in `leader_task` (`runtime.rs:1297-1300`), plus `demote_all` at every (re)start. `r102_01` (abort) and the new panic test pass un-ignored. |
| R102-02 | **closed** | The tick arm precedes the ops arm in the biased select (`runtime.rs:1433-1453`). `r102_02` passes un-ignored (`hb` sent under 2,000+ concurrent writes, no demotion). |
| R102-03 | **closed** (nit R105-08 remains) | `leader_tick` checks `demote_rx.has_changed()` before and inside the election. `r102_03` passes. |
| R102-04 | **closed** | `pool_hb` rate-limited by `last_pool_hb` (`runtime.rs:1983`); test `the_pool_hb_is_non_durable_never_carries_c_and_runs_once_per_interval` (≤ 22 in 2 s at 100 ms). It still never carries `c` (T2.103 ruling 1). |
| R102-05 | **closed** (ruling applied) | `row_error` (`runtime.rs:1765-1794`): classes 22/23/54 at the insert stage skip and count; a commit-stage `54000` re-runs only if `hl` was sent; 08/57 never. `r102_05` replaced to match the ruling; passes. |
| R102-06 | **closed** | `LEASE_SQL` returns `pg_backend_pid()` and lock ownership per role; `leader_tick` demotes any role not owned. `r102_06` passes; with the check reverted it fails (§5). |
| R102-07 | **closed** (accepted) | T2.103 ruling 1 keeps the 2 × `hb_interval` gate; the lead accepted the ~50 s `Goodbye`. Phase-3 alert and docs should state it. |
| R102-08 | **closed** | Guard and leader session apply the TCP options with `SELECT set_config(…, false)` after connect (`leader.rs:390`, `cluster.rs:334`); no `options` startup parameter. Test in `adr0018_phase2b_fenced.rs`. |
| R102-09 | **closed** | The lease is stamped before the statement is sent (`runtime.rs:1504`). |
| R102-10 | open (nit) | Ops queued while `connect_leader` runs still wait for the connect (≤ `connect_timeout` + `SET` + `LISTEN`); callers' op timeouts bound it. |
| R102-11 | **closed** | The tautology is gone; `adr0018_phase2a.rs` has a latch test that exercises the catch-up gate. |

## 3. Agent 08's six ambiguities: my positions

1. **Pool `hb` gated until the leader session has been down 2 × the `hb` interval.** Agree. This
   is T2.103 ruling 1 verbatim; the half-open timing (R102-07) is the accepted consequence.
   The pool `hb` runs at most once per interval, is non-durable (`SET LOCAL
   synchronous_commit = off`), carries `c = 0` and has a 1 s `lock_timeout`, as ruled.
2. **Watermark 0 for a server without a snapshot.** Agree. Without a snapshot there is no
   state to replay onto, so the engine must start from the oldest retained outbox row; highlight
   ids are deterministic (UUIDv7 from a hash of server, match key, player and first event), so
   a re-detection of an already stored highlight is a no-op insert. The feed is bounded by
   outbox retention (10 min plus up to one 600 s prune interval, so ≤ 20 min), and unbounded
   only if pruning is disabled or no maintenance leader exists. Most rows that old end as
   `Late`/`ClockOutOfRange` and are counted. The ADR should say "a server without a snapshot"
   rather than "a new server".
3. **Row errors extended to snapshots, stats and commit-stage errors.** Accept for snapshots and
   stats (one autocommit statement each, so its implicit commit is part of the statement). For
   highlights the report's wording is wider than the code: only `Stage::Insert` is a row error;
   a `COMMIT` error other than the ruled `54000` re-run demotes and closes the session. The code
   is right; keep it and correct the report. Note that the backstop (same key within 10 min)
   makes a *second* identical demoting error a row error, including 40P01 and 53100 if they
   recur; that is the ADR's intent, but the alert in phase 3 should fire on
   `fenced_row_errors`.
4. **`notify_queue_ppm` is server-wide.** Correct and inherent: `pg_notification_queue_usage()`
   reports the cluster's single queue. The `ClusterHealth` contract docs should say so. The
   test is too loose (R105-06).
5. **Engine catch-up after step 3.** Agree. A step-4 failure fails the run, which retries all
   steps; task 21 suppresses the repeated step-3 sends, and `feed_outbox` is idempotent under
   the watermark.
6. **Stats row written every 5 s, read through a 5 s cache.** Accept. The SEC-307 lower bound
   (never younger than 60 s) holds because the leader writes only delayed stats; the upper
   bound becomes about 85 s (R105-10). Agent 01 should note it in the ADR.

## 4. Specific checks

### 4.1 Split-brain

* **Engine writes.** Every engine write is fenced (`leader.rs`: `INSERT … SELECT … WHERE
  EXISTS (pg_locks … pid = pg_backend_pid())`), runs on the leader `PgConnection` only, and
  `run_op` checks `holds` and the lease first. A stale leader writes nothing.
* **Restart and panic.** `DemoteOnDrop` drops both roles whenever the leader task ends
  (return, panic, abort), and every start demotes first. The engine driver waits on
  `roles.engine` and ends the tenure on a change. `supervise` aborts after 3 s; the abort runs
  the drop guard.
* **Silently dead connection.** The lease (8 s) expires; `run_op` refuses writes; the tick's
  lease statement fails and the session closes and demotes. The peer acquires once PostgreSQL
  notices the dead backend (TCP options set after connect: keepalive and user timeout), so
  in-memory overlap is bounded by the lease plus one tick and never reaches the database.
* **Lock lost behind the elector.** `LEASE_SQL` checks lock ownership by pid on every tick
  (R102-06) and demotes the lost role. Maintenance jobs check `gate()` (lease and role) before
  each job, so a job already running can overlap one started by the new leader; that is the
  ADR's accepted case (the jobs are idempotent).
* **Two instances running maintenance:** only within one job already started, as above.

### 4.2 Engine handover

* `restore_for_tenure` (`highlights.rs:381`): `begin_tenure`, then one `REPEATABLE READ READ
  ONLY` transaction that reads the snapshots, replays the events after each snapshot, and reads
  `max(id)` from `realtime_outbox` for the restored servers, all in the same snapshot. The
  watermark therefore covers exactly the rows the replay saw.
* Rows that commit during the restore are not visible to it and lie above the watermark; the
  tenure calls `feed_all` right after the restore (`engine.rs:320`). Correct, given the
  commit-order invariant (R105-02 is the exception).
* Servers without a snapshot get watermark 0 (§3 item 2).
* Restored finalized highlights are published idempotently before the first feed.

### 4.3 `single` mode

The direct engine feed in ingest (`telemetry.rs:200-207`, gated on `!is_cluster()`), the
sink's own writes, the startup restore and `spawn_background` are unchanged. `cluster` in the
storage responses is `None` and skipped in serialization; `maintenance::gate()` returns true and
`record_success` writes nothing without a cluster; no cluster table is written. The only change
is R102-08's `SET` after connect on the guard.

### 4.4 Shutdown

`main.rs:252-262` in `postgres` mode: HTTP drain, maintenance shutdown (10 s), then `ClusterRuntime::shutdown`, which shuts the
engine driver down first (stop, final fenced flush if the role is held, join) and then
`Cluster::shutdown` (unlock, close). `sink.flush()` is no longer called in `postgres` mode, and
no snapshot or stats write goes over the pool. Leaks: R105-04 and R94-08.

### 4.5 Cancel safety

* `pool_hb`: sqlx `Transaction` (rollback on drop); `SET LOCAL` scoped to it.
* `restore_for_tenure`: sqlx `Transaction`, read only.
* Highlight transaction: on the dedicated leader connection; any error other than a row error
  or the ruled commit-time re-run demotes and closes the connection, so no half-open
  transaction can be reused.
* Snapshots, stats, `api_instances` and `maintenance_runs` upserts: single autocommit
  statements.
* `feed_outbox`: read-only pool queries, watermark updated in memory after the ingest.

### 4.6 Tasks 15, 16, 19 and 21

* **Task 15.** `maintenance::gate` (`maintenance.rs:288`) runs `check_lease(Role::Maintenance)`
  before each job, so a job starts only on the lease-fresh maintenance leader;
  `record_success` (`:307`) upserts `maintenance_runs` only after a successful run and only in
  `postgres` mode. The key ticker runs on every instance, as the ADR requires. Tests:
  `the_jobs_do_not_run_on_a_non_leader`, `a_demoted_leader_stops_and_the_successor_runs_the_jobs`,
  `last_success_advances_only_on_success`, `two_concurrent_reaper_runs_reap_each_upload_once`.
* **Task 16.** The instance task upserts `api_instances` (roles, `leader_pid`, panics,
  identity fingerprint) on the pool; `health.rs` counts a leader as present only if a live row
  lists the role **and** its `leader_pid` holds the lock, so a squatter is not a leader
  (`a_squatter_is_not_a_present_leader`). The `ClusterHealth` contract is in
  `csl-contracts`, served on both storage routes, `None` in `single` mode. ppm is rounded up.
  See R105-11 for the error path.
* **Task 19.** The flag records the lease statement's database time when it is raised
  (`FlagState.anchor_us`); the `hb` carries `c = clamp(ceil((T_L − anchor) / 1 s), 1, 600)`,
  or 600 when no anchor is known (`bus.rs:383-399`). The anchor is at most one `hb` interval
  older than the raise, so `c` errs on the wide side. Receivers widen their window to
  `t_lost − min(c, 600) s` (`runtime.rs:913-918`). The pool `hb` never carries `c`.
* **Task 21.** See R94-11 in §2.
* **SECURITY.md, "Revoked sessions" row** (carried over from T2.102). In `postgres` mode a
  revocation now reaches other instances' sockets through the bus at once; the periodic
  re-check (`CSL_WS_REVALIDATE_S`) remains the backstop for a bus outage. The serve test
  demonstrates it with two real processes. Proposed text for the row's mechanism (for the
  lead or Agent 11 in a task that owns SECURITY.md): "… push `Goodbye{session_revoked}` to the
  session's sockets at once, on every instance (in `postgres` cluster mode through the bus,
  ADR-0018; periodic re-check `CSL_WS_REVALIDATE_S`, default 60 s, as the backstop when the
  bus is degraded and in `single` deployments with more than one process)".

### 4.7 Tests

See R105-05 and R105-06. All suites were stable in the loops (§5): no flake in 26 runs.

## 5. Tests performed

Environment: PostgreSQL 16 (`pg_ctlcluster 16 main start`, URL from TESTING.md), my own moto
server on port 5419 (stopped afterwards), `CSL_REQUIRE_S3=1`.

Loops on the reviewed code:

```
adr0018_phase2b        5/5  test result: ok. 19 passed; 0 failed  (13.3–22.0 s)
adr0018_phase2b_fenced 5/5  test result: ok. 8 passed; 0 failed   (4.4–5.0 s)
adr0018_phase2b_engine 5/5  test result: ok. 6 passed; 0 failed   (5.7–6.3 s)
adr0018_phase2b_serve  5/5  test result: ok. 1 passed; 0 failed   (1.5–6.0 s)
adr0018_phase2a        3/3  test result: ok. 24 passed; 0 failed  (19.7–21.5 s)
adr0018_review_t2102   3/3  test result: ok. 7 passed; 0 failed   (8.6–9.8 s)
```

Demonstrations (`cargo test -p csl-api --test adr0018_review_t2105 -- --ignored`):

| Test | Result on `3e6e406` |
|------|---------------------|
| `r105_01_the_release_build_of_csl_api_compiles` | **failed** at the assertion (67 s, warm registry): `error[E0560]: struct ClusterStatus has no field named inject_leader_panic` |
| `r105_02_one_servers_outbox_ids_commit_in_order_across_a_secret_rotation` | **failed** at the assertion: "T2 (epoch 2) committed outbox id 2 while T1 (epoch 1, id 1) was still open … The leader fed up to Some(2) before T1 committed … (servers behind: [])" |
| `r105_03_a_skipped_snapshot_row_is_retried_at_the_next_flush` | **failed** at the assertion: snapshot rows `0`, expected `1` ("the slot stayed clean after the skip") |

Revert checks (local only, never committed; restored with `git checkout -- <file>`):

| Reverted | Suites run | Result | Conclusion |
|----------|------------|--------|------------|
| The final fenced flush in the tenure's stop branch (`engine.rs`, guarded by `if false`) | `adr0018_phase2b_engine`, `adr0018_phase2b_serve`, `adr0018_phase2b` | engine: `FAILED. 5 passed; 1 failed` (`a_restore_leaves_…`, "the last fenced flush", left 0, right 1); serve `ok. 1 passed`; phase2b `ok. 19 passed`. The failing test alone, 4 more runs: 4 of 4 **failed** at the same assertion. | Guarded (5 of 5), see R105-05 for the timing caveat. The serve test does not notice. |
| R102-06: the lease statement's pid and role-ownership check (`runtime.rs:1515-1523`, guarded by `if false`) | `adr0018_review_t2102` | `FAILED. 6 passed; 1 failed` (`r102_06_two_instances_never_both_believe_they_lead_maintenance`) | Guarded. |

Both files were restored with `git checkout --`; `git status` showed only the two new files.

## 6. Phase-2a §6 conditions

| # | Condition | Status |
|---|-----------|--------|
| 1 | R102-01 and R102-02 fixed, tests un-ignored | **met** (§2) |
| 2 | Agent 01's ruling on ambiguities 1–4 applied; R102-05's test matches | **met**: pool `hb` (ruling 1), latch (2), commit-time re-run (3), row errors with backstop (4); `r102_05` replaced and passing. R102-03, R102-06, R102-08 also fixed. |
| 3 | Tasks 14, 15, 16, 19 and §12 item 5, including the fenced flush before `Cluster::shutdown` | **met in code**, with R105-02 (commit order across epochs) and R105-03 (skipped snapshot retry); the shutdown flush is guarded (revert check, §5), timing-dependent in principle (R105-05). |
| 4 | End-to-end `serve` test in `postgres` mode | **partly met**: no guard ✓, two real processes ✓, revocation across instances ✓, locks after stop ✓; pool + 2 per instance, readiness installed, and a graceful (vs. any) handover are not asserted (R105-05). |
| 5 | Phase-2b implementation review | **met** (this document). |

Before phase 3 from the phase-2a list: task 21 ✓, R102-03 ✓, R102-06 ✓, R102-07 ✓ (accepted),
R102-08 ✓; R94-08 open; the 40 s failover on a real network cut and Agent 13's deploy notes
are phase 3.

## 7. Verdict on phase 2 and what remains for phase 3

**Phase 2 is not complete until R105-01 is fixed** (one line, its demonstration un-ignored, and
a release `cargo check` of `csl-api` added to CI). With that, phase 2 is complete; R105-02,
R105-03, R105-04 and the R105-05 test gaps should be fixed before phase 3 starts, as they
concern exactly the paths phase 3 will exercise with two instances.

Phase 3 (the ADR's "Phase 3, supported" list, plus items from this review):
1. The two-instance CI suite: frozen listener, leader overlap (lock lost behind the elector and
   a stalled leader session), full notification queue, notification flood, all listeners
   blocked (readiness), and a graceful vs. killed handover with a time bound (R105-05).
2. Agent 10's connection and CPU budget measurement for N = 2 (BENCHMARKS.md, with method).
3. The RC-5 deployment prerequisites (session endpoint for the dedicated connections,
   PgBouncer mode if any, `max_connections` budget).
4. Alerts: `job_panics`, `fenced_row_errors`, leader absent, identity mismatch,
   `notify_queue_ppm` (server-wide), stats age > 85 s, the R102-07 half-open timing.
5. Deploy docs for N = 2 (Agent 13): `health_uri` pointing at `/health/ready`, rollout order,
   secret rotation note (R105-02 until fixed), the 40 s failover measured on a real network cut.
6. R94-08 with R105-04 (shutdown leaks and cycles), R102-10, R105-07..R105-11.

## 8. Method notes

* R105-01's demonstration shells out to `cargo check --release` into
  `$CARGO_TARGET_TMPDIR/r105-01-release`; it is slow on a cold cache (several minutes) and
  therefore `#[ignore]`d like the others.
* R105-02 runs the two ingest-shaped transactions by hand with the real `seqguard` function
  and outbox insert, because the ingest path offers no hook to hold a batch open. It does not
  depend on timing beyond T2 finishing within 1.5 s; a false failure would need T2 to stall
  that long.
* R105-03 uses a `BEFORE INSERT OR UPDATE` trigger on `highlight_engine_snapshots` that raises
  `22023` for one server, then drops it after the first counted row error.

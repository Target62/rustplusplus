# ADR-0018 implementation review: phase 2a (T2.100)

Task T2.102. Reviewer: Agent 11 (independent review). Date: 2026-12-07. Code read at `ea32a40`
(T2.100 merged; diff `035ddbe..ea32a40`).

Read for this review:
* DECISIONS.md ADR-0018 in full, with the T2.87, T2.96 and T2.99 amendments and the lead
  decisions after each. Decision 4 (leader session, election, lease, fencing, squatters),
  Decision 2 (Readiness, Listener outage) and tasks 11, 12, 13 and 20 are the reference.
* My design review `docs/reviews/adr-0018-design-review-2026-12-07.md` §12 (with A.8 and B.8),
  and my implementation reviews `review-2026-12-07-adr0018-phase0-1a.md` (T2.94) and
  `review-2026-12-07-adr0018-phase1b.md` (T2.97).
* Agent 08's report "2026-12-07 - T2.100" (`docs/agents/AGENT-08a-backend-integration.md`).
  I checked every claim against the code and did not rely on the report.
* Code: `services/api/src/cluster/leader.rs` (new), `cluster/runtime.rs` (leader task,
  election, lease, demotion, executor of the fenced writes, `pool_hb`, readiness, outage),
  `cluster.rs` (`start_guard`, guard TCP options), `main.rs`, `app.rs` (`/health/ready`),
  `cluster/bus.rs` (`send_on`, `send_standalone`, flag), `cluster/txn.rs` (R97-01/02/06 state).
* Tests: `tests/adr0018_phase2a.rs` (new), and the adapted `adr0018_phase0.rs`,
  `adr0018_phase1a.rs`, `adr0018_phase1b.rs`, `adr0018_review_t294.rs`,
  `adr0018_review_t297.rs`.

No production code was changed. New tests are in `services/api/tests/adr0018_review_t2102.rs`:
six `#[ignore]`d demonstrations R102-01..R102-06. Each asserts the required behaviour and fails
against the reviewed code at that assertion (3 of 3 runs each, §5). The fix for a finding
removes the `#[ignore]` of its test.

## Verdict

* **Phase 2a (T2.100): accepted with fixes.** The fencing is correct and carries safety as the
  ADR intends: every fenced statement has the ownership predicate in the `INSERT … SELECT …
  WHERE` form (RE-11), runs only on the dedicated leader `PgConnection`, and a stale leader
  writes nothing (tested for new and existing keys, after `pg_terminate_backend` and after a
  lock lost behind the elector). **Two instances can never both write as engine leader.**
  Demotion precedes the close on every path that reaches the end of a session; the lease check
  precedes every fenced write; the highlight transaction is cancel-safe because its connection
  is never pooled and is closed on every error and timeout (§4.2). Task 20 matches the T2.99
  text. I could not construct a "no instance ready" counterexample beyond the crashed-row case
  the ADR already accepts (§4.3).
* **But the in-memory role state can diverge from the locks** (R102-01, R102-06), and the
  executor starves the lease heartbeat under concurrent writes (R102-02). Neither breaks
  write safety (the fence holds), but phase 2b wires the engine and maintenance loops to exactly
  this state, so both majors must be fixed before those loops go live.
* **Phase 2b may proceed now.** Conditions:
  * R102-01 and R102-02 (major) are fixed, with their demonstration tests un-ignored, before
    phase 2b's engine and maintenance tasks are merged.
  * Agent 01 rules on Agent 08's ambiguities 1–4 (my positions in §3); R102-05 follows the
    ruling.
  * Before the `serve` refusal of `postgres` is lifted, everything in §6 must be in.
* `single` mode: no observable change except the ADR-mandated guard TCP options and their
  `warn` (T2.87 item 7), and one deployment caveat (R102-08).

## 1. Findings

Severities as in T2.94 and T2.97: **blocker** must be fixed now; **major** before `postgres`
mode can start (here: before phase 2b's role loops are merged); **minor** before phase 3;
**nit** optional.

| Id | Severity | Summary |
|---|---|---|
| R102-01 | major | A leader task that dies without reaching the end of `leader_session` (a panic, which `supervise` restarts, or the 3 s stop-grace abort) never demotes. The `Roles` watch keeps both roles; after a restart the elector skips "held" roles, so it never competes and never notices, while another instance takes the locks (demonstrated through the abort path). |
| R102-02 | major | The leader loop's `biased` select polls fenced writes before the heartbeat tick. With two or more concurrent submitters the tick never runs: no lease statement, no `hb`, and the next fenced write demotes a healthy leader (demonstrated: 2,094 writes, 0 `hb`, 1 demotion in 3 s). |
| R102-03 | minor | A demotion signalled by `check_lease` during a tick is followed in the same tick by the election, which calls `pg_try_advisory_lock` again **on the demoted session** (re-entrant, hold count 2) and sets the roles again until the loop closes (demonstrated: 2 re-acquisitions). |
| R102-04 | nit | `pool_hb` runs every watchdog period (twice per `hb` interval), not "at most once per heartbeat interval" (demonstrated: 40 in 2 s at 100 ms), and never carries `c`. |
| R102-05 | minor (ADR ruling) | Agent 08 ambiguity 4: a data error of the fenced highlight insert (a `users` row deleted between the owner lookup and the insert: FK `23503`) demotes the engine leader and closes the session (demonstrated). A data-dependent `54000` at the insert is mistaken for the commit-time queue-full re-run. |
| R102-06 | minor | Nothing re-validates the `Roles` watch against the locks except an engine fenced write. A lock lost behind the elector leaves two instances that both believe they lead maintenance, for good, and both the engine until the next fenced write (demonstrated). |
| R102-07 | minor (ADR timing) | When the session endpoint goes half-open (no RST), readiness turns 503 about 33–36 s after the fault and the `Goodbye` goes out after about 48–51 s, beyond T2.99's "up to about 45 s", because `pool_hb` starts only after the leader session has been down 2 × the `hb` interval. |
| R102-08 | minor | The `single`-mode guard now always sends the `options` startup parameter (T2.87 item 7). A pooler that rejects untracked startup parameters (PgBouncer without `ignore_startup_parameters = options`) refuses the guard's connection, so a `single` deployment behind it loses the guard and logs a `warn` per backoff. |
| R102-09 | nit | The lease is stamped when the lease statement returns, not when it was sent; that overstates freshness by up to the 3 s op timeout. |
| R102-10 | nit | Fenced writes queued while the leader task connects or sets up a session (up to `connect_timeout` plus the `SHOW` read-back plus the wait for `LISTEN`) wait unanswered; only the backoff sleep answers them at once. |
| R102-11 | nit | Tests: `adr0018_phase2a.rs:1384` asserts `hb_sent() == hb_sent()`; the hysteresis's catch-up gate is no longer exercised by any test (§3, ambiguity 2). |

### R102-01 (major): a leader task that dies without reaching the end of its session never demotes

*Where.* Demotion happens only at the end of `leader_session`
(`runtime.rs:1346-1358`: `demote_all`, then `leader_closed`) and inside `run_op` and
`check_lease`. The task is supervised by `supervise` (`runtime.rs:2090-2130`), which restarts
it after a panic (`:2112-2125`) and aborts it 3 s after a stop (`:2106-2110`). Neither path
runs `demote_all`. The connection is dropped, so the server releases the locks at once.

*Scenario (panic).* A holds both roles; something in the leader task panics. `supervise`
restarts it. The `Roles` watch still says `{engine: true, maintenance: true}`. The new session's
election skips every role A believes it holds (`runtime.rs:1443-1446`: `if self.holds(role) {
continue; }`), so it never calls `pg_try_advisory_lock`. Meanwhile B takes both locks. Then:
* both instances believe they lead maintenance, for good (no maintenance write is fenced, so
  nothing ever corrects A; the jobs are safe twice, Decision 5, but every job runs twice and
  `api_instances.roles` misreports from phase 2b);
* both believe they lead the engine until A's first fenced write returns `Fenced`; meanwhile
  A's phase 2b engine feeds, ticks and finalizes in memory;
* `check_lease` passes on A, because the new session's lease statements succeed;
* with N = 2, if B then dies, A still never competes, so **no instance holds either lock**,
  while A runs maintenance and the "maintenance leader present" alert fires.

*Scenario (abort).* A stop that finds the loop inside a long statement aborts the task after
3 s; the watch still says "leader" after `Cluster::shutdown` returns, and so do
`leader_connected` and `leader_pid`.

*Demonstration.* `r102_01_a_leader_task_that_dies_without_reaching_the_end_of_its_session_stays_leader`
uses the abort path (there is no panic hook for the leader task): the loop is busy in
`SELECT pg_sleep(8)` when the runtime stops. Result: `the watch still says Roles { engine:
true, maintenance: true } (demotions 0)`.

*Fix.* Demote unconditionally when the leader task (re)starts and when it ends: call
`demote_all` (and clear `leader_connected`/`leader_pid`) at the top of `leader_task`, and hold a
drop guard in `leader_session` whose `Drop` empties the watch. The R102-06 fix (the lease
statement proves the held roles) is a second line of defence. Add a debug-only
`inject_leader_panic`, like `inject_listener_panic`, and a test that a panic demotes and the
restarted task competes again.

### R102-02 (major): fenced writes starve the lease heartbeat

*Where.* `runtime.rs:1329-1345`: `tokio::select! { biased; stop, demote_rx, ops.recv(), tick }`.
With `biased`, the tick is polled only when no fenced write is queued. A submitter sends its
next write while the loop runs the previous one, so with two or more submitters the queue is
never empty when the loop returns to the select.

*Scenario.* Phase 2b's engine leader writes snapshots, the stats row and highlights from more
than one task (a restore that finalizes a backlog of highlights while the snapshot ticker
runs). The tick stops, so:
* no lease statement runs, and after 8 s `run_op`'s lease check demotes a healthy leader
  ("lease heartbeat older than the lease limit", `:1541-1546`);
* the new leader (possibly the same instance) restores, finalizes the same backlog, and can
  starve again;
* no `hb` goes out, so no `c` is announced; the election and the 60 s checks stop too.

*Demonstration.* `r102_02_a_burst_of_fenced_writes_never_starves_the_lease_heartbeat`: three
tasks write the stats row for 3 s, lease limit scaled to 1 s. Result: `a healthy leader was
demoted by its own writes (2094 writes, 0 hb sent meanwhile)`.

*Fix.* Give the tick priority: put the `tick` branch before `ops.recv()` in the biased select
(a due tick then runs between two writes; a write waits at most one tick, a few ms). Keep
`stop` and `demote_rx` first.

### R102-03 (minor): the elector re-acquires on the demoted session

*Where.* `check_lease` (`runtime.rs:1136-1146`) empties the watch and bumps `demote_tx`; the
loop sees the bump only at its next select (`:1333`). If the call lands while a tick runs
(between the lease statement and the election, i.e. in the `hb` transaction), the election
(`:1443-1461`) finds every role "not held" and calls `pg_try_advisory_lock` again on the same
session. Session locks are re-entrant, so it succeeds (hold count 2), logs "cluster role
acquired", and sets the watch until the loop closes the session.

*Why it matters.* Decision 4: after a demotion only a new session competes; the elector never
calls the lock twice on one session. Safety is intact (this session does hold the lock, and it
closes a moment later), but phase 2b would see a spurious acquisition: a restore started and
dropped at once.

*Demonstration.* `r102_03_a_demotion_during_a_tick_never_reacquires_on_the_same_session`
(each `hb` sleeps 600 ms through the bus test hook; the clock is advanced 9 s; `check_lease`
demotes). Result: `2 role(s) re-acquired on the session that had just been demoted`.

*Fix.* The election skips when a demotion is pending (`demote_rx.has_changed()`, or a
"closing" flag set by `check_lease`), and `leader_tick` returns at once in that case.

### R102-04 (nit): `pool_hb` rate and `c`

`pool_hb` returns early only if the newest registration in `sent` is younger than one
interval (`runtime.rs:1690-1698`). An echo drains that registration (`:835`), so with a healthy
listener the watchdog (period `hb_interval / 2`, `:998`) sends one every period.
Demonstration `r102_04_the_pool_hb_goes_out_at_most_once_per_interval`: `40 pool hb in 2 s
with a 100 ms interval`. Harmless (one short pool transaction per 2.5 s). Fix: keep a
`last_pool_hb: Option<Instant>`. Optional: carry `c` like the leader-session `hb` (with
`flag_mark`/`flag_announced`), so a raised flag is announced while the leader session is down;
task 19's anchor can use the `db_now` value as `T_L`.

### R102-05 (minor, ADR ruling): a data error of the highlight insert demotes

*Where.* `run_op` demotes and closes on every `Err` (`runtime.rs:1583-1592`), including
`LeaderError::Database` from `highlight_txn` (`:1638`) for a server-reported data error.

*Trigger.* The engine leader looks up the owner and the match (`HighlightRow::from_highlight`
takes them), then inserts. Between the two, account deletion removes the `users` row (or the
retention job a `matches` row): the insert fails with FK `23503` (`highlights.user_id
REFERENCES users ON DELETE SET NULL`, `init.sql:251-254`). Today `store_and_push` just fails
that one highlight. Here the leader demotes, drops its engines, and the next leader restores
and re-finalizes. The FK race clears on the next lookup; a deterministic failure (a
`program_limit_exceeded` such as an over-long array or index entry) would repeat on every
tenure: demote flapping with a restore each time and no highlight committed.

*Second defect.* `highlight_txn` treats any `54000` as the commit-time queue-full case
(`:1625`). `54000` is the generic `program_limit_exceeded` code; raised by the `INSERT` it
leaves the transaction aborted, and the re-run's `BEGIN` fails with `25P02`, which then demotes.
Safe, but the comment "the failed COMMIT rolled the transaction back" is wrong for that case.

*Demonstration.* `r102_05_a_data_error_of_the_highlight_insert_does_not_demote` asserts the
reading I propose (§3, item 4). Result: `(demotions, sessions, engine) = (1, 1, false)`.

*Fix, if Agent 01 narrows the rule.* See §3, item 4. Also record which statement failed and
re-run only for a `54000` of the `COMMIT`.

### R102-06 (minor): a lost role lock is never noticed for maintenance

*Where.* The lease statement is `SELECT clock_timestamp()` (`runtime.rs:1385-1394`); it proves
the session is alive, not that it holds what the watch says. Only an engine fenced write checks
ownership. Unlike the guard (T2.87 item 3), the leader session never re-reads its pid, and
since R94-07 there is no guard in `postgres` mode.

*Scenario.* Decision 4 names the cases: a session "terminated or replaced behind the elector
(an accidental pool, a reconnect-on-error wrapper, a transaction pooler)". R102-01's restart is
a fourth. A keeps `maintenance` for good while B takes `CSLLDMNT`, and keeps `engine` until its
next fenced write.

*Demonstration.* `r102_06_two_instances_never_both_believe_they_lead_maintenance`
(`pg_advisory_unlock_all()` on A's leader session through the debug hook). Result: `A Roles {
engine: true, maintenance: true } and B Roles { engine: true, maintenance: true } both lead
maintenance`.

*Fix.* Make the lease statement prove the roles in the same round trip, at no extra cost:
`SELECT clock_timestamp(), pg_backend_pid(), <engine owned>, <maintenance owned>` (the
ownership predicate per key). Demote and close if the pid differs from the session's or a held
role is not owned. This also closes R102-01's window within one tick. Write safety does not
depend on it (the fence), so minor.

### R102-07 (minor, ADR timing): a half-open session endpoint is slower than T2.99 states

With both dedicated connections half-open (the route drops packets, no RST), production values:
* the leader session's next lease statement times out: down at ≤ 8 s;
* `pool_hb` starts only once the leader session has been down 2 × 5 s (`runtime.rs:1021-1028`),
  at about 18–20.5 s (watchdog period 2.5 s);
* condition 1(a) holds 15 s later, at about 33–36 s; condition 2 already holds (the peer's
  echo is ≥ 10 s ahead and upserted by about 25 s), so 503 there;
* the `Goodbye` follows 15 s of 503, at about 48–51 s.

T2.99 item 3 says "up to about 45 s". With a refused route (RST) the instance meets the ADR:
condition 1(b) at 15 s, 503 by about 30 s, `Goodbye` by about 45 s. The 2 × gate exists because
`leader_down_since` is set at startup (`:2183`), before the first session; Agent 08's phase-1a
flake fix. Fix (either): start `pool_hb` as soon as an *established* leader session is lost
(a "has been up once" flag keeps the startup case quiet), which gives about 26 s to 503 and
about 41 s to the `Goodbye`; or Agent 01 amends the timing text for the half-open case. Without
`pool_hb` at all the instance never leaves 200 in this case (§5, revert check B), so ambiguity
1's `pool_hb` is required, not optional.

### R102-08 (minor): the `single` guard and poolers that reject `options`

`cluster.rs:279` adds `.options(leader::TCP_OPTIONS)` to the guard's connect, as T2.87 item 7
requires. The session URL defaults to the main URL in `single` mode, and that may be a pooler.
PgBouncer accepts only the startup parameters it tracks unless `ignore_startup_parameters`
lists the others, so it refuses the connection: the guard never connects, `CSLSINGL` is never
held (the mixed-mode protection of Decision 1 is gone), and the guard logs a `warn` per
backoff. That is a new log line in default `single` mode. Serving is unaffected. (Behind a
*transaction* pooler the guard was already ineffective: the pid check ends every session,
T2.87 item 3.) Fix: if the connect fails with an error that names a startup parameter, retry
without `options` and keep the `SHOW` warning (which then reports all four). Agent 13: list the
platforms whose default URL is PgBouncer.

### R102-09..R102-11 (nits)

* R102-09: `lease_ok` is stamped with `mono_now()` after the statement returns
  (`runtime.rs:1394`). Stamp it before the send. That is conservative by the statement's
  latency (≤ 3 s).
* R102-10: `leader_task` answers queued writes at once only during the backoff sleep
  (`:1237-1252`). During `connect_leader` (`:1213-1217`, up to 10 s) and the session setup
  (`SHOW`, the wait for `LISTEN`, `:1289-1323`, up to 12 s + 10 s) a write waits. Callers check
  `holds()` first, so only writes queued just before a session ended are affected.
* R102-11: `adr0018_phase2a.rs:1384` `assert_eq!(a.status.hb_sent(), a.status.hb_sent())` is
  a tautology (intended: no leader-session `hb` while it is down). The latch's catch-up gate
  (`runtime.rs:1898-1903`) has no test that fails when it is removed (§3, ambiguity 2).

## 2. Status of open R94 and R97 findings

| Id | Status | Evidence (code at `ea32a40`) |
|---|---|---|
| R94-07 | **closed in code** | `start_guard` returns `Some` only in `single` mode (`cluster.rs:220`), `main.rs:214` uses it; the `CSLSINGL` check runs read-only on the leader session at the first tick and every 60 s (`runtime.rs:1462-1481`). Test `postgres_mode_starts_no_guard_and_holds_pool_plus_two_connections` (pool + listener + leader session). The real `serve` path is not exercised while it refuses `postgres` (ambiguity 10): an end-to-end check is due when 2b lifts the refusal (§6). |
| R94-08 | **open** (phase 3) | Unchanged: `probe_task` not stop-aware inside `probe_once`, `Cluster::shutdown` waits each handle ≤ 6 s in sequence, the `AppState → ClusterStatus` cycle. New in 2a: the abort path leaves the `Roles` watch, `leader_connected` and `leader_pid` set after shutdown (R102-01); `pool_hb` runs inside the watchdog, so a stalled pool delays the watchdog by up to 2 × the op timeout. No new connection leak: the leader connection is closed or dropped on every path, and `pool_hb` uses sqlx's own `Transaction`, which rolls back on drop. |
| R94-11 | open | Task 21 (phase 2b). |
| R94-13 | open (optional) | New debug-only hooks (`test_leader_sql`, `leader_after_connect_sql`, `GuardConfig::after_connect_sql`, `test_advance_clock`, `test_drop_echoes`) are all `cfg(debug_assertions)`; `test_leader_sql` runs arbitrary SQL on the leader session without role or lease check, so the gate matters. |
| R97-01 | **closed** (T2.98) | `txn.rs:32-73`; the two R97-01 demonstrations run un-ignored in `adr0018_review_t297` and pass (§5). |
| R97-02 | **closed** (T2.98) | `txn.rs:212-213`: re-run only if the body sent (`sent > 0 && is_queue_full`). The new highlight path does the same through `notify` (§4.2). |
| R97-03 | **closed** (task 20) | Condition 1(b) (`runtime.rs:1821-1830`); the `Goodbye` follows readiness (`:1933-1985`). Timing caveat for half-open endpoints: R102-07. |
| R97-04 | **closed** (task 20) | The outage ends only on an own echo (`:1939-1941`); `unechoed_since` is reset only by an echo (`:837`); test `reconnects_without_an_echo_do_not_end_an_outage_but_an_echo_does`. |
| R97-05 | open | Task 21 (phase 2b). |
| R97-06 | **closed** (T2.98) | Flag after commit (`txn.rs:168`); the highlight path raises it after `COMMIT` (`runtime.rs:1616-1618`), the `hb` after its `COMMIT` (`:1750-1753`). |
| R97-07 | closed | Accepted by the lead (T2.99 item 6); the log fix landed in T2.98. |

## 3. Agent 08's eleven ambiguities: my positions

1. **`pool_hb` (the `hb` over the main pool while the leader session is down): agree, it is
   required.** Without it, a half-open listener is never tested while the leader session is
   down, and the R97-03 case with a half-open endpoint stays 200 forever: with `pool_hb`
   disabled locally, both task-20 tests that cover it fail (§5, revert B). It respects RE-10:
   a failed pool send only skips (`:1700-1702`, `:1731-1734`), it is never a readiness event.
   Proposed ADR text: "While the leader session is down, the instance sends its `hb` over the
   main pool, at most once per interval; the echo rules and condition 1(a) apply to it." Fix
   its rate (R102-04) and start it on the loss of an established session (R102-07). Carrying
   `c` is optional.
2. **The latch's catch-up gate is moot: agree, and the test change is right.** After an own
   echo, the own in-memory `echo_at` is at most about 12.5 s old (the watchdog kills the
   listener past the echo timeout and `sent` is cleared on every `LISTEN`). A peer's *stored*
   value would have to be at least 10 s later than that, which is possible only for a
   just-upserted peer and an echo of a nearly 10 s old send. So condition 2 is false and
   R94-02 releases the latch, practically always before the catch-up finishes. Removing the
   phase-1a assertion "stays 503 until the catch-up has finished" follows the amended ADR
   (T2.99 item 2 plus R94-02); it weakens no guarantee the ADR still states. The *latch*
   itself still matters: it holds 503 while condition 1(a) flickers with alternating send
   failures. Agent 01 should reword the hysteresis sentence ("returns to 200 when condition 2
   is false, or when an echo has arrived and the post-reconnect catch-up has finished"), and
   a test should still pin the gate if it stays (R102-11).
3. **Highlight transaction on the leader connection, outside `BusTx`: agree; it is
   cancel-safe.** The fence requires the leader session, and `BusTx` is pool-based. Checked
   (§4.2): the loop owns the connection, an op runs to completion inside the select handler, a
   dropped caller only drops the reply, every timeout or non-queue-full error ends the session
   and closes the connection (never pooled), a task abort drops it. A transaction can never
   outlive its session. The 0-row case is told apart correctly inside the same transaction:
   the lock can be lost only with the session. One defect: the `54000` origin (R102-05).
4. **"Any error demotes" vs a poison highlight row: narrow it, but only for server-reported
   data errors of the highlight insert.** The rule exists because after a client timeout or a
   transport error the session's state (and its lock hold count) is unknown. A class `22`
   (data exception) or `23` (integrity constraint) error is an answer from the server: the
   session is usable, and the role lock is untouched (only the session's death or its own
   unlock releases it), so keeping the role does not weaken write safety, which rests on the
   fence of every later write. Demoting there costs a restore per occurrence, and a row that
   fails deterministically would make the engine flap with no highlight committed (R102-05,
   demonstrated with an FK race). Proposed rule: on `22xxx`/`23xxx` from the highlight
   `INSERT`, `ROLLBACK` on the same session within the op timeout (if that fails or times
   out: demote and close), log `error` with the highlight id and a counter, return the error to
   the caller, keep the role. Everything else still demotes and closes: a 0-row write of a
   non-holder (`Fenced`), client timeouts, transport errors, `25P02`, `40001`/`40P01`, `55P03`,
   `57P0x`, `08xxx`, `53xxx`, `XX000`, and any error of `COMMIT` other than the queue-full
   re-run. Snapshot and stats writes can keep "any error demotes" (their inputs are the
   engine's own state).
5. **Squatter grace 10 s, immediate upsert on a new pid, `instance_live` 45 s: accept.** The
   grace is on the *holder's* `backend_start`, so a long-lived foreign session that takes the
   lock later is reported at once; a new peer is spared for one upsert. The cost is that a
   squatter is reported up to grace + 60 s late. An instance whose upserts fail for 45 s is
   reported as a squatter by its peers, which is right (it is not live).
6. **Condition 1(b) clock eager (set when the listener stops, cleared on `LISTEN`): accept.**
   That is the literal reading of "has not been listening for more than 15 s without
   interruption". A listener that reconnects briefly resets 1(b), and 1(a) (reset only by an
   echo) covers that case, given sends (R102-07).
7. **`peer_healthy` bounded by the op timeout: accept.** `/health/ready` already runs an
   unbounded `SELECT 1` on the pool first (`app.rs:23`), so a stalled database is already
   visible there. Counting a timeout as false keeps the "no instance 503 without a healthy
   peer" direction.
8. **TCP read-back with `SHOW`: accept.** I checked PostgreSQL 16: after `SET`, `SHOW` returns
   `10`, `5`, `3` and `25000` without units, so the string comparison in
   `check_tcp_settings` is exact. A Unix socket reads `0` and warns, as intended.
9. **`pg_locks` predicate rather than an epoch row: accept.** The predicate matches Decision 4
   character for character (`leader.rs:127-133`), needs no `database` filter
   (`pid = pg_backend_pid()`), and the three statements put it in the `SELECT … WHERE` (unit
   test plus the non-holder tests for new and existing keys).
10. **"No guard" tested through `start_guard` and `pg_stat_activity`: accept for 2a.** When
    phase 2b lifts the refusal, an end-to-end test of the real `serve` path in `postgres` mode
    is required (§6).
11. **`sqlx::query` instead of `raw_sql` in the spawned leader task: accept.** One statement
    per call; the extended-protocol difference is the accepted R97-07 one.

## 4. Specific checks requested

### 4.1 Split-brain safety

* **Two engine leaders both writing: impossible.** Every engine write (`SNAPSHOT_UPSERT_SQL`,
  `STATS_UPSERT_SQL`, `HIGHLIGHT_INSERT_SQL`, `leader.rs:140-167`) carries the ownership
  predicate in its own `SELECT … WHERE`, filtered by `pid = pg_backend_pid()`, `classid`/`objid`
  of `CSLLDENG`, `objsubid = 1`, `granted`. Only one backend can hold the lock. The statements
  run only on the leader `PgConnection` through the loop (`run_op`). Tested: a non-holder
  writes 0 rows for new and existing keys and leaves the holder's value; after
  `pg_terminate_backend` the next write errors and writes nothing, then demotes; after a lock
  lost behind the elector the write returns `Fenced` with 0 rows, then demotes.
* **Two instances both *acting*.** Possible for up to one lease round after a termination (the
  ADR accepts it), and indefinitely in R102-01 and R102-06, which phase 2b must not inherit.
* **Lease check before every leader action, monotonic, < 8 s.** In the loop before every
  fenced write (`runtime.rs:1537-1546`) and as `check_lease` for 2b's in-memory actions
  (`:1136-1146`). `tokio::time::Instant` is `CLOCK_MONOTONIC`; the debug skew is compiled out
  of release builds. Stamping: R102-09. Starvation: R102-02.
* **Demote before close.** On every path that reaches the end of `leader_session`
  (`:1346-1358`), in `run_op` before the reply (`:1589`), in `check_lease`. Not on a panic or
  an abort (R102-01).
* **Fenced predicate and the database filter.** The predicate needs none (`pid =
  pg_backend_pid()`); the squatter query and `single_instance_live` filter `database` to the
  current database (`leader.rs:335`, test with a lock on another database of the same
  server). The squatter query matches `objsubid = 1` (the bigint form), correct for the role
  keys.
* **A leader whose connection silently dies.** The next lease statement or `hb` times out
  after 3 s: demote, close (drop), reconnect, compete. A demotes at most 8 s after the loss;
  the server releases the old backend's lock about 25 s after its last packet (keepalive and
  `tcp_user_timeout`, read back with `SHOW`); until then nobody else gets the lock, and A's new
  session cannot get it either. Test: `a_hanging_leader_session_with_a_healthy_listener_stays_200`
  (relay). The 25 s server-side release cannot be tested with a user-space relay (the relay's
  kernel answers the server's keepalives); Agent 10 should measure the 40 s failover on a real
  network cut (netns/iptables) before phase 3.
* **Election.** `pg_try_advisory_lock` per role not held, once per tick, never retried after a
  timeout (a timeout ends the session, `:1454-1459`); release only by close or
  `pg_advisory_unlock_all()` (graceful stop, `:1365-1374`). Exception: R102-03.

### 4.2 The highlight transaction's cancel-safety (R97-01 class)

`highlight_txn`/`highlight_attempt` (`runtime.rs:1601-1667`) use a raw `BEGIN`/`COMMIT` on the
leader connection, the pattern that caused R97-01 on a pool connection. Here it is safe:
* the connection is a `PgConnection` owned by the loop, never returned to any pool;
* a fenced write runs inside the `select!` handler, which no other branch cancels; a caller
  that is dropped mid-wait only loses the reply (`submit`, `:1150-1156`);
* a client timeout (`timed`, 3 s around each attempt) → `LeaderError::Database` → `run_op`
  demotes and returns `Some(why)` → the loop breaks → `leader_closed` closes (or drops) the
  connection. The server rolls the open transaction back with the session;
* any SQL error other than the commit-time `54000` takes the same path; `NotOwner` returns with
  the transaction open and the same path closes it;
* the commit-time `54000` leaves the session idle (a failed `COMMIT` ends the transaction), and
  the re-run starts from `BEGIN` without `hl`, raising the RE-18 flag after its `COMMIT`; a
  replay (0 rows, still owner) commits and sends nothing;
* a task abort (shutdown) drops the connection.
The only defect is the `54000` origin (R102-05): safe, but a spurious demotion.

### 4.3 "No instance ready" with the tightened condition 2

I tried to construct a counterexample against `condition2` (`runtime.rs:385-406`), `ready_at`
(`:1884-1914`) and `outage_tick_at` (`:1933-1985`).
* Let X have the latest in-memory `echo_at`. Every live peer's stored value ≤ its in-memory
  value ≤ X's, so condition 2 is false on X, also while latched (the latch re-evaluates it), and
  also when the pool fails (false). X answers 200 and never sends the `Goodbye`. Holds.
* Instances with no echo yet: a NULL stored `echo_at` never counts, so they cannot make anyone
  503 among themselves.
* The in-memory value can step back slightly when a pool `hb` and a leader-session `hb`
  overlap (their `n` order and `db_us` order can differ by up to the op timeout); 3 s against
  a 10 s lead does not break the argument.
* The one counterexample is the one the ADR accepts (T2.99 item 2, "Cost"): a peer that
  crashed with the latest echo keeps its row fresh for up to 30 s, and if every live instance
  has a local fault at the same time, all of them answer 503 until the row ages out.
* Evaluation is not atomic across instances, but each instance's answer depends only on its
  own in-memory value and the stored values, so X stays 200 at every instant.
Revert check A (§5): with condition 2 back to "any fresh peer", both "every instance cut"
tests fail at their first poll, so the lead is guarded.

### 4.4 Readiness flapping and task 20 timings

* Flapping: the latch holds 503 through a flickering condition 1(a); the peer's stored value
  refreshes every 15 s within a 30 s window, so condition 2 does not flicker unless the peer's
  upserts stall (acceptable). The outage `Goodbye` needs 503 at every poll for 15 s; one 200
  restarts that clock.
* Timings with production values: a refused listener reaches 503 at 15–30 s and the `Goodbye`
  at 30–45 s, as T2.99 states; a half-open session endpoint takes longer (R102-07); a half-open
  listener with a working leader session reaches 503 at ≤ 20–30 s.
* Task 20's list: 1(b) (`:1821-1830`); 1(a)'s clock reset only by an echo; condition 2 with a
  bound own value and a `ClusterConfig` lead; the same condition 2 for the latch and the
  outage; the `Goodbye` once per outage after 15 s of 503 while the pool answers; an outage ends
  only on an own echo; the degraded log covers 1(b) (`local_fault`, `:971-993`). All six listed
  tests exist, including `no_goodbye_when_every_instances_listener_is_down` without its
  shortened window.

### 4.5 The phase-1 test adaptations

* `adr0018_phase1a` half-open test (`:1274-1285`): the 503-until-catch-up assertion was dropped
  and the test now expects 200 after the first echo. Correct under the amended ADR (§3, item 2);
  no earlier guarantee the ADR still states is weakened.
* `adr0018_phase1b` outage tests: the injected start moved from "now" to "past the listener
  window" with `wait_condition2` first. This follows task 20 (the 503 clock starts at the first
  503). The "every listener down" test is *stronger* (both instances 200 at every poll, default
  peer window). The "database unreachable" test now requires a fresh 15 s of 503 after the
  database returns, as task 20 says. `the_outage_task_sends_the_goodbye_by_itself` measures its
  lower bound from before the cut (weak but in the safe direction); the phase-2a cut test
  measures from the first 503.
* `peer_echo_lead` and `listener_down_window` were added to every scaled config at 500 ms,
  i.e. scaled like the other windows.
I found no weakened guarantee.

### 4.6 `single` mode (T2.99 item 6)

`single` mode starts no cluster runtime; `/health/ready` is unchanged; `start_guard` starts the
guard as before. Differences: the guard sets the four TCP options and logs `warn` if `SHOW`
disagrees (required by T2.87 item 7; on a Unix socket that is four `warn` lines per guard
session), and R102-08. No other observable change.

## 5. Tests performed

PostgreSQL 16 local (`pg_ctlcluster 16 main start`, already online); own moto server
(`/home/user/.moto-venv/bin/moto_server -p 5297`, stopped afterwards); `CSL_REQUIRE_S3=1
CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5297`.

* `cargo test -p csl-api --test adr0018_phase2a`, 5 runs: `test result: ok. 23 passed; 0
  failed` each (18.6–19.4 s).
* `cargo test -p csl-api --test adr0018_phase1a`, 3 runs: `test result: ok. 29 passed; 0
  failed` each (12.3–13.8 s).
* `cargo test -p csl-api --test adr0018_phase1b`, 3 runs: `test result: ok. 23 passed; 0
  failed` each (19.3–19.8 s).
* `cargo test -p csl-api --test adr0018_review_t2102 -- --ignored`, 3 runs: `test result:
  FAILED. 0 passed; 6 failed` each, every test at its requirement assertion:
  * R102-01: `the watch still says Roles { engine: true, maintenance: true } (demotions 0)`;
  * R102-02: `demoted by its own writes (2094 writes, 0 hb sent meanwhile)`;
  * R102-03: `2 role(s) re-acquired on the session that had just been demoted`;
  * R102-04: `40 pool hb in 2 s with a 100 ms interval`;
  * R102-05: `(1, 1, false)` instead of `(0, 1, true)`;
  * R102-06: `A Roles { engine: true, maintenance: true } and B Roles { engine: true,
    maintenance: true } both lead maintenance`.
* Revert checks (local edits of `runtime.rs`, restored with `git checkout`, never committed):
  * A. `peer_healthy` passes `None` as the own echo (condition 2 without the lead):
    `a_cut_for_every_instance_leaves_every_instance_ready_and_a_staggered_cut_one` fails
    ("A answers 200 at every poll"), and so does phase 1b's
    `no_goodbye_when_every_instances_listener_is_down`. The lead is guarded.
  * B. `pool_hb` returns at once: `a_half_open_listener_is_detected_while_the_leader_session_is_down`
    times out ("the half-open listener is detected") and
    `a_session_endpoint_cut_answers_503_says_goodbye_once_and_recovers_on_an_echo` fails
    ("503 within the scaled 30 s"). `pool_hb` is guarded, and needed.
* Full `CSL_REQUIRE_S3=1 cargo test -p csl-api`: every suite `ok`, summed 391 passed, 0
  failed, 7 ignored (6 are the R102 demonstrations). `cargo fmt --all --check` and
  `cargo clippy --workspace --all-targets -- -D warnings`: clean.

## 6. Before the `serve` refusal of `postgres` is lifted

1. R102-01 and R102-02 fixed, their tests un-ignored (before 2b's role loops merge).
2. Agent 01's ruling on ambiguities 1–4 applied to the ADR and the code; R102-05's test
   un-ignored or replaced to match the ruling.
3. Tasks 14 (engine leader: ingest stops calling `sink.process` in `postgres` mode, gap-free
   feed, restore on acquisition, stats row), 15 (maintenance under `CSLLDMNT` with a lease check
   per job), 16 (instance row, health), 19 (`c` age), and §12 item 5: no snapshot or stats write
   over the pool in `postgres` mode, including `main.rs:241` `sink.flush()`; the graceful
   shutdown flushes fenced snapshots on the leader session *before* `Cluster::shutdown` unlocks.
4. An end-to-end test of the real `serve` path in `postgres` mode: no guard, at most pool + 2
   connections in `pg_stat_activity`, the cluster status installed for `/health/ready`, roles
   handed over on a graceful stop.
5. Phase-2b implementation review by Agent 11 (it checks tasks 14–16, 19, 21 and this list).
Before phase 3 (unchanged): task 21, R94-08, R102-03, R102-06, R102-07, R102-08, the
40 s failover measured on a real network cut, and Agent 13's deploy notes.

## 7. Method notes

* The demonstrations use only existing debug hooks: `test_leader_sql`, `test_advance_clock`,
  the bus test hook. R102-01 has no panic hook, so it shows the abort path, which skips
  `demote_all` for the same reason.
* R102-03's test depends on `check_lease` landing inside a tick's `hb` transaction; with a
  600 ms `hb` in a 100 ms interval that is nearly always the case (3 of 3 runs failed as
  expected). A false pass is possible in principle, a false failure is not.

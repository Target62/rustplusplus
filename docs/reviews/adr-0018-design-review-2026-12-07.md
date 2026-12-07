# ADR-0018 design review: running more than one API instance (T2.68)

Reviewer: Agent 11 (Security & Anti-Cheat). Date: 2026-12-07. Code read at `53922be`. Under
`services/` this is identical to `b8f0cb1`, the commit the ADR cites. Since then only doc lines
in four crates' `lib.rs` changed. This is a design review before implementation; no cluster code
exists yet. It follows the format of the ADR-0017 reviews (T2.45, T2.51).

Read for this review (read-only):
* DECISIONS.md: ADR-0018 in full, plus ADR-0010, ADR-0012/0012a (with the SEC-307 addendum),
  ADR-0016 and ADR-0017.
* SECURITY.md.
* `services/api/src`: `hub.rs`, `ratelimit.rs`, `highlights.rs`, `verifier.rs`, `maintenance.rs`,
  `realtime.rs`, `auth/refresh.rs`, `auth/mod.rs`, `auth/monitor.rs`, `auth/browser.rs`,
  `state.rs`, `main.rs`, `lib.rs`, `db.rs`, `telemetry.rs`, `seqguard.rs`, `uploads.rs`,
  `account.rs`, `admin.rs`, `monitoring.rs`, `crypto.rs` and `config.rs`.
* Migration `20261206000001_init.sql` (FKs).
* `crates/csl-highlights/src/id.rs` and `apps/desktop/src-tauri/src/core.rs` (`on_highlight`).
* The Oxide plugin's flush loop.
* `infra/deploy/*`.
* sqlx-postgres 0.8.6 `src/listener.rs`, the version in `Cargo.lock`.

## Verdict

**Approve with required changes RC-1..RC-6.** The architecture is sound. PostgreSQL stays the
only shared service, payloads are hints, and every handler re-reads the database. Singleton roles
use session advisory locks, and engine writes run on the lock-holding session. `single` stays the
default, and no wire or contract changes. I agree that no rate limit needs a shared store at
N ≤ 3. The inventory is complete in substance, and its file:line references are accurate
(§2).

It is not ready to accept as written. Four of its claims do not hold:

* "A revocation reaches every instance": not for account deletion. The `rf` handler fails open
  when the family row is gone, and `DELETE /v1/me` deletes it by cascade right after it revokes
  it (D18-01).
* "Missed notifications run catch-up": not for two loss paths that never reconnect a listener.
  * `rf` is sent after the commit, outside the transaction (D18-02).
  * A half-open listener connection is never detected (D18-03). sqlx's `try_recv` neither
    detects it nor returns `None` for every loss.
* "Two leaders of one role never act at the same time": false. Examples are a paused VM, an
  operator's `pg_terminate_backend`, and a pooler or platform TCP proxy. The 25 s release bound
  also fails behind the proxies the deploy docs name. Safety still holds through fencing, but
  only if fenced writes cannot run on a reconnected session (D18-04).
* "Denial of service inside a trust boundary that already allows reading the whole database":
  the boundary is `CONNECT`, which is wider. Any role that may connect can `LISTEN`, `NOTIFY`
  and squat every advisory lock with no grants at all; I reproduced this. The maintenance
  leader carries the GDPR deletion and retention jobs and the ADR-0017 erasure backstop, and has
  no liveness alert (D18-05).

None of the findings is High. The worst outcome of each Medium one is that a revoked session's
socket stays open until the next revalidation (60 s by default). If the instance cannot reach the
database, the bound is the socket's access-token lifetime (≤ 15 min, F-45). Today this is the
documented backstop for other instances; the ADR states a 1 s bound instead. The other outcome is
that highlights or match updates are silently lost on one instance. All the fixes are small and
change no wire format.

## 1. Findings

| ID | Severity | Finding | Change |
|---|---|---|---|
| D18-01 | **Medium** | **The `rf` handler and catch-up step 1 fail open.** The ADR closes a socket only if `token_families` has the row *and* it is revoked or expired. `DELETE /v1/me` commits `revoke_user_families` (`account.rs:320`) and then runs `DELETE FROM users` (`account.rs:380`). That cascades to `token_families` (`init.sql:27`, `ON DELETE CASCADE`). A listener that queries after stage 2 finds no row and closes nothing. The two stages are a few ms apart when the user has no active uploads, so this is a race against the listener's query. After a listener outage it is deterministic: catch-up step 1 runs long after the deletion. Pruned families (`maintenance.rs:156`) behave the same way. I reproduced this: the ADR predicate returns 0 rows, while `family_alive` (`realtime.rs:169`) correctly returns false. | RC-1 |
| D18-02 | **Medium** | **`rf` is not atomic with the revocation.** The table sends `rf` "after the commit". A crash, pool timeout or error between `COMMIT` and `pg_notify` loses it. No listener reconnects, so no catch-up runs anywhere, and only revalidation (60 s, configurable to 3,600 s) closes the sockets. `hl` and `in` are sent in-transaction; `rf` should be too. "The origin delivers through the listener too" also removes today's synchronous local close (`auth/mod.rs:351,407`, `refresh.rs:325`): with the origin's own listener down, even its local sockets wait. | RC-2 |
| D18-03 | **Medium** | **Listener liveness is undetected.** A `LISTEN` client never writes, and sqlx 0.8.6 has no client-side TCP keepalive option. A half-open connection therefore blocks in `recv` forever: partition, NAT or conntrack expiry, an idle timeout on a proxy, VM migration. `t_lost` is never set, readiness stays 200, and catch-up never runs. All of `rf`, `hl`, `cq` and `in` for that instance are lost silently. Separately, `try_recv` returns `Ok(None)` only for `ConnectionAborted`, `UnexpectedEof`, `TimedOut` and `BrokenPipe` (`listener.rs:282-303`). `ConnectionReset` and a FATAL `57P01` from `pg_terminate_backend` (Agent 12's test 5) come back as `Err`. A loop written `while let Some(n) = l.try_recv().await? {…}` would end the listener task for good. | RC-3 |
| D18-04 | **Medium** | **Leader election: overlap, fencing soundness and the 25 s bound.** <br>(a) Overlap happens. On `pg_terminate_backend`, the server releases the lock at once, a new leader takes it within 5 s, and the old one demotes up to 8 s later. A process frozen or a VM paused for > 25 s resumes believing it leads. <br>(b) Fencing by "writes on the lock-holding session" is sound only if that session can never be transparently replaced. A pool of size 1, or a reconnect-on-error wrapper, would run fenced writes on a new session without the lock. <br>(c) Server-side keepalives do not fire while the server has unacknowledged data in flight. Linux then retransmits for `tcp_retries2 = 15`, about 15 min. `tcp_user_timeout` is missing. <br>(d) Behind a session pooler or a platform TCP proxy, the server's keepalives probe the proxy, not the API. `infra/deploy/README.md:34` and `fly.toml.example:5` name Fly Postgres (flycast), Neon and Supabase. The lock then outlives a vanished leader by the proxy's client timeout, which defaults to OS keepalive 7200 s + 9 × 75 s. Safety is unaffected. Liveness is not: no engine and no maintenance for hours. <br>(e) Session advisory locks are re-entrant (verified). A retry of `pg_try_advisory_lock` after a client-side timeout raises the hold count, so a single `pg_advisory_unlock` does not release the lock. | RC-4 |
| D18-05 | Low | **CONNECT-wide lock squatting and no maintenance liveness.** Advisory locks, `LISTEN` and `NOTIFY` need no privilege. A role with only `CONNECT` (PUBLIC has it by default) held `CSLLDMNT`, and the next `pg_try_advisory_lock` from `postgres` returned `f` (§11). A squatter, or a leader whose maintenance task hangs in an object-store call while its heartbeat is fine, silently stops several jobs: <br>• GDPR pending deletions and retention (SEC-009); <br>• the ADR-0017 nonce-erasure backstop (`maintenance.rs:134-144`; SECURITY.md requires prune to run while the window is on); <br>• token, credential and nonce pruning. <br>Only engine staleness gets an alert (Agent 13 task 4). `CSLUPCAP` (`uploads.rs:69`) has the same exposure today: a squatter blocks every upload create. | RC-5 |
| D18-06 | Low | **The revocation bound is not stated, and its backstop is configurable to 1 h.** The ADR gives a 1 s p99 target and "60 s revalidation stays as the backstop". But `CSL_WS_REVALIDATE_S` accepts `1..=3600` (`config.rs:447`). Revalidation also fails open on a database error (`realtime.rs:313`, `matches!(…, Ok(false))`). The real unconditional bound is the F-45 per-socket access-token timer (`realtime.rs:230-232`, ≤ `CSL_ACCESS_TTL_S`, 15 min), which the ADR does not mention. | RC-6 |
| D18-07 | Low | **Payload metadata.** The security considerations say no payload holds live-round information. That is true of the content, not of the *existence and timing* of messages: <br>• `hl{u}` tells a listener that user `u` just finalized a highlight, mid-round. The desktop deliberately withholds exactly that until `RoundEnded` (ADR-0012; `realtime.rs:433-434`). <br>• The plugin flushes only non-empty queues on a 2 s timer (`CSLTelemetry.cs:308,396`), so `in{s}` timing is per-server event activity at 2 s resolution. <br>Roles with `SELECT` on `highlights`, `telemetry_events` or `game_servers.last_seen_at` already see this. Roles with only `CONNECT` (e.g. a `pg_monitor` role for Agent 13's queue-usage check) gain it. | RC-5 (text), RE-1 |
| D18-08 | Low | **Hints can resurrect old messages.** Without an age bound, a spoofed or very late hint re-delivers old items: <br>• `hl` re-delivers any old highlight, and the desktop's seen-list is bounded (`core.rs:794-800`); <br>• `cq` re-sends an old quarantine notice; <br>• `in` re-runs an outbox row up to 10 min old, past the 2 min processed set, and re-feeds the engine leader. <br>The engine's duplicate-id set is bounded too. | RE-2 |
| D18-09 | Low | **Mixed `single`/`postgres` operation.** It is "warn only" by design, but while it lasts: <br>• the `single` instance runs a second engine with unfenced snapshot writes, last writer wins against the leader; <br>• its batches never reach the outbox, so the engine leader misses them; <br>• its revocations are not pushed. <br>The ADR does not say that the mode switch must happen at N = 1. | RE-3 |
| D18-10 | Low | **Guard and probe details.** <br>• The guard lock is held for life, so it needs a dedicated, non-pooled connection: sqlx pool connections are recycled (idle timeout, max lifetime), which silently drops a session lock. <br>• If the guard is started in `build_state`, every parallel test `AppState` contends `CSLSINGL`. <br>• A probe `NOTIFY` sent on the listener's own connection can pass through a transaction pooler: both statements run on the same server connection, and a backend receives its own notifications. | RE-4 |
| D18-11 | Info | **Configuration consistency is security-relevant, not only correctness.** Row 14 lists the `LazyLock` policies, but `Config` and `CSL_SECRET_KEY` must match as well. <br>• A different `CSL_SECRET_KEY` breaks game-server secret decryption (`telemetry.rs:94-99`) and the CSRF key (`browser.rs:128`) between instances. <br>• A different `CSL_TRUSTED_PROXIES`/`CSL_TRUST_PROXY` makes one instance resolve every client to the proxy: the D17-02 failure, which also merges rate-limit buckets. <br>• `CSL_REFRESH_GRACE_S` on the maintenance leader decides the prune erasure for all instances. | RE-5 |
| D18-12 | Info | **Inventory additions** (§2): <br>• process wall clocks in security comparisons: token expiry binds `now_ms()`, Steam nonce windows, the ±300 s telemetry skew, the ADR-0017 window; <br>• the F-45 timer; <br>• the per-socket `staff` and `family` captured at upgrade. <br>None needs a design change; NTP must be required for the security checks too, not only for catch-up. | RE-8 (text) |
| D18-13 | Info | **Rate limits (Decision 3): agreed**, §5. | none |
| D18-14 | Info | **ADR-0017 (Decision 6): agreed**, §6. Moving the key-ring tick to its own ticker in every instance is an improvement: today a long retention run delays it. | test in RE-7 |
| D18-15 | Info | **Correctness notes for Agent 08**, not security conditions: <br>• Feed the engine leader each event's stored `received_at`, as `restore` does (`highlights.rs:321-329`), not the leader's `now`, so `max_event_age_ms` keeps its meaning after a delay or failover. <br>• Catch-up by `created_at ≥ t_lost − 5 s` misses an outbox row whose transaction ran longer than 5 s. <br>• Highlight catch-up skips rows that another instance already marked `delivered`. <br>• Agent 08 task 8 says 35 s and Agent 12 test 4 says 40 s. | RE-8 |

## 2. Inventory check (rows 1–16)

Every file:line reference was checked against the code. All point at the stated code; the one
exception is `main.rs:186`, which is now `:187`. The behavioural claims are also right:
* `Hub::revoke_user` has no production caller.
* `status = 'delivered'` is set only on a local send (`highlights.rs:503-515`).
* Every instance restores all snapshots (`main.rs:207-213`).
* Ingest never fails on engine errors (`telemetry.rs:194-198`).
* The verifier claims with `SKIP LOCKED` and a lease (`verifier.rs:187-250`).
* The cluster-safe locks in row 16 exist (`seqguard.rs:200`, `uploads.rs:88`, `monitoring.rs:132`,
  `auth/monitor.rs:154,191`).

A search for `static`, `LazyLock`, `OnceLock`, `Mutex<`, `RwLock`, atomics and `tokio::spawn`
over `services/api/src` finds nothing outside rows 1–15. There is no in-process cache of tokens,
roles, game-server secrets or monitoring credentials:
* `authenticate_token` reads the database on every request (`auth/mod.rs:106-119`).
* `server_secrets` reads the database on every batch (`telemetry.rs:84-113`).
* `auth/monitor.rs` uses no cache.

`csl_telemetry::replay::InMemorySeqGuard` and the `directory.rs` cache are not used by the API.
The API uses the PostgreSQL `seqguard`.

Missing from the table (D18-11, D18-12):

| What | Why it matters with N > 1 |
|---|---|
| `Config` as a whole and `CSL_SECRET_KEY` (`SecretBox`, CSRF key) | Must be identical. Mismatched proxy trust is a security fault (D17-02). |
| Process wall clock | Token/family expiry, Steam nonce age, telemetry skew and the ADR-0017 window compare `now_ms()` of whichever instance serves the request. Skew between instances moves those edges. NTP is already required; say so for these checks too. |
| F-45 per-socket access-token timer (`realtime.rs:228-232`) | Local and correct for N > 1. It is the unconditional upper bound for a revoked socket (RC-6). |
| Socket `staff` flag and `family` captured at upgrade (`realtime.rs:156-160`) | Cluster-safe only through revocation: a role change revokes the families (`admin.rs:1332`). An admin changing their own roles keeps their current family (`keep`), so their socket keeps the old `staff` flag. That is pre-existing and harmless under ADR-0012a, where staff get the player view. |

## 3. LISTEN/NOTIFY

**Spoofing.** `NOTIFY` and `LISTEN` need no privilege (verified with a role that has no grants).
Every kind can therefore be spoofed by anyone who can connect. The ADR's answer is that handlers
re-read the deciding facts, and that answer is right:

| Kind | Spoofed effect, as designed | With this review's changes |
|---|---|---|
| `rf` | Re-check of local sockets whose family is listed. Closes nothing live. | Unchanged under RC-1: a fail-closed check closes only sockets whose family is not alive. Spoofing can never close a live session, because the decision is the database's. |
| `hl` | Re-delivers a real highlight to its owner, from the row. Cannot redirect it. | RE-1 drops `u`. RE-2 bounds the age. |
| `cq` | Re-sends a real quarantine notice to the owner from the row. | RE-2 bounds the age. |
| `in` | Re-runs an existing batch's ADR-0012 view and re-feeds the engine leader. | RE-2: the row's `server_id` is authoritative, there is a per-server outbox watermark for the leader, and the processed set lasts ≥ the outbox lifetime. |
| flood | Each instance with sockets does a database read per `in`/`hl` and decodes everything. Queue overflow triggers catch-up repeatedly. | Acceptable inside the CONNECT boundary (RC-5). Recommendation: at most one catch-up per 5 s. |

**Payload content.** Only `v`, `k` and UUIDs or row ids; no tokens, hashes, nonces, MACs, epoch
ids, IP addresses or telemetry. Agreed, with these corrections:
* The table needs the unique message id field that the folding argument relies on (e.g. `m`),
  and the "only `v`, `k` and ids" test must allow it.
* Family ids are not credentials. Tokens are 256-bit random values, stored hashed
  (`crypto.rs:21-28`), and no route accepts a family id as proof of anything.
* The timing metadata is covered in D18-07.

**7,000-byte cap.** Correct and conservative: PostgreSQL 16 accepted 7,999 bytes and refused
8,000 (`payload string too long`). An `rf` with 150 UUIDs plus a message id measures 5,915 bytes
of compact JSON, and the cap allows 176. With RC-2 the chunks are sent inside the revoking
transaction. A 1,000-family revoke-all then sends 7 notifications at commit, which is fine.

**Handlers re-check the database.** Yes for `hl`, `cq` and `in`. For `rf` the predicate is
inverted (D18-01). The only correct predicate is the one revalidation already uses: a socket
stays only if its family exists, is not revoked and has not expired.

**Missed-notification catch-up.**
* Correct once a loss is *detected*: revocations check all local sockets, the outbox is replayed
  in id order with a processed set, and highlights are re-delivered.
* Detection is the gap (D18-02, D18-03). RC-2 removes the sender-side gap. RC-3 makes every
  listener-side loss visible within about 15 s.
* Catch-up must run on the same FIFO task as live delivery. Notifications received during
  catch-up queue behind it, otherwise a live `in` can overtake a replayed one (RE-8).
* Per-server commit order equals id order for the outbox only if the outbox row is inserted
  after the seq-guard row lock (`seqguard.rs:200`) in the ingest transaction. Say so in task 7.

**Revocation bound.** The bound that holds after RC-1..RC-3 and RC-6:

| Condition | Bound for `Goodbye{session_revoked}` on every instance |
|---|---|
| Bus healthy | p99 ≤ 1 s (target, measured by Agent 10). The origin's own sockets close at once (RC-2). |
| Any notification lost: listener dropped or half-open, overflow, crash | Catch-up on detection: ≤ about 15 s (RC-3). In any case ≤ `CSL_WS_REVALIDATE_S` (≤ 60 s in `postgres` mode, RC-6), as long as the instance can query the database. |
| Instance cut off from the database | ≤ the socket's remaining access-token lifetime (F-45, ≤ `CSL_ACCESS_TTL_S`, default 15 min). Such an instance cannot receive or produce any event for the socket in the meantime. RE-6 shortens this. |

## 4. Leader election, fencing and maintenance

**Keepalive math.** With `tcp_keepalives_idle = 10`, `interval = 5` and `count = 3`, the server
drops a silent peer 10 + 3 × 5 = 25 s after the last segment it received. The leader's 5 s
`SELECT 1` keeps the connection from ever being idle for 10 s while it is healthy. So the 25 s
figure is right, with three conditions:
1. **Direct TCP to PostgreSQL.** Through a session pooler or a platform proxy, these settings
   act on the server-to-proxy socket. The proxy's own client-side detection then decides, and
   OS defaults are 2 h 11 min (verified here: 7200/75/9).
2. **No unacknowledged data from the server.** Keepalives are suspended while data is
   unacknowledged, e.g. when the heartbeat's reply was in flight at the partition. Retransmission
   then rules, about 15 min (`tcp_retries2 = 15`, verified). `tcp_user_timeout = 25000` covers
   this case. It is a user-settable GUC since PostgreSQL 12 (verified `SET` works for a role with
   no grants).
3. **The settings took effect.** `SHOW` returns 0 for Unix-socket connections and on platforms
   that ignore them. The elector should `SHOW` after `SET` and warn.

**Demotion at about 8 s.** Correct for a running process: a 5 s period plus a 3 s timeout. It is
not a guarantee that two leaders never act at once, because a frozen or paused process cannot
demote. A terminated backend releases the lock at once, while its client learns of it only on its
next statement. So overlap must be assumed, and safety must come from fencing (engine) and from
concurrency-safe jobs (maintenance). That is what the ADR's design actually provides.

**Fencing.**
* "Engine writes go over the lock-holding session" is a sound fence: the lock and the write
  capability share one backend's fate.
* It holds only if the session can never be replaced behind the elector's back (D18-04 (b)).
* The robust form costs one predicate. Each fenced statement checks in the same statement that
  its own backend holds the lock:
  ```sql
  … WHERE EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()
                    AND classid = x'43534C4C'::bigint::oid AND objid = x'44454E47'::bigint::oid
                    AND objsubid = 1 AND granted)
  ```
  Verified in §11: the holder's upsert wrote 1 row, the same statement from another session wrote
  0, and the holder's value survived.
* With this predicate a transaction pooler or an accidental reconnect makes the fenced write a
  no-op, instead of a silent split brain.
* The alternative is a fencing epoch row incremented on acquisition and compared by every fenced
  write.

**Maintenance concurrency (Decision 5).** I checked each job for two concurrent runs, as happens
in an overlap, a mixed-mode deploy or a squatter's release.

| Job | Two concurrent runs | Verdict |
|---|---|---|
| prune `DELETE`s (`maintenance.rs:125-165`) | Idempotent. The loser deletes nothing. A deadlock (40P01) aborts that run's remaining statements until the next interval. | Safe |
| prune ADR-0017 erasure (`:134-144`) | `FOR UPDATE SKIP LOCKED` | Safe |
| `seqguard::prune` | Idempotent `DELETE … USING` | Safe |
| `abort_stale_reservations` (`uploads.rs:478-492`) | Each run resets only the clips its own `UPDATE … RETURNING` returned | Safe |
| pending deletions (`account.rs:462-501`) | Store `DELETE` is idempotent and `NotFound` is handled. `attempts` is counted twice on a failure. | Safe |
| retention (`account.rs:574-689`) | `DELETE … LIMIT` overlaps. `HEAD` loops duplicate work. Inserts use `ON CONFLICT DO NOTHING`. | Safe |
| sha256 verifier and recheck | Built for sharing | Safe |

So "maintenance needs no fencing" is right. The risk with maintenance is not two leaders but
*no* leader (D18-05).

## 5. Rate limits per instance (Decision 3)

I agree that per-instance budgets are acceptable for N ≤ 3 and that no class needs a shared store.

| Endpoint group | Classes | Abuse with N × budget | Security-critical? |
|---|---|---|---|
| Refresh, Steam callback, device verify, monitor auth failures | `AuthIp` | 180/min per address at N = 3. Refresh, access and monitoring tokens are 32 random bytes (`crypto.rs:21-25`), so guessing is infeasible at any rate. | No |
| Device user codes | `CodeMissIp` | Alphabet of 27 symbols (`crypto.rs:295`), length 8, TTL 600 s (`config.rs:256`). Reproduced: 60/min × 10 min × 100 live codes / 27^8 ≈ 2.1·10⁻⁷ per address per code lifetime. Botnets dominate regardless of N. | No |
| Monitor | `MonitorCredential` (per credential), `AuthIp` | 90/min of aggregate reads. The rejected-use audit is throttled in the database under an advisory lock (`auth/monitor.rs:185-200`). | No |
| Uploads | `UploadCreate`, `UploadComplete`, `Presign` | Capacity and quota are decided in the database under `CSLUPCAP` (`uploads.rs:69,88`). Presigning is CPU only. | No: the real limits are in the database |
| Account | `AccountExport` (2), `AccountDelete` (3) | Delete needs a recent login (`account.rs:302`). Export work is bounded. | No |
| Realtime | `WsUpgrade*`, socket caps | These protect instance resources, so per instance is the right unit. | No |
| Telemetry | `TelemetryIp` | HMAC-authenticated servers | No |

Two notes for the runbook. N multiplies the audit rows written on failure paths that are not
throttled in the database. And Decision 3's "Revisit if N > 3" should name the first candidate:
`CodeMissIp`, the only budget that bounds a guessing attack.

## 6. ADR-0017 interaction (Decision 6)

Agreed:
* **The ring stays per instance.** No key material is persisted or sent. Payloads carry no epoch
  ids, and `api_instances` holds no key data.
* **A misrouted replay gets today's outcome.** It is `key_unavailable` reuse with the family
  revoked, which equals today's behaviour with the window off.
* **A colliding epoch id on another instance cannot mint a pair.** The derived refresh token is
  compared in constant time with the stored successor hash before anything is issued
  (`auth/refresh.rs` `ct_eq(&hash_token(&derived.refresh), successor_hash)`).
* **The shared-ring rejection is correct.** WAL, PITR and replicas would hold the keys, which is
  D17-01 again, and the `pg_notify/` queue is on disk and readable by any `LISTEN`er.

Keep the default `CSL_REFRESH_GRACE_S=0` for multi-instance deployments, as the ADR says. In a
mixed-config cluster the maintenance leader's `CSL_REFRESH_GRACE_S` decides the prune erasure for
everyone (RE-5). Required test (RE-7): on an instance that is *not* the maintenance leader, the
key ring still erases expired keys within one tick. This is the SECURITY.md "at most 5 s" claim.

## 7. Mode-mismatch guard and `CSL_DATABASE_SESSION_URL` probe

The guard's intent is right: warn and never refuse, because rolling deploys overlap. Required
details are in RE-4:
* the guard runs on a dedicated `PgConnection`, never a pool connection, and is held for life;
* it is started only from the binary's `serve` path, so `build_state`, the test suite and library
  users see no change;
* in `postgres` mode it is checked every 60 s, not only at startup;
* a guard connection failure is logged at `warn` with backoff and never affects serving.

The `LISTEN` self-probe catches transaction-mode pooling only if the probe `NOTIFY` goes over a
*different* connection (the main pool). On the listener's own connection both statements can run
on one server connection, and a backend receives its own notifications.

The probe says nothing about the leader session. RC-4's in-statement ownership check covers that
by failing closed.

## 8. Rollout and rollback

* **Default `single`: acceptable.** The behaviour changes are one extra idle connection and a
  guard log line when two `single` instances share a database. A Fly single-machine deploy or a
  compose `up -d` replaces the instance without overlap, so the line should be rare. The three
  new tables stay empty, and the migration is additive.
* **The `single` ↔ `postgres` switch must happen at N = 1.**
  * Rollout: deploy the new version in `single` mode, switch it to `postgres` while still at
    N = 1, then scale.
  * Rollback: as the ADR says, scale to 1 first, then set `single`.
  * RE-3 makes an accidental mixed state much less harmful.
* **Rollback leaves outbox rows behind.** They are never pruned in `single` mode. Prune
  `realtime_outbox` in both modes; it is one cheap `DELETE`.
* **Phase 3 gate.** Add RC-3's listener heartbeat test and RC-4's overlap test to the
  two-instance suite. Phase 3 also needs the RC-5 deployment prerequisites (dedicated role,
  `REVOKE CONNECT … FROM PUBLIC`) and the maintenance-liveness alert.

## 9. Required changes, as edits to ADR-0018 (Agent 01 applies them; I do not edit DECISIONS.md)

**RC-1 (D18-01): revocation handlers fail closed.**
* Decision 2, table row `rf`, "Every listener does": replace the query with "if a local socket has
  one of these families: `SELECT id FROM token_families WHERE id = ANY($1) AND revoked_at IS NULL
  AND expires_at > $now`; close every listed local socket whose family is **not** returned (a
  missing row counts as revoked; same predicate as `family_alive`)."
* Catch-up step 1: "close every local socket whose family is missing, revoked or expired."
* Agent 12 test 1: add account deletion (`DELETE /v1/me`) with the socket on B.
* Add a catch-up test in which the family row is deleted during the gap.

**RC-2 (D18-02): `rf` is atomic with the revocation, and local revocation stays direct.**
* `rf` row, "Sent by": "inside the revoking transaction, before `COMMIT`, in `revoke_family`,
  `revoke_user_families` and the reuse branch (chunked)."
* "The origin delivers through the listener too": add "except revocation: after the commit the
  revoking instance also calls `hub.revoke_families` for its own sockets, as today (a second
  signal is a no-op because the connection is already detached)."
* Agent 08 task 5: test that a rolled-back revocation sends nothing.

**RC-3 (D18-03): listener liveness.** Decision 2, "Missed notifications", add:
* "Every 5 s each instance sends a heartbeat `{"v":1,"k":"hb","i":<instance id>,"n":<counter>}`
  over the main pool and expects its own echo within 10 s.
* A missing echo, or **any** `Err` from `try_recv`, counts as a loss. The listener drops the
  `PgListener`, reconnects, sets `t_lost` to the last echo time and runs catch-up.
* The listener task is supervised: if it exits or panics it is restarted with catch-up.
* Readiness uses the age of the last echo (503 after 15 s).
* The listener session also sets the TCP settings of Decision 4 and `tcp_user_timeout`."

Agent 12 test 5: add a frozen listener, which the harness can do with a small TCP relay that
stops forwarding. Assert detection ≤ 15 s and the catch-up results.

**RC-4 (D18-04): leadership.** Decision 4:
* (a) Replace "so two leaders of one role never act at the same time" with: "Two leaders can
  overlap briefly: a paused or frozen process, a terminated backend whose client has not noticed
  yet. Safety does not depend on timing: engine writes are fenced, and maintenance jobs are safe to
  run concurrently (Decision 5)."
* (b) Fencing: "The leader session is one dedicated `PgConnection`, never a pool and never
  reconnected while a role is held. Any error or timeout on it demotes first, then closes it.
  Every fenced statement checks in the same statement that its backend holds the role's lock
  (`pg_locks`, `pid = pg_backend_pid()`, `granted`), or compares a fencing epoch row. Release is
  by closing the session or `pg_advisory_unlock_all()`, because session locks are re-entrant."
* (c) "Before every leader action (tick batch, snapshot flush, stats write, start of a maintenance
  job) the elector checks that its last successful heartbeat is < 8 s old on the monotonic clock;
  otherwise it demotes."
* (d) Add `tcp_user_timeout = 25000` and verify the settings with `SHOW`. State that the 25 s and
  40 s bounds need a direct TCP connection. Behind a session pooler or platform proxy the bound
  is that proxy's client timeout. Agent 13 documents a direct session endpoint per platform, or
  the proxy setting that matches.
* (e) Agent 12 test 4: add "terminate the leader's backend; the old leader's next fenced write
  writes nothing, before it demotes."

**RC-5 (D18-05, D18-07): trust boundary and maintenance liveness.**
* (a) Security considerations: replace "inside a trust boundary that already allows reading the
  whole database" with: "Any role that may `CONNECT` can `LISTEN` (and see every id, plus the
  timing of `in` per server and `hl` per user during a live round), `NOTIFY`, and hold any
  advisory lock, without any grant (verified)."
* (b) Make "a dedicated API role, `REVOKE CONNECT … FROM PUBLIC`, and every other role that can
  connect (backup, monitoring) listed and trusted at the database-read level" a phase-3
  prerequisite. It is no longer a runbook item only.
* (c) Maintenance liveness:
  * The maintenance leader records `last_success_at` per job, cluster-wide (in `api_instances`
    or a small table).
  * Agent 13 alerts on "no instance holds `maintenance` for > 2 min" and on "a job's last
    success is older than 3 × its interval".
  * The elector logs at `error` when a role lock is held by a backend that is not a live
    `api_instances` row (`pg_locks` joined with `pg_stat_activity`; record each instance's
    leader-session pid in its row).

**RC-6 (D18-06): state the revocation bound and keep its backstop short.**
* Add the bound table of §3 to the ADR. The SECURITY.md "Revoked sessions" row will carry it at
  implementation review.
* In `postgres` mode, `CSL_WS_REVALIDATE_S > 60` is a startup error. `single` mode is unchanged.

## 10. Recommended changes (not conditions of approval)

* **RE-1 (D18-07): drop `u` from `hl` and `cq`.**
  * Each instance with sockets does one primary-key read per highlight (a few per minute) and
    routes by the row's owner.
  * This removes the per-user timing channel and the mismatch path.
* **RE-2 (D18-08): bound the age of hints.** Handlers ignore rows older than a horizon:
  * `hl`: `created_at > now − 5 min`, status `detected` or `delivered`;
  * `cq`: `quarantined_at > now − 10 min`;
  * `in`: take `server_id` from the row; the processed set lasts at least the outbox lifetime
    (10 min); the engine leader keeps a per-server watermark of processed outbox ids and ignores
    anything at or below it outside catch-up.
* **RE-3 (D18-09): single mode also holds the role locks.** A `single` instance also tries to
  take `CSLLDENG` and `CSLLDMNT` on its guard connection (no extra connection), so a `postgres`
  instance cannot start a second engine or maintenance loop next to it. Document "switch the
  mode at N = 1".
* **RE-4 (D18-10): guard and probe details**, as in §7.
* **RE-5 (D18-11): configuration fingerprint.**
  * `api_instances` gets a `config_fp` column: SHA-256 over the security-relevant non-secret
    settings (proxy trust and header, refresh grace, token TTLs, revalidate, socket caps,
    retention), plus a key-check value `HMAC-SHA256(CSL_SECRET_KEY, "csl-kcv|v1")` truncated to
    8 bytes.
  * A mismatch logs `error` every 60 s and shows in admin health.
* **RE-6: close sockets when the bus is down.** An instance whose listener has been down for more
  than 30 s sends `Goodbye{server_shutdown}` to its sockets, so clients move to a ready instance.
  This shortens the bound in the last row of §3.
* **RE-7: monitoring and tests.**
  * Prefer the additive, optional aggregate fields in `MonitoringStorageHealth` over a SQL check
    run from the backup container: leader present per role, maintenance last success, engine
    stats age, `pg_notification_queue_usage()`. They are aggregate health only, as ADR-0016
    requires.
  * Tests:
    * SEC-307: the `engine_stats_snapshots` row never holds counters younger than 60 s, and a
      newly elected leader writes the empty result until its ring ages;
    * the key-ring erasure on a non-leader (§6).
* **RE-8 (D18-12, D18-15):** the Agent 08 notes of D18-15, plus:
  * insert the outbox row last in the ingest transaction, after the seq-guard lock, with
    `clock_timestamp()`; and make the catch-up margin at least the ingest transaction timeout,
    or use an id watermark;
  * at most one catch-up per 5 s;
  * the NTP requirement covers the security checks of §2.

## 11. Method (scratch database)

PostgreSQL 16.15, scratch database `csl_a11_t268` and role `a11_connect_only`, both dropped
afterwards.

| Check | Result |
|---|---|
| A role with no grants (only PUBLIC `CONNECT`) runs `NOTIFY csl_cluster_v1, …`, `LISTEN csl_cluster_v1` and `pg_try_advisory_lock(x'43534C4C444D4E54')` | All succeed |
| That role holds `CSLLDMNT`, then `postgres` calls `pg_try_advisory_lock` | `f`. The holder is visible as `usename = a11_connect_only` in `pg_locks` joined with `pg_stat_activity`. |
| Re-entrancy: lock twice, unlock once | The lock is still held (count 1) |
| `pg_locks` key split for `CSLLDMNT` | `classid = 0x43534c4c`, `objid = 0x444d4e54`, `objsubid = 1` |
| `pg_notify` payload of 7,999 / 8,000 bytes | Accepted / `payload string too long` |
| Compact `rf` JSON with 150 UUIDs plus a message id | 5,915 bytes. 176 UUIDs fit under 7,000. |
| Account deletion: revoke, then delete the user (cascade) | ADR `rf` predicate: 0 rows, so nothing is closed. `family_alive`: false. |
| Fenced upsert with the `pg_locks` predicate, holder versus non-holder | 1 row versus 0 rows. The holder's value is kept. |
| `tcp_keepalives_*` and `tcp_user_timeout` context | `user`, so `SET` works without privileges. Defaults: 7200/75/9 and 0. Linux `tcp_retries2 = 15`. |

The sqlx 0.8.6 behaviour (D18-03) was read from
`sqlx-postgres-0.8.6/src/listener.rs:256-328`.

## 12. Checklist for the implementation reviews (phases 1–2)

1. `rf` is sent in-transaction, and the local close is direct (RC-2). The handler's predicate is
   the `family_alive` predicate (RC-1).
2. The listener loop treats every `Err` and every missed heartbeat as a loss. The task is
   supervised, and readiness follows the heartbeat (RC-3).
3. The leader session is a `PgConnection`, and every fenced statement has the ownership
   predicate. Demotion happens before any reconnect. A lease check runs before every action
   (RC-4).
4. The encoder emits only the enum's fields. The decoder ignores unknown `v` and `k` and counts
   them. There is a size test at 1,000 families.
5. No code path in `postgres` mode writes engine snapshots or stats over the pool. This includes
   `main.rs:225` `sink.flush()`.
6. The key-ring tick has its own ticker on every instance. The refresh counters log on their own
   ticker.
7. `single` mode: the existing suite is unchanged, the guard is started only in `serve`, and the
   new tables stay empty.

---

## Addendum (T2.70): confirmation review of the T2.69 amendment

Reviewer: Agent 11. Date: 2026-12-07. ADR text read at `4a03b7a` (amendment commit `6876125`),
together with Agent 01's T2.69 report section. Under `services/` the only change since `53922be`
is the F-77 upload reaper (`uploads.rs:515-575`, `maintenance.rs`), which is covered in A.5. No
edits to DECISIONS.md or code.

### A.0 Verdict

**Approve with required changes RE-9..RE-12.** RC-1..RC-6 are applied correctly and completely
(A.1). RE-1..RE-8 are handled as I intended, and I accept the partial decline of RE-6 (A.2). I
accept all five of Agent 01's own choices (A.3).

The amendment adds one Medium issue, and it comes from my own RC-2. In `postgres` mode every
revocation, quarantine, highlight insert and ingest batch now commits a `NOTIFY`. PostgreSQL fails
such a commit when its notification queue is full. A role that has only `CONNECT` can fill that
queue in about 4 minutes (measured, A.4). Once it is full:
* logout, role-change and account-deletion revocations fail;
* the refresh-reuse revocation (theft detection) fails, so the stolen family stays live;
* quarantines fail.

The fix is a fallback on one SQLSTATE, so the transaction never depends on the bus (RE-9). Three
smaller required changes:
* RE-10: readiness and the RE-6 `Goodbye` must not take the whole cluster out of routing.
* RE-11: the fence must also guard the `INSERT` path of an upsert (verified).
* RE-12: a handler's database error counts as a loss.

None of these changes a wire format, and each is a few lines of ADR text.

### A.1 RC-1..RC-6: applied

| RC | ADR text relied on | Verdict |
|---|---|---|
| RC-1 | Decision 2, `rf` row: "close (`Goodbye{session_revoked}`) every listed local socket whose family is **not** returned. A missing row counts as revoked: account deletion removes the families by cascade right after revoking them (`account.rs:320,380`, `init.sql:27`), and prune deletes old ones. This is the predicate of `family_alive`." Catch-up step 1: "close every local socket whose family is **missing, revoked or expired**". The tests cover it: Agent 12 test 1 ("account deletion (`DELETE /v1/me`)"), test 5(c), Agent 08 task 7 ("a family row deleted during the gap closes the socket") and task 8 ("an `rf` for a family whose row is gone closes the socket"). | Complete. |
| RC-2 | `rf` row, "Sent by": "**inside the revoking transaction, before `COMMIT`**, in `revoke_family`, `revoke_user_families` and the reuse branch". Also "after a revocation commits, the revoking instance also calls `hub.revoke_families` for its own sockets, as today". Task 8: "a rolled-back revocation sends nothing; the origin's own sockets close with its listener stopped". All three call sites already run in one transaction (`auth/mod.rs:342-351`, `:368-407`; `auth/refresh.rs:308-325`), so no restructuring is needed. | Complete as specified. It introduces the dependency fixed by **RE-9**. |
| RC-3 | "**Heartbeat.** Every 5 s each instance sends `hb` … over the main pool, and expects the echo of its own message on its listener within 10 s". "**Every error is a loss.** A missing echo, a queue overflow, `Ok(None)` and **any** `Err` …". "**Supervision.**" "The listener session sets the TCP settings of Decision 4, `tcp_user_timeout` included." "**Readiness.** … 503 when the last heartbeat echo is more than 15 s old". Tests: Agent 12 test 5(b) and Agent 08 task 6 (TCP relay). | Complete. **RE-10** narrows how overflow and readiness react, because a flood or a cluster-wide fault must not look like a local listener loss. |
| RC-4 | (a) "Two leaders of one role can overlap briefly … Engine writes are therefore fenced". (b) "one dedicated `PgConnection`, never a pool connection, and never reconnected while it holds a role. Any error or timeout on it demotes first"; the `pg_locks` predicate; "roles are released only by closing the session or by `pg_advisory_unlock_all()`"; and "the elector never retries a lock call on the same session". (c) "**Before every leader action** … less than 8 s old on the monotonic clock; otherwise it demotes". (d) "`tcp_user_timeout = 25000` … reads them back with `SHOW` and logs `warn`", and "hold only for a **direct TCP connection** … Agent 13 documents a direct session endpoint per platform". (e) Agent 12 test 4 and Agent 08 task 13: "the old leader's next fenced write writes nothing, before it demotes". A useful addition beyond my text: "A fenced snapshot or stats write that affects 0 rows demotes the leader." | Complete. **RE-11** pins the statement form. The predicate's key split is correct: `x'43534C4C'` / `x'44454E47'` are the high and low halves of `CSLLDENG` (A.4). |
| RC-5 | (a) "**The trust boundary is `CONNECT`, which is wider than read access.** Any role that may `CONNECT` can `LISTEN` … `NOTIFY`, and hold any advisory lock, without any grant". (b) "**Phase-3 prerequisite (not only a runbook item)**", Agent 13 task 3 with the before/after query. (c) `maintenance_runs (job text PK, last_success_at, instance_id)`, Agent 13 alerts (no maintenance leader for > 2 min; last success older than 3 × interval), and the squatter check with `leader_pid`. The D18-07 metadata text was rewritten: content holds no live-round information, but "*existence and timing*" does. | Complete. Two follow-ups: "the worst a connected attacker achieves" must also name queue filling (RE-9), and the "leader present" health field must not be satisfied by a squatter (RE-16). |
| RC-6 | The "**Revocation bound**" table (three rows) and "Revalidation keeps a socket on a database error … the F-45 timer bounds the rest". Decision 1: "In `postgres` mode `CSL_WS_REVALIDATE_S > 60` is also a startup error"; task 1 tests that `single` still accepts 3600. | Complete. RE-9 adds one condition to row 2. |

### A.2 RE-1..RE-8

| RE | Handling | Verdict |
|---|---|---|
| RE-1 | `u` dropped from `hl` and `cq`; owner from the row. | Agreed. |
| RE-2 | `hl` horizon 5 min, `cq` 10 min, `in` server from the row, a 10 min processed set, and the leader's per-server watermark. | Agreed. One gap: the outbox lives 10 min *plus* the prune interval (default 600 s; `0` disables prune), which is longer than the processed set. So a spoofed `in` for a 10–20 min old row re-runs `publish_inner`. The engine is safe through the watermark. See RE-15. |
| RE-3 | The `single` guard also holds `CSLLDENG`/`CSLLDMNT`, and the mode is switched at N = 1. | Agreed. Note for the failure-mode row (Info): while a `single` instance holds `CSLLDENG`, the `postgres` instances' batches reach *no* engine, because they no longer call `sink.process` and no `postgres` leader exists. So those highlights are lost until the mode is fixed. This is correctness only. |
| RE-4 | Dedicated guard `PgConnection`, `serve` only, a 60 s check in `postgres` mode, `warn` with backoff, and the probe over the main pool. | Agreed. The `postgres`-mode check as worded gives false positives between two `postgres` instances (verified, A.4); see RE-13. |
| RE-5 | `config_fp` + `key_check`. | Agreed (A.3 d). RE-17 is a guard on `config_fp` inputs. |
| RE-6 | Adopted in part. | **I accept the decline.** Verified against `realtime.rs:238-317`: with the database unreachable, a socket can only `Ping` (no database) or send `HighlightAck`, which needs the database and fails. Nothing reaches it outbound, because in `postgres` mode the hub is fed only by handlers that read the database. The F-45 timer runs locally. Catch-up step 1 runs first when the database returns. One residual: a revoked socket's `HighlightAck` that lands between the database's return and catch-up acts on its own user's highlight. That is inside the bound table and is the same class as today's revalidation window. **The adopted part's condition is too weak**: "another instance's `api_instances` row was seen within the last 30 s" is also true when that instance's listener is equally dead. RE-10 fixes this. |
| RE-7 | `cluster` health object, SEC-307 test, key-ring test. | Agreed. |
| RE-8 | `received_at`, outbox last with `clock_timestamp()`, 60 s margin, `delivered` rows in step 3, catch-up on the FIFO task and at most once per 5 s, NTP. | Agreed (margin: A.3 e). |

### A.3 Agent 01's choices beyond my text

* **(a) `s` dropped from `in`: agreed.** The row's `server_id` was already authoritative under
  RE-2, so `s` only exposed per-server timing. `o` is a global identity value, so a listener
  learns only the aggregate ingest rate.
* **(b) `cq` inside the quarantine transaction, no catch-up: agreed, subject to RE-9.**
  * In-transaction is the RC-2 reasoning applied to `verifier.rs:496-579`, which already
    commits in one transaction.
  * A lost `cq` has no security effect, because the server state is authoritative: the object
    is deleted, the key is in the quarantine list, and a re-upload is refused with 409
    `quarantined`. The desktop then marks the clip permanently failed (F-41,
    `apps/desktop/src-tauri/src/uploads.rs:1159,1489-1520`).
  * But a quarantine that cannot commit because the queue is full leaves the mismatched object
    in place. RE-9 covers that.
* **(c) Separate logged `maintenance_runs`: agreed.**
  * `api_instances` is `UNLOGGED` and is truncated by crash recovery. A logged table keeps
    `last_success_at` across a crash, so the job-age alert reads real ages and not "no data".
  * The write rate is a handful of rows per interval.
  * RE-16 defines what a missing row means.
* **(d) Two-column fingerprint, and what `key_check` is: agreed.**
  * **Input.** `key_check = HMAC-SHA256(K, "csl-kcv|v1")[0..8]`. `K` is the raw 32-byte
    `CSL_SECRET_KEY`: `config.rs:659-673` accepts only exactly 32 bytes (64 hex characters or
    base64), never a passphrase. The message is a fixed, public, domain-separated label. No
    instance id, salt or other input.
  * **No leak.** HMAC-SHA256 is a PRF. Its truncated output says only "same key or not".
  * **No help to brute force.** Each guess costs one HMAC against a 2^256 key space. The
    database already holds a stronger oracle for the same key: the SecretBox ciphertexts of
    game-server secrets. Those are XChaCha20-Poly1305 under the raw `K` (`crypto.rs:340-365`,
    `state.rs:62`), and a tag check confirms any guess. Anyone who can read `api_instances` can
    in practice read `game_servers` too, so `key_check` adds no new attack class.
  * **Not a forgery vector or oracle.** No code accepts `HMAC(K, ·)` as proof of anything. The
    only MACs an outsider sees are CSRF tokens. They are keyed with a *derived* key,
    `SHA-256("csl-csrf-key|v1" ‖ K)` (`auth/browser.rs:128-140`), over messages prefixed
    `csl-csrf|v1|`. So no request can make the server compute `key_check`, and `key_check`
    gives nothing towards a CSRF token.
  * `K` is then used both as the AEAD key and as an HMAC key. There is no known interaction.
    Deriving the check like `csrf_key` (`SHA-256("csl-kcv|v1" ‖ K)[0..8]`) would be equally good
    and more uniform; this is optional.
  * A side effect: equal `key_check` values across deployments reveal a key reused between
    environments. That is a useful signal, not a leak.
* **(e) 60 s catch-up margin: agreed.**
  * Revocation catch-up (step 1) has no time window: it checks every local socket. So the
    margin affects only feed and engine completeness, never the revocation bound.
  * Agent 01's argument holds. There is no ingest transaction timeout, and with the outbox
    insert last the margin covers insert→commit and skew.
  * One refinement: `created_at = clock_timestamp()` is the *database server's* clock, while
    `t_lost` ("the time of the last echo it received") is the instance's clock. RE-14 takes
    `t_lost` in database time.

### A.4 Scratch-database checks (PostgreSQL 16.15)

Scratch database `csl_a11_t270` and role `a11_t270_connect_only` (LOGIN, no grants), both dropped
afterwards (verified: 0 rows in `pg_database` and `pg_roles`).

| Check | Result |
|---|---|
| Key split | `x'43534C4C'::bigint::oid` = 1129532492 (`classid`). `x'44454E47'` = 1145392711 (`CSLLDENG` `objid`). `x'444D4E54'` = 1145917012 (`CSLLDMNT`). They match `pg_locks` for `pg_try_advisory_lock(x'43534C4C44454E47'::bigint)`, with `objsubid = 1`. |
| Fence, form A: `INSERT … SELECT … WHERE <pred> ON CONFLICT … DO UPDATE` | Non-holder: 0 rows for an existing key, **0 rows for a new key**. Holder: 1 and 1. The holder's value is kept. |
| Fence, form B: `INSERT … VALUES … ON CONFLICT … DO UPDATE … WHERE <pred>` | Non-holder: 0 rows for an existing key, but **1 row for a new key** (the non-holder's row was written). The predicate guards only the update path. → RE-11 |
| Singleton stats row and highlight insert (`… SELECT … WHERE <pred> ON CONFLICT DO NOTHING`) | Non-holder 0 rows, holder 1 row. |
| Re-entrancy | Lock twice, unlock once: still held (count 1). `pg_advisory_unlock_all()`: 0 held. Matches the ADR. |
| `CSLSINGL` guard as worded for `postgres` mode (take, then release) | While instance A was between take and release, instance B's `pg_try_advisory_lock` returned **`f`**, a false "single instance live". The shared variant: B `pg_try_advisory_lock_shared` → `t`, and a `single` exclusive attempt → `f`. A read-only `pg_locks` existence check → `t` while held, with no lock taken. → RE-13 |
| `NOTIFY` flood by the no-grant role (distinct payloads, one commit) | 100,000 notifications in 0.42 s; 1,000,000 in 3.27 s. That is about 3·10^5 per second from one connection. |
| Queue pinning | With one `LISTEN` session sitting inside a transaction (any role can do this), queue usage grew to 1.49 % after 1.1 M notifications. `pg_notify/` held about 110 MB per 1 M notifications. Extrapolated: the 8 GB queue is full after about 74 M notifications, **about 4 min** from one connection. Without a pinning session the usage stayed at 0. → RE-9 |

The commit-time failure is documented PostgreSQL behaviour (NOTIFY reference: "If this queue
becomes full, transactions calling NOTIFY will fail at commit"; SQLSTATE `54000`, "too many
notifications in the NOTIFY queue"; warnings naming the blocking PID from half full on). I did not
fill 8 GB here.

### A.5 New findings

| ID | Severity | Finding | Change |
|---|---|---|---|
| D18-16 | **Medium** | **Revocation, quarantine, highlights and ingest now fail when the notification queue is full.** RC-2, Agent 01's `cq` choice and the existing `hl`/`in` design put a `NOTIFY` in each fact's transaction, and PostgreSQL aborts those commits once the queue is full. The queue fills when any listening session stops advancing: a session `LISTEN`ing inside a long transaction, or a frozen listener. A `CONNECT`-only role can do both, pinning and flooding, and fills it in about 4 min (A.4). While it is full: <br>• `revoke_family` (logout), `revoke_user_families` (role change, account deletion) and the refresh **reuse** branch fail. Revocation fails open: the family stays live, and the theft-detection revocation does not happen. <br>• Quarantine fails, so the mismatched object stays. <br>• Ingest fails (the plugin retries). <br>• The engine leader's highlight commit fails. Under "any error … demotes" the leader churns through demote, restore and re-elect. <br>• `hb` fails everywhere. <br>Before RC-2 a full queue lost only the hint. Also, `pg_notify/` takes about 8 GB of disk at the limit, so on a smaller database volume the disk fills first. Single mode is unaffected (no `NOTIFY`). | **RE-9** (required) |
| D18-17 | Low | **Readiness and the RE-6 `Goodbye` can take the whole cluster out of routing.** <br>(a) A queue overflow "counts as a loss" and the listener reconnects. A 100 k-notification burst (0.4 s, any `CONNECT` role) overflows the 4,096-entry queue on every instance at once. If the `hb` echo waits in, or is dropped from, that queue, every instance's echo goes stale and every `/health/ready` answers 503. Fly's check (`fly.toml.example:42-47`) then withdraws every machine. The Security considerations' "worst a connected attacker achieves is extra reads and repeated messages …" does not hold. <br>(b) Non-malicious shared causes do the same: the session endpoint failing while the pooled main URL works (RC-4(d) steers the session URL to a different, direct endpoint), main-pool saturation delaying the `hb` send (it goes over the main pool), or a full queue (D18-16). In each case HTTP serving (auth, uploads, ingest) still works, yet the whole API becomes unready. <br>(c) The RE-6 `Goodbye` condition ("another instance's row seen within 30 s") holds in a cluster-wide bus fault, so every instance closes every socket into a cluster with no ready instance. That is the reconnect storm the partial decline meant to avoid. | **RE-10** (required) |
| D18-18 | Low | **The fence predicate does not guard an upsert's insert path.** The ADR gives the predicate as a `WHERE` fragment. Written as `INSERT … VALUES … ON CONFLICT DO UPDATE … WHERE <pred>`, a stale leader still inserts rows for new keys: a snapshot for a server the leader has not yet saved, or the singleton stats row before it exists (verified, A.4). Agent 08 task 13's non-holder test with an existing key would pass anyway. | **RE-11** (required) |
| D18-19 | Low | **A handler's database error drops the notification.** If the `rf` handler's query fails (pool timeout, a transient error), nothing marks a loss, so no catch-up runs. The socket then waits for revalidation, which also fails open on a database error (`realtime.rs:313`). The bound still holds (row 2 says "as long as the instance can query the database"), but the "≤ about 15 s" claim relies on detection. The same applies to `hl` (highlight lost on that instance) and `in`. | **RE-12** (required) |
| D18-20 | Info | **`postgres`-mode `CSLSINGL` check false positive** (verified, A.4): two `postgres` instances checking at once log the "single instance live" `error`. | RE-13 |
| D18-21 | Info | **Clock domains.** `t_lost` uses the instance clock, while outbox `created_at` uses the database clock. `highlights.created_at` and `clips.quarantined_at` are `bigint` milliseconds written from the instance clock (`init.sql:267`, migration `20261209100001`). So the ADR's `created_at > now() − 5 min` and `quarantined_at > now() − 10 min` are written for `timestamptz` and must be computed in ms (`$now_ms − 300000`). The lease check's monotonic clock may not advance across a VM pause (Linux `CLOCK_MONOTONIC`). That is acceptable only because the fence, not the lease, is the safety mechanism, as the ADR now says. | RE-14 (part), implementation note |
| D18-22 | Info | **Maintenance table omits the F-77 upload reaper** (merged after the ADR; `uploads.rs:515-575`, default 3,600 s). I checked it for concurrent runs: each row is claimed `FOR UPDATE SKIP LOCKED`, and the row lock is held across the provider abort until commit, so it is **safe**. It belongs to the maintenance leader with a `last_success_at` row. Agent 08 task 15's "the three jobs" becomes four. | Text edit (with RE-16) |
| D18-23 | Info | **`hb` over NOTIFY.** N/5 messages per second, an instance id and a counter. A listener learns the instance count and restarts, nothing else. Its cost is in the budget. Its only risk is the readiness coupling of D18-17. | none |

### A.6 Required changes (conditions of approval; Agent 01 applies them)

**RE-9 (D18-16): a full notification queue never aborts the fact.**
* Decision 2, "Atomicity and ordering": add "A notification never decides whether its fact
  commits. If a commit fails with SQLSTATE `54000` (notification queue full), the sender re-runs
  the same transaction once without notifications, logs `error` and counts it. This applies to
  revocation (`rf`, all three call sites including the reuse branch), quarantine (`cq`),
  highlight insert (`hl`) and ingest (`in`). The re-run happens on the same connection. For the
  engine leader this is not a leader-session error and does not demote. The revoking instance
  still closes its own sockets directly; other instances fall back to revalidation."
* Revocation bound table, row 2: add "or the notification queue is full" to the condition.
* Failure modes, "Listener stalls" row: add "or any session (any role that can `CONNECT`) that
  `LISTEN`s inside a long transaction. A `CONNECT`-only role can fill the queue in minutes
  (review A.4)." Handling:
  * Agent 13 alerts at queue usage > 1 % (not 10 %) and on any growth for 5 min.
  * Runbook: PostgreSQL's log names the blocking PID from half full; terminate it.
  * Size the database volume for the 8 GB `pg_notify/` worst case, or alert on disk.
* Security considerations, "the worst a connected attacker achieves": add "filling the
  notification queue (Decision 2 makes this non-fatal for the facts; the bus is down until the
  pinning session is terminated)".
* Tests (Agent 08 task 8/9/10/13, Agent 12):
  * Simulate the full queue with a test-only deferred constraint trigger that raises
    SQLSTATE `54000` at commit.
  * Assert that the revocation, the reuse revocation, the quarantine, the highlight and the batch
    are committed, and that the engine leader keeps its role.

**RE-10 (D18-17): readiness and the listener-outage `Goodbye` react only to a fault local to the
instance.**
* Receive loop:
  * An `hb` is recorded at decode time in the receive loop, before any queue, so a flood cannot
    delay or drop the echo.
  * A queue overflow sets `t_lost` and schedules catch-up, but is **not** a reconnect and not a
    readiness event; the connection has just proved alive.
  * Reconnect only on a missing echo, `Ok(None)` or `Err`.
* `api_instances` gets `echo_at`, written with the 15 s upsert.
* Readiness: 503 only when (i) this instance's own `hb` send succeeded and no echo came within
  15 s, and (ii) another live instance's `echo_at` is less than 30 s old. Otherwise stay 200 and
  log `error` ("cluster bus degraded"; HTTP serving is unaffected and revocation falls back to
  revalidation). Return to 200 only after the post-reconnect catch-up has finished.
* RE-6 `Goodbye{server_shutdown}`: use the same condition (ii) instead of "row seen within 30 s".
* Tests (Agent 12):
  * A 100,000-notification spoofed burst from a separate connection leaves both instances ready
    and their listeners connected.
  * With every listener blocked (the relay stops for all), readiness stays 200 and no
    `Goodbye{server_shutdown}` is sent.
  * With only B blocked, B turns 503 and its sockets get `Goodbye` after 30 s.

**RE-11 (D18-18): one statement form for fenced writes.** Decision 4, Fencing: "Fenced upserts
are written `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT … DO UPDATE …` (batches:
`SELECT … FROM unnest(…) WHERE <predicate>`), never with the predicate only on `DO UPDATE …
WHERE`, which leaves the insert path unfenced (review A.4)." Agent 08 task 13: the non-holder test
uses both an existing key and a new key, for snapshots and the stats row.

**RE-12 (D18-19): a handler's database error is a loss.** Decision 2, "Every error is a loss":
add "A handler whose database read or write fails does not drop its message: it sets `t_lost`
(to the message's receive time) and schedules catch-up, which retries when the database answers.
For `rf` this is required." Agent 08 task 8 test: an `rf` handled while the pool is failing
closes the socket by catch-up once the pool recovers, before the next revalidation.

### A.7 Recommended changes (not conditions)

* **RE-13 (D18-20):** in `postgres` mode, check `CSLSINGL` without taking it. Use
  `EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND classid = x'43534C53'::bigint::oid
  AND objid = x'494E474C'::bigint::oid AND objsubid = 1 AND granted)`, or take it with
  `pg_try_advisory_lock_shared`. Both verified.
* **RE-14 (D18-17 b, D18-21):**
  * Send `hb` on the leader session (it already runs a 5 s statement; `SELECT pg_notify(…),
    clock_timestamp()` can replace `SELECT 1`). Then main-pool saturation is never a listener
    loss, and the probe's different-connection rule still holds.
  * Keep `t_lost` in database time: the `clock_timestamp()` of the last echoed `hb`.
  * Compute the `bigint` ms horizons as ms.
* **RE-15 (A.2 RE-2):** outside catch-up the `in` handler ignores outbox rows with `created_at`
  older than 10 min. That is the same horizon pattern as `hl`/`cq`, and it holds whatever the
  prune interval is.
* **RE-16 (RC-5, D18-22):**
  * "Maintenance/engine leader present" in the `cluster` health object means a live
    `api_instances` row lists the role **and** its `leader_pid` holds the lock in `pg_locks`. A
    lock held by a squatter does not count.
  * A job with no `maintenance_runs` row counts as stale once a leader has held the role for
    3 × its interval.
  * Disabled jobs (interval `0`) are reported as disabled, not as healthy.
  * Add the F-77 reaper to the Decision 5 table.
* **RE-17 (A.3 d):** `config_fp` never covers a secret value. An unsalted SHA-256 over a
  low-entropy secret, such as a database password, would be a dictionary oracle. Secrets are
  checked only through a keyed check like `key_check`. A unit test pins the list of fingerprinted
  settings.

### A.8 Implementation-review checklist additions (to §12)

8. Every `NOTIFY`-carrying transaction has the `54000` re-run without notifications. The engine
   leader does not demote on it (RE-9).
9. `hb` is handled in the receive loop. Overflow does not reconnect. Readiness and the RE-6
   `Goodbye` use `echo_at` of other instances (RE-10).
10. Every fenced upsert is `INSERT … SELECT … WHERE <pred> ON CONFLICT …` (RE-11).
11. Handler database errors set `t_lost` (RE-12).

## Addendum B (T2.73): re-check of the T2.72 amendment

Reviewer: Agent 11. Date: 2026-12-07. ADR text read at `2c5f9bd` (amendment commit `60c75db`),
together with Agent 01's T2.72 report section. Code consulted:
* the engine's dedupe, frontier and tick (`crates/csl-highlights/src/engine.rs:404-488`,
  `config.rs:114-176`);
* the replay in `services/api/src/highlights.rs:286-345`;
* the refresh verdict in `services/api/src/auth/refresh.rs:206-330,434-530`.

No edits to DECISIONS.md or code.

### B.0 Verdict

**Approve with required changes RE-18..RE-20.** RE-9..RE-12 are applied correctly (B.1).
RE-13..RE-17 are applied as recommended (B.3).

Of Agent 01's extra choices, I accept four as they stand: the failed-`hb`-send catch-up, the
`t_lost` advance, the engine replay on every catch-up and the ppm unit. I also accept
`maintenance_since` (B.2). The two-statement heartbeat is right about `54000`. But it puts a
durable commit with a 3 s demote-on-timeout on the leader session, and that needs RE-19.

The three required changes are all Low and each is a few lines of ADR text:
* **RE-18.** The new "≤ about 15 s under a full queue" bound has a gap at the moment the queue
  drains. Agent 12 test 11, as written, cannot pass: its trigger never fails an `hb`.
* **RE-19.** The `hb` `NOTIFY` is a durable commit. A WAL or standby stall of more than 3 s would
  demote every leader in the cluster at once.
* **RE-20.** With a full queue, the startup probe fails, so no instance can start or restart.

None of these changes a wire format. RE-18 adds one optional field to the internal `hb` payload.

### B.1 RE-9..RE-12: applied

| RE | ADR text relied on | Verdict |
|---|---|---|
| RE-9 | Decision 2, "A notification never decides whether its fact commits (RE-9)": on `54000` the sender "re-runs the same transaction once, on the same connection, without notifications, logs `error` and counts it". It "applies to every `NOTIFY`-carrying transaction: revocation (`rf`, all three call sites, including the refresh-reuse branch), quarantine (`cq`), the highlight insert (`hl`) and ingest (`in`)". It adds: "For the engine leader a `54000` on the highlight transaction is not a leader-session error and does not demote". The Fencing section repeats this ("not a fencing failure … the leader keeps its role"). Also applied: bound row 2 "or the notification queue is full"; the "Listener stalls" failure row with the 1 % and growth alerts, the runbook PID step and the 8 GB volume; Security considerations "filling the notification queue"; tests in Agent 08 tasks 4, 8, 9, 10, 13 and Agent 12 test 11, with the deferred-trigger simulation described once. | Complete. I verified the simulation (B.4). One gap in the new bound claim and in test 11: RE-18. |
| RE-10 | `hb` "Handled **inline in the receive loop**, at decode time and before any queue". Overflow "is not a reconnect and not a readiness event". "These three are the only reasons to reconnect." `echo_at` in `api_instances`. Readiness conditions 1 and 2; "Otherwise it stays 200 and logs `error` ("cluster bus degraded")"; hysteresis; "If condition 2 cannot be evaluated … it counts as false". The RE-6 `Goodbye` uses condition 2. Agent 12 test 12 has the three cases. | Complete. Condition 1 also requires the instance's own `hb` send to have succeeded. So an instance whose only fault is its leader-session path stays ready and polls by catch-up every 5 s. That keeps the revocation bound, so I accept it. |
| RE-11 | Decision 4, "**Statement form (RE-11)**": `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT …`, batches over `unnest`, "Never put the predicate only on `DO UPDATE … WHERE`". Task 13 tests "an **existing key and … a new key** (the stats row before it first exists)". | Complete. Re-verified with the ADR's exact predicate, an `unnest` batch and the singleton row (B.4). |
| RE-12 | "A handler whose database read or write fails does not drop its message: it sets `t_lost` and schedules catch-up, which retries when the database answers. For `rf` this is required". A failure-mode row. Task 8 test: "an `rf` handled while the pool is failing closes the socket by catch-up once the pool recovers, before the next revalidation". | Applied. My wording "(to the message's receive time)" became the general `t_lost` rule. For `rf` the two are equivalent, because step 1 has no window. For `hl` and `in` the outcome depends on how a pending loss keeps its `t_lost`; RE-21 (recommended) pins that. |

### B.2 Agent 01's choices beyond my text

**(a) Two heartbeat statements on the leader session: agreed for `54000`, but RE-19 is
needed.**
* Splitting `SELECT clock_timestamp()` (the lease) from `SELECT pg_notify(…)` (the bus) is
  right. A combined statement would demote every leader when the queue fills.
* But the rule "an error or a timeout of either statement → demote" (Decision 4, Heartbeat) still
  covers the `pg_notify`. A `NOTIFY` assigns a transaction id and writes a commit record. I
  measured 40 bytes of WAL for an autocommit `SELECT pg_notify(…)` and 0 for
  `SELECT clock_timestamp()` (B.4).
* With `synchronous_commit = on`, the statement therefore waits for the local WAL flush. With
  synchronous standbys, which are common in HA managed PostgreSQL, it also waits for the
  standby.
* So a flush or standby stall of more than 3 s times out every instance's `hb` at the same
  moment:
  * every engine and maintenance leader demotes and drops its engines unflushed;
  * every non-leader closes and reopens its session.
* That turns a cluster-wide fault into cluster-wide churn, the coupling RE-10 removed for
  readiness. Before T2.72 the leader session ran only `SELECT 1`, which writes no WAL.
* An attacker cannot practically force this through the notify commit lock. Measured lock holds
  were 0.27–0.41 s for 2–10 M notifications per transaction. The worst `hb` wait under 12
  concurrent 2 M floods was 0.34 s (B.4). → RE-19.

**(b) A failed `hb` send runs catch-up without changing readiness: agreed, with RE-18.** This is
what makes bound row 2 hold under a full queue, and readiness is unaffected, as RE-10 requires.

Database load at N = 3 while every `hb` send fails. This is an estimate, except where marked
"measured". Assumptions:
* 16 servers × 1 batch/s, the budget;
* about 20 events/s per server ("tens of events per second", `config.rs:121`);
* 8v8, so 256 players, about 300 sockets, about 100 per instance; stress case 3,000 sockets.

| Per instance, every 5 s | Statements | Rows | Note |
|---|---|---|---|
| Lease `SELECT clock_timestamp()` | 1 | 0 | Same as when healthy. |
| `hb` `pg_notify` failing with `54000` | 1 | 0 | Takes the notify lock briefly. The error comes before the commit record. |
| Step 1 (families) | 1 | ~100 PK probes (stress 1,000) | Under 1 ms (stress: a few ms). |
| Step 2 (outbox) | 1 | ~1,040 rows (65 s × 16/s), ~80 of them new | The new rows cost what the lost `in`s would have cost. The extra is re-reading ~960 processed rows. No `created_at` index is specified, so this is a sequential scan of 10–20 min of rows (9,600–19,200). |
| Step 3 (highlights) | 1 | Measured: 40 ms and 4,869 buffers on 1.2 M rows (300 users × 4,000) with today's indexes. 0.5 ms and 300 buffers with a partial index (B.4). | The planner scans `highlights_player_idx` on its second column. 300 users × 4,000 is about 90 days of retention for active players. |
| Step 4 (engine leader only) | 16 (one per server) | ~40,000 events (125 s × 320/s) | All of them are rejected as duplicate or late (d). |

Cluster total:
* About 12 statements plus 16 replay queries per 5 s, about 6 statements/s. Ingest alone runs
  about 16 transactions/s of at least 5 statements each, so the polling adds under 10 % of
  statements.
* Row reads:
  * step 2: about 600 rows/s;
  * step 3: about 2,900 buffers/s (23 MB/s) at that table size, growing with retention;
  * step 4: about 8,000 rows/s, 25 times the event insert rate.

Verdict: acceptable for N ≤ 3. RE-22 and RE-23 (recommended) remove the two large terms. A full
queue also doubles every fact transaction, because the first attempt is rolled back after all
its writes. RE-24 (optional) avoids that.

**(c) `t_lost` advanced to the start of the last completed catch-up: agreed. It cannot skip a
revocation.**
* Step 1 has no time window. It reads the current state of every local socket's family.
* A revocation committed after step 1's snapshot reaches the instance in one of two ways: live,
  if the bus works, or through the next catch-up, which the next failed `hb` send schedules.
* The one exception is the moment the queue drains, when no further send fails. That is a
  scheduling gap, not a `t_lost` gap (RE-18).

For the windowed steps 2 and 3, the advance is safe under three conditions:
1. The recorded start `S_k` is read in database time before step 1 and before any windowed read.
2. `t_lost` advances only after every step of run k has succeeded.
3. A fact committed during run k satisfies `created_at ≥ S_k − (insert→commit gap)`. With the
   outbox insert last, the 60 s margin covers that gap, so the fact falls into run k+1's window
   `[S_k − 60 s, …)`.

Conditions 1 and 2 go on the checklist (B.8). A related gap is pending losses: a handler error
during a long database outage while echoes keep arriving. RE-21 (recommended) covers it.

**(d) Engine replay on every catch-up: idempotent, confirmed, but it recovers little.**
* **Idempotent.** A replayed event is rejected in one of two ways (`engine.rs:424-441`):
  * it is still in the per-server dedupe ring. The ring holds 4,096 ids, which covers the 2 s
    reorder window below 2,048 events/s per server;
  * it is at or behind the frontier, and is rejected as `Late` whether or not the ring still
    holds it.

  A re-detection would produce the same deterministic id. The fenced insert is
  `ON CONFLICT DO NOTHING`, and `hl` is sent only on an insert, so there is no second row and no
  second `HighlightDetected`. Replay uses the stored `received_at`, as `restore` does.
* **It cannot pass the frontier.** When a server is idle, `tick` moves the frontier to the wall
  clock minus 7 s: reorder 2 s plus grace 5 s (`engine.rs:473-487`, `config.rs:169,175`).
  Every newer live event moves it too.
  * Catch-up runs every 5 s and the plugin flushes every 2 s. So most events missed in a total
    bus outage are already 7 s old when they are replayed, and are dropped as `Late`.
  * After a single lost `in` (overflow, handler error), the next live batch has already moved
    the frontier past the lost events.
  * So replay recovers only events that are still ahead of the frontier. That loses highlights:
    a correctness issue, not a security one.
* **It inflates the counters.**
  * Every replay counts `received` again.
  * An event rejected for its clock never enters the ring, so `ignored_clock` and
    `ignored_stale` count it again on every replay: up to 25 times during an outage.
  * These counters feed the SEC-307 stats and `infra/deploy/poll-admin-alerts.sh:171-226`. The
    stale ratio stays roughly the same, and a correct server raises no new page, but the
    absolute values mislead. → RE-22 (recommended).

**(e) Queue usage in parts per million: agreed.**
* 1 ppm of the 8 GB queue is about 8.6 KB, roughly one SLRU page. That is the right resolution
  for a growth alert, and an integer keeps `Eq`.
* The value is above 0 only while some session lags. At page resolution it reveals at most the
  cluster's aggregate notification count since the lag began.
* It is served only to monitoring-credential holders, within their rate limit (ADR-0016). No
  ADR-0012a concern.

**(f) `maintenance_since` (RE-16): agreed.**
* It is a column of the `UNLOGGED` `api_instances` row. After crash recovery truncates that
  table, the leader writes the value again from memory with its next upsert.
* A squatter has no row, so the no-maintenance-leader alert covers it.

### B.3 RE-13..RE-17

| RE | Verdict |
|---|---|
| RE-13 | Applied. Constants are right: `CSLSINGL` = `0x4353_4C53_494E_474C` gives `classid` `x'43534C53'` and `objid` `x'494E474C'`. Read-only on the leader session. Tests in task 11 and test 10. |
| RE-14 | Applied (plus RE-19). `t_lost` is in database time, taken from the lease timestamp read before the `NOTIFY`, which is conservative. The `bigint` ms horizons are `$now_ms − 300000` / `− 600000`. Step 3 uses `max(t_lost_ms − 60000, $now_ms − 300000)`. The monotonic-clock note is present. |
| RE-15 | Applied: outside catch-up an `in` row older than 10 min is ignored. Tested in task 10 and test 6. |
| RE-16 | Applied. "Leader present" requires the row's `leader_pid` to hold the lock. A job without a row ages from `maintenance_since`. Disabled jobs are reported. The F-77 reaper is in Decision 5 and in task 15. |
| RE-17 | Applied, with a unit test that pins the list of fingerprinted settings (task 16). |

### B.4 Scratch-database checks (PostgreSQL 16.15)

Scratch database `csl_a11_t273`, dropped afterwards (verified: 0 rows in `pg_database`).

| Check | Result |
|---|---|
| WAL written by the heartbeat statements | Autocommit `SELECT pg_notify(…)`: **40 bytes**, a commit record, so a durable commit. `SELECT clock_timestamp()`: 0 bytes. → RE-19 |
| `hb` as `BEGIN; SET LOCAL synchronous_commit = off; SET LOCAL lock_timeout = '1s'; SELECT pg_notify(…); COMMIT` | Delivered to a listener on another session. |
| Notify commit lock | Committing one transaction with 2 M notifications: 272 ms. With 10 M: 409 ms, after 10.3 s to queue them, using 826 MB of backend memory. 12 concurrent 2 M sessions (4 cores) against a timed `hb` loop: worst `hb` 336 ms. An attacker cannot practically hold the lock for 3 s. |
| Test-only deferred `54000` trigger | `COMMIT` fails with "too many notifications in the NOTIFY queue". The listener received nothing from that transaction. The fact is rolled back (`revoked = false`). The re-run on the same connection without the notification commits (`revoked = true`). |
| RE-11 with the ADR's exact predicate | An `unnest` batch (key 1 existing, key 2 new) and the singleton stats row (`CHECK (id = 1)`), run before and after the row existed. Non-holder: 0 and 0, both times. Holder: 2 and 1. The final rows are the holder's. |
| Step 3 plan | 300 users × 4,000 highlights, 2 % `detected`, 65 s window, 170 local users. With today's indexes (partial `user_id`; `player_steam_id, created_at`) the planner scans `hl_player_idx` on `created_at`: 40 ms, 4,869 buffers read. With `(created_at) WHERE status IN ('detected','delivered')`: 0.48 ms, 300 buffers. |

### B.5 New findings

| ID | Severity | Finding | Change |
|---|---|---|---|
| D18-24 | Low | **The full-queue bound has a gap when the queue drains, and test 11 cannot pass as written.** An instance learns of an un-notified fact only through its own failed `hb` sends. Suppose a revocation's first attempt fails with `54000` after instance B's last catch-up started, and the queue drains before B's next `hb`. That send succeeds, so B runs no further catch-up. The socket waits for revalidation: within row 2's "in any case ≤ 60 s", but not its "≤ about 15 s". `hl` and `in` facts in that window are never delivered on B. Agent 12 test 11 arms the deferred trigger only "in transactions that carry a notification". The `hb` is a single autocommit statement that writes no row, so a constraint trigger can never fire on it. B's sends therefore succeed, B never catches up, and the assertion "closes by catch-up within 15 s" fails. | **RE-18** (required) |
| D18-25 | Low | **A WAL or standby stall of more than 3 s demotes every leader at once.** The `hb` `NOTIFY` is a durable commit (B.4) on the leader session, under "an error or a timeout of either statement → demote". Two further problems: <br>• The Leader-session bullet ("Any error or timeout on it demotes first") omits the two `54000` exceptions stated elsewhere, so the text contradicts itself. <br>• A client-side timeout during a commit leaves the connection unusable. So the exception must be bounded on the server, not only declared in the text. | **RE-19** (required) |
| D18-26 | Low | **With a full queue no instance can start.** The startup probe is a `NOTIFY` over the main pool. Its commit fails with `54000`, and the ADR says startup "fails … if it does not arrive within 5 s". During a pinned-queue incident every restart, crash recovery or deploy then fails, so "non-fatal for the facts" becomes a capacity outage. | **RE-20** (required) |
| D18-27 | Info | **How a pending loss keeps its `t_lost` is not pinned.** If `t_lost` is implemented as one variable that every echo advances, a problem arises when a handler fails during a database outage of more than 60 s while the bus stays healthy. Later echoes move `t_lost` past the lost message, and the retry's window misses the `hl` or `in` row. `rf` is unaffected, because step 1 has no window. The text's "merged … with the earliest `t_lost`" suggests the correct reading. | RE-21 |
| D18-28 | Info | **Engine replay is idempotent but recovers only events ahead of the frontier, and it inflates `EngineStats`** (B.2 d). | RE-22 |
| D18-29 | Info | **Catch-up has no matching indexes.** Step 3 scans an index covering the whole retention period (measured, B.4). Step 2 has no `created_at` index and re-reads processed rows in full. | RE-23 |
| D18-30 | Info | **A full queue doubles every fact transaction.** The first attempt does all its writes (events, WAL) before the commit fails. | RE-24 (optional) |

### B.6 Required changes (conditions of approval; Agent 01 applies them)

**RE-18 (D18-24): un-notified facts are announced on `hb`.**
* Decision 2, in the RE-9 block, add: "After a `54000` re-run commits, the instance sets a flag.
  Its `hb` carries the flag as `c: 1` until an `hb` with the flag has been sent successfully.
  Every instance that decodes an `hb` with `c`, its own included, schedules catch-up (the 5 s
  limit applies). Without this, a fact that commits without its notification just before the
  queue drains is found only by revalidation (`rf`) or not at all (`hl`, `in`), because
  instances whose own `hb` sends succeed run no catch-up."
* `hb` row: fields `i`, `n` and an optional `c`. The task 4 payload test allows `c`.
* Security considerations: a spoofed `hb` with `c` is equivalent to a spoofed overflow, at most
  one catch-up per 5 s per instance.
* Agent 12 test 11 runs in two variants:
  * (a) The trigger is armed only on A's fact transactions. B's socket closes by catch-up within
    15 s, through A's flagged `hb`.
  * (b) The trigger is also armed on every `hb` transaction, which becomes possible once RE-19
    makes the `hb` an explicit transaction. The socket closes through B's failed sends.
* With this change, bound row 2 can stay as written.
* Acceptable alternative: state in row 2 that a revocation committed as the queue drains can wait
  for revalidation (≤ 60 s), and arm the trigger on `hb` in test 11. I prefer the flag, because
  it also covers `hl` and `in`, and RE-24 builds on it.

**RE-19 (D18-25): only the lease statement decides leadership.**
* Decision 4, Heartbeat: "The `hb` is sent in its own short transaction on the leader session:
  `BEGIN; SET LOCAL synchronous_commit = off; SET LOCAL lock_timeout = '1s';
  SELECT pg_notify(…); COMMIT`. Any SQL error of that transaction is a failed `hb` send
  (`54000`, `55P03`, or any other error that leaves the session usable): no demotion and no
  close, and catch-up is scheduled. Only a connection failure, or the client-side 3 s timeout,
  demotes. With these settings that timeout fires only when the session itself is stuck." This
  replaces the current `54000`-only exception.
* Why `synchronous_commit = off`: the `hb` needs no durability. The commit then waits neither for
  the WAL flush nor for standbys, and the notification is still delivered after the commit
  (B.4).
* Leader-session bullet: after "Any error or timeout on it demotes first", add "(except a failed
  `hb` send and a `54000` at the commit of a highlight transaction; Heartbeat, Decision 2)".
* Agent 08 task 12 tests:
  * a `55P03` and a `54000` in the `hb` transaction keep the roles and the session;
  * `SHOW synchronous_commit` inside the `hb` transaction reads `off`.

**RE-20 (D18-26): a full queue does not stop startup.**
* Decision 1, probe: "A `54000` on the probe is not a probe failure. The instance logs `error`
  ('notification queue full; startup probe skipped') and starts. It then repeats the probe in
  the background every 60 s until it passes, logging `error` on each failure. A probe that is
  sent but does not arrive still fails startup."
* Agent 08 task 5 test: with the trigger armed on the probe, startup succeeds and logs the error;
  the background probe passes once the trigger is disarmed.
* Agent 13 task 2, runbook: during a full-queue incident, new instances start without the
  probe.

### B.7 Recommended changes (not conditions)

* **RE-21 (D18-27):** add to the catch-up text:
  * "A loss captures the current `t_lost` when it is detected. Merged losses keep the earliest
    captured value. A failed catch-up keeps that value for its retry, and an echo never moves a
    captured value."
  * "Each run reads its start time `S` in database time before step 1. `t_lost` advances to `S`
    only after every step has succeeded."
* **RE-22 (D18-28):** the engine leader feeds gap-free from the outbox, per server.
  * On an `in` for server S with id X, load S's rows with `watermark_S < id ≤ X`, ordered by id.
    One server's ids are in commit order, and every lower id of S has committed or rolled back
    by the time X commits (Decision 2).
  * In catch-up, load every row of S above `watermark_S`.
  * A lost `in` is then fed, in order, with the server's next batch, about 1–2 s later and well
    before the 7 s frontier. While `hb` sends fail, the leader polls this feed every 1 s (one
    indexed query).
  * Keep the `telemetry_events` replay for the restore on acquisition only.
  * Neither replay nor restore counts into `EngineStats`, or they count into separate fields.
  * Needs `realtime_outbox (server_id, id)`.
* **RE-23 (D18-29):**
  * Agent 08's migration adds `highlights (created_at) WHERE status IN
    ('detected','delivered')` for step 3 (measured 40 ms → 0.5 ms) and
    `realtime_outbox (created_at)` for step 2.
  * Step 2 first selects only the ids in the window, drops the processed ones, and loads only the
    new rows.
* **RE-24 (D18-30, optional; needs RE-18):** after a `54000`, the instance commits its fact
  transactions without notifications until its next successful `hb` send, and the `c` flag
  announces them. This halves ingest work and WAL while the queue is full.

### B.8 Implementation-review checklist additions (to §12 and A.8)

12. The `hb` is its own transaction with `synchronous_commit = off` and `lock_timeout`. Only
    lease-statement errors, a connection failure or the client timeout demote (RE-19).
13. The `c` flag is set after a `54000` re-run and cleared only by a successful flagged send. It
    is decoded inline (RE-18).
14. The catch-up start is read before step 1, and `t_lost` advances only after all steps
    succeed. A loss keeps its captured `t_lost` across failed runs (RE-21).
15. The `54000` re-run re-executes the whole transaction from `BEGIN`, not a replay of recorded
    statements.
    * This includes the refresh verdict (`evaluate_replay`, `auth/refresh.rs:434-530`). After
      the rollback it reaches `Reuse` again: the database state is unchanged, the key ring is
      only read (`refresh_keys.get`) and only loses keys, and time only moves forward.
    * In-memory side effects (counters, `hub.revoke_families`) run once, after the final commit,
      as they do today.
16. A `54000` on the startup probe does not fail startup (RE-20).

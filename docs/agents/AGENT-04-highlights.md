# Agent 04 — Intelligent Highlight Detection

## 2026-12-06 — T1.04 `csl-highlights` engine

### Tasks completed
- The match state machine is done. It tracks rosters, alive, downed and disconnected state per round, the round and match lifecycle, kill credit for downs, finishes and revives, and per-player streaks.
- All detectors are done: Kill, MultiKill, KillStreak, Clutch, TeamWipe, RoundWin, MatchWin, Headshot and LongShot. LongShot thresholds depend on the weapon.
- The 0–100 scoring model is done, with diminishing composition, format scaling, clutch odds, time compression and round/match importance. Rounding is stable. Every tunable lives in `ScoringConfig`.
- Windows are dynamic:
  - pre-roll grows with the length of the action;
  - the clip length is capped;
  - a player's moments merge into one clip;
  - the debounce is deadline-based and runs on `tick(now)`;
  - provisional updates and retractions are sent for the UI.
- False-positive controls:
  - `verified` is required;
  - duplicate `event_id`s are dropped;
  - a 2 s reorder buffer is keyed on `(occurred_at, seq, event_id)`;
  - clock sanity checks run on each event;
  - events outside a match or round are rejected, as are events for unknown players and stale events;
  - teamkills, suicides and environmental deaths are never credited.
- API: `HighlightEngine::{new, ingest, ingest_batch, tick, snapshot, from_snapshot, bind_match_id, stats, pending_count, frontier}`. Output goes per player as `EngineOutput::{Provisional, Finalized, Retracted, Ignored}`. Each `DetectedHighlight` wraps a `csl_contracts::highlight::Highlight` plus a local `ScoreBreakdown`. Snapshots serialize with serde and carry a version.
- Sim and evaluation harness (behind feature `sim`):
  - a match generator for 1v1, 2v2, 5v5 and 8v8 that writes ground-truth labels;
  - a network-noise model with duplicates, jitter, batching and latency;
  - noise events: teamkills, suicides, disconnects, outsiders and warmup;
  - a reference oracle, precision/recall per kind, and invariant checks;
  - 23 scripted scenarios and proptest invariants;
  - a throughput benchmark.

### Files
All new, under `crates/csl-highlights/`:
- `Cargo.toml`: feature `sim`. Dev-deps are `proptest` (std only) and the crate itself with `sim`.
- `src/lib.rs`, `src/config.rs`, `src/engine.rs`, `src/matchstate.rs`, `src/pending.rs`, `src/score.rs`, `src/title.rs`, `src/id.rs`, `src/output.rs`.
- `src/sim/{mod.rs, generator.rs, eval.rs}`.
- `tests/{scenarios.rs, properties.rs, evaluation.rs, throughput.rs}`, `tests/properties.proptest-regressions`.
- Root `Cargo.lock` changed, but only to add proptest and its dependencies. Root `Cargo.toml` is untouched.

### Decisions

**Kill credit (Rust wounded state).**
- A `PlayerDowned` by an enemy gives the downer a provisional moment.
- The kill is credited to the downer if the victim then dies without being revived. That covers bleed-out, a teammate's finish, a teamkill of the downed player and an enemy's finish.
- `PlayerRevived` retracts the provisional moment.
- If an enemy kills a player who was not downed, the killer gets the credit.
- `FinisherCredit::Both` also gives the finisher a non-decisive kill, which earns no headshot, long-shot or wipe share.
- At `RoundEnded`:
  - downs of players on the losing team become credited deaths;
  - downs on the winning team, or in a draw, are retracted.
- Teamkills, suicides and environmental deaths (no attacker) never credit anyone, but they still count as deaths for the round state.

**Streaks.**
- A streak resets on the player's own death, whatever the cause, and at match end.
- It persists across rounds. Rust rounds are short, so a run across rounds is the thing worth clipping.
- Milestones are at 3, 5, 8 and 12 kills.
- The streak is a tag: it never extends a window.

**Disconnects.**
- A disconnect counts as an elimination for clutch and wipe math, and is never credited.
- A reconnect restores the player and cancels any clutch on their team.

**Clutch.**
- A clutch starts when the player is the only member of their team still standing (alive, not downed, connected) while 2 or more opponents stand.
- Opponents are counted as the maximum seen during the situation.
- It succeeds when every opposing team is eliminated, or when the player's team wins the round.
- It is cancelled if the player is downed, dies or disconnects, or if a teammate is revived or reconnects.
- 1v1, FFA and teams with a roster under 2 never yield clutches.

**Team wipe.**
- A wipe happens when every participant of a team is dead or disconnected, or when the server sends `TeamEliminated`.
- It is credited to each enemy player whose latest elimination of that team falls within 30 s of the wipe.
- Each player's share is the fraction of the team's deaths they caused.
- Minimum team size is 2.
- The tag attaches to the player's open highlight. Moments are held open until the team is wiped or 30 s have passed.

**Round and match.**
- If the plugin never sends `RoundStarted`, an implicit round is used.
- RoundWin is a tag on a winner's highlight from the same round. With the default config it is never a standalone clip.
- MatchWin attaches to a highlight from the final round. Otherwise it is emitted on its own, scoring 16, which is above `emit_min_score`.
- A new `MatchStarted` on the same server abandons the active match. Earlier matches are force-finalized, with the new start as the ceiling.

**Windows.**
- `window = [first − pre_roll, last + post_roll]`.
- `pre_roll = clamp(8 s + 0.25·(last − first), 8 s, 15 s)`, and `post_roll = 4 s`.
- A new moment merges into the player's open highlight when its window starts at most 2 s after the open window ends.
- Clips are capped at 90 s. An action span longer than 78 s splits at a ceiling point.
- Per-player floors at the server level guarantee that a player's windows never overlap, even across matches.

**Finalization.**
- A highlight's deadline is `last + max(multikill window 10 s, post + pre_base + gap = 14 s)`.
- The deadline is infinite while a down is still provisional or a clutch is active.
- It is capped at `window.start + replay_budget (100 s)`, so the desktop buffer still holds the clip when it is told to save.
- Events are processed up to a frontier: `max(watermark − 2 s, now + clock_offset_est − 2 s − 5 s grace)`. The grace keeps a quiet server from stalling finalization.
- Downs left unresolved when the budget forces finalization are kept as orphans. A later death within the budget creates a new highlight.

**Scrims.** `ScrimPolicy::Ignore` is the default. `FreeForAll` handles only events that carry no match key.

**Ids.** Ids are UUIDv7 values derived deterministically from an FNV-1a 128-bit hash of (server, match, player, first event).

### Scoring formula
Components for one highlight:

| Component | Points p |
|---|---|
| Kill (1 elimination in a cluster) | 22 |
| MultiKill n (n ≥ 2, per round cluster) | `T[n] · (1 + 0.20·(1 − mean_gap/10 s))`, where `T = [40, 55, 68, 78]` for n = 2..5 and adds 3 for each kill past 5 |
| KillStreak (highest milestone reached) | 15 / 26 / 38 / 48 for 3 / 5 / 8 / 12 |
| Clutch 1vk | `25 + 20·log2(k)` (1v2 = 45, 1v3 = 56.7, 1v4 = 65) |
| TeamWipe size s, share σ | `(30 + 22·log2(s/2)) · (0.25 + 0.75·σ)` (2v2 = 30, 5v5 = 59.1, 8v8 = 74 at σ = 1) |
| Headshot (h headshot kills) | `min(8 + 2·(h−1), 14)` |
| LongShot at distance d, threshold t | `10 + 15·clamp(d/t − 1, 0, 1)` |
| RoundWin / MatchWin | 6 / 16 |

How the components combine:
1. Each component is capped at 95.
2. Components are sorted by points, highest first. Ties go by fixed kind rank.
3. They are combined with diminishing returns: `S = 100·(1 − Π_i (1 − 0.85^i · p_i/100))`. The value stays below 100, and the strongest component dominates.
4. Importance lifts the result: `100·(1 − (1 − S/100)^f)`, where f is 1.10 for the final round, 1.15 for match point and 1.30 for the deciding round. Match point needs `rounds_to_win` or the format default. The final and deciding round are known at `MatchEnded`.
5. The math runs in f64. The result is clamped to [0, 100] and rounded to 0.1.
6. Highlights scoring under 15 are not emitted.

Worked examples (unit-tested):
- Triple kill with a 2 s mean gap, plus a headshot and a round win, scores 67.7.
- Triple kill with a 4 s gap inside a 1v3 clutch scores 80.1.

Rationale:
- 10 s multikill window: Rust fights run at about 2–8 s between kills because of recoil, healing and reload. Ten seconds keeps a trade-and-follow-up sequence while splitting separate engagements.
- log2 terms: clutch odds and format scaling both grow without bound in theory, so log2 keeps them bounded.
- Share weighting: a solo ace outranks a shared wipe.

### Tunable defaults (`EngineConfig`, every field `#[serde(default)]`)

**ingest**

| Setting | Default |
|---|---|
| reorder_window_ms | 2000 |
| dedupe_capacity | 4096 per server (FIFO) |
| accept_unverified | false |
| scrim_policy | Ignore |
| max_future_skew_ms | 300000 |
| max_event_age_ms | 600000 |
| clock_grace_ms | 5000 |
| emit_provisional | true |

**detection**

| Setting | Default |
|---|---|
| multikill_window_ms | 10000 |
| streak_thresholds | [3, 5, 8, 12] |
| min_clutch_opponents | 2 |
| team_wipe_window_ms | 30000 |
| min_team_wipe_size | 2 |
| finisher_credit | Downer |
| longshot_default_m | 150 |
| standalone_round_win | false |
| standalone_match_win | true |
| rounds_to_win | None (format default 5/4/3) |

`longshot_rules` match on weapon prefix, case-insensitively, and the first rule that matches wins:

| Weapon prefix | Threshold |
|---|---|
| rifle.bolt / rifle.l96 | 250 m |
| rifle.m39 | 160 m |
| rifle.semiauto | 140 m |
| rifle.* / lmg.* / hmlmg | 120 m |
| smg.* | 70 m |
| pistol.* | 60 m |
| bow.* | 60 m |
| crossbow | 70 m |
| shotgun.* | 35 m |

**windows**

| Setting | Default |
|---|---|
| pre_roll_base_ms | 8000 |
| pre_roll_growth | 0.25 |
| pre_roll_max_ms | 15000 |
| post_roll_ms | 4000 |
| merge_gap_ms | 2000 |
| max_clip_ms | 90000 |
| replay_budget_ms | 100000 |

**scoring:** as in the formula above. The field names are `kill_points`, `multikill_points`, `multikill_extra_per_kill`, `compression_bonus`, `streak_points`, `clutch_base`, `clutch_per_doubling`, `wipe_base`, `wipe_per_doubling`, `wipe_min_share_weight`, `headshot_points`, `headshot_extra_points`, `headshot_cap`, `longshot_base`, `longshot_bonus`, `round_win_points`, `match_win_points`, `component_cap` (95), `composition_decay` (0.85), `importance_final_round`, `importance_match_point`, `importance_deciding_round` and `emit_min_score` (15). `EngineConfig::validate()` rejects any config that is inconsistent.

### Tests
```
cargo fmt --check: clean
cargo clippy -p csl-highlights --all-targets -- -D warnings: clean
unit        test result: ok. 16 passed; 0 failed
evaluation  test result: ok. 3 passed; 0 failed   (release 0.77 s; ~3,800 matches)
properties  test result: ok. 6 passed; 0 failed   (64 cases each; adversarial case stress-run at 30k cases once)
scenarios   test result: ok. 23 passed; 0 failed
throughput  1 ignored (benchmark)
```
The scenarios cover:
- a 1v4 clutch with a quad kill and a wipe;
- an 8v8 ace, which must come out as one top clip;
- an 8v8 wipe outscoring a 2v2 wipe;
- trade kills;
- revive, then a second down;
- the finisher-credit policy, and a teamkill of a downed enemy;
- teamkills, suicides and environmental deaths;
- a disconnect creating a clutch, and a clutch failing or cancelled;
- 1v1 (no clutch, streaks carry across rounds);
- the deciding round, with `rounds_to_win` known;
- a triple kill debounced into one clip;
- duplicate, out-of-order, late, unverified and clock-implausible events;
- events outside a match, unknown players, and scrim mode;
- long fights split into bounded adjacent clips;
- `TeamEliminated` with downed players;
- downs on the winning side retracted at round end;
- match id binding and a standalone MatchWin;
- a new match superseding the old one.

Snapshot round-trips and weapon-aware long-shot thresholds are covered by the property tests and the unit tests.

### Evaluation
Method:
- Seeded synthetic matches go through the default noise model: 5 % duplicates, 700 ms jitter, 1 s batching, 150 ms latency, 2 % teamkills, 1.5 % suicides, 1.5 % disconnects, 1 % outsider events and 3 warmup kills.
- The engine is driven with `tick` every 500 ms.
- Results are compared with the oracle labels, matched by player, kind and peak inside the window.
- Every case had 0 invariant violations: score range, non-empty window, peak inside the window, no teamkill credit and no overlap per player.

Default config, 2000 matches (500 per format), 116k deliveries:

| kind | labels | precision | recall |
|---|---:|---:|---:|
| kill | 34752 | 0.9995 | 0.9990 |
| multi_kill | 4498 | 0.9995 | 0.9951 |
| kill_streak | 6555 | 1.0000 | 0.9973 |
| clutch | 588 | 1.0000 | 1.0000 |
| team_wipe | 11122 | 1.0000 | 0.9998 |
| headshot | 10596 | 1.0000 | 0.9989 |
| long_shot | 2619 | 1.0000 | 0.9996 |
| match_win | 8000 | 1.0000 | 1.0000 |
| round_win (emit-all config, 600 matches) | 10752 | 1.0000 | 1.0000 |

- The worst cell is 8v8 multi_kill: recall 0.9917, precision 0.9990.
- 1v1 produced no clutch and no wipe detections, as required.
- The `FinisherCredit::Both` variant also passes its thresholds.
- Remaining misses come from three places: the 100 s replay-budget cap cutting long held fights, cap splits breaking a kill cluster, and credits that arrive after the deadline.
- These numbers measure robustness against a reference oracle on synthetic data, not agreement with human judgment.

### Throughput (please copy into BENCHMARKS.md, which I may not edit)
Method:
- `cargo test -p csl-highlights --release --test throughput -- --ignored --nocapture`
- 2000 matches per format are spread over 64 concurrent servers and merged into a single stream ordered by receive time. The stream includes duplicates and is out of order.
- Each event goes through `ingest`, with a `tick` every 500 ms of receive time.
- Timing is wall clock on a single thread. The machine is a shared 4 vCPU Linux worktree host, so the numbers carry about ±15 % noise.
- The benchmark asserts that no events are rejected as late or on clock checks.

| format | events | events/s | events/s (no provisional) |
|---|---:|---:|---:|
| 1v1 | 80,175 | 543k | 925k |
| 2v2 | 86,291 | 442k | 515k |
| 5v5 | 118,611 | 300k | 373k |
| 8v8 | 177,597 | 206k | 291k |

A whole 8v8 match is about 85 events, so one core covers far more than the expected load.

### Outstanding issues and limitations
- The 120 s desktop replay buffer is tight. In the worst case a clip is finalized 100 s after its start, plus a 2 s reorder delay, a 5 s grace and the network delay. A buffer of about 150 s is recommended. The other option is to lower `replay_budget_ms`, at the cost of clip quality on long fights.
- Clock behaviour:
  - If the server clock jumps backward by more than the 2 s reorder window, the events that follow are rejected as Late. This is counted in `stats.ignored_late`.
  - The plugin must flush batches more often than every 5 s (`clock_grace_ms`), or events can arrive behind the tick frontier.
- Scrim FFA mode cannot detect teamkills because there are no rosters. Floors are also not shared between a scrim session and a match on the same server.
- Wipe credit only counts eliminations within 30 s of the wipe.
- Kills outside a round are ignored in round-based matches. Warmup kills before the first `RoundStarted` are only excluded if the plugin sends `RoundStarted`.
- Precision and recall come from a synthetic oracle. Thresholds should be re-checked against real recorded telemetry once Agent 05's plugin produces it.

### Dependencies on other agents
- **Agent 05 (server plugin):**
  - `seq` must increase monotonically per server.
  - Batches must be flushed in under 5 s.
  - Emit `RoundStarted`, `RoundEnded{winner}`, `TeamEliminated` and `MatchEnded{winner}`.
  - Emit `PlayerDowned` and `PlayerRevived`, and report bleed-out deaths with the original downer as the attacker where possible. The engine also handles a missing attacker.
  - Send `distance_m` and `weapon` shortnames.
- **Agent 08 (backend):**
  - Call `tick(now)` every 250–1000 ms.
  - Pass `IngestMeta{verified, received_at_ms}` after the HMAC check.
  - Call `bind_match_id` when the CSL match id is known.
  - Persist `snapshot()` regularly and restore it with `from_snapshot`.
  - Route `DetectedHighlight` by `highlight.player`, and handle `Retracted`.
- **Agent 07 (desktop):**
  - The replay buffer should be at least 150 s (see above).
  - Save a clip only once `window.end` has passed on the local clock, correcting for clock offset.
  - Provisional highlights are for the UI only.

### Contract change requests
None. The score breakdown and server and match routing use local types (`DetectedHighlight`, `ScoreBreakdown`) that wrap `csl_contracts::highlight::Highlight`.

### Next steps
- Calibrate the score weights and thresholds against real telemetry, and on user feedback (clips kept or deleted).
- Decide on the replay-buffer size with Agent 07.
- Add a fuzz target (`cargo fuzz`) on the ingest path.
- Optionally move `DetectedHighlight`'s breakdown into contracts if the UI needs it.

## 2026-12-07 — T2.18 P-H5 state pruning, `restore_with_config`

Commits: 9435b76 (fixture), c2f30d7 (P-H5), a1d20db (restore API), plus this report. All in `crates/csl-highlights`. ADR-0014 still holds: highlights are server-authored. The golden, evaluation, scenario and property tests pass without changes.

### Tasks completed
- **P-H5: when a match counts as ended.** A match ends in any of three cases:
  1. `MatchEnded` arrives.
  2. A new `MatchStarted` on the same server supersedes it. It is closed without a winner (as before).
  3. *New:* it gets no event for `IngestConfig::match_idle_timeout_ms` of frontier time. The default is 6 h. It is closed without a winner and counted in `EngineStats::expired_matches`.

  An ended match is dropped once its last highlight is final (as before). Before this change, a match without `MatchEnded` that no new `MatchStarted` superseded was kept for ever. Validation requires the timeout to be larger than `replay_budget_ms`, so every highlight is already final when a match expires, and expiry emits nothing.
- **Dedupe ring (the real H5 cause).** After a match, the per-server ring stayed full at 4096 ids, about 160 KB of JSON per server. It is now dropped once the server holds no match, no scrim and no buffered event. At that point every id is at or behind the frontier.
  - What is dropped: a repeat of such an event is still rejected, but as `Late` instead of `Duplicate`, or as `ClockOutOfRange` if it is also older than `max_event_age_ms`.
  - Idempotency is unchanged: a repeat never reaches match state. A test replays a whole match soon after and 3 h after it; nothing is processed or finalized twice. In production, csl-api already dedupes in SQL before the engine, so only the restore replay sends repeats.
- **Free-for-all scrims** used to grow without bound: 2.8 MB after 5000 kills by distinct players. Now:
  - An idle scrim session expires in the same way as a match.
  - While active, it compacts. Players whose state cannot affect a future highlight are dropped, controlled by `IngestConfig::scrim_compact_players` (default 64, amortised doubling).
  - A player unseen for the idle timeout leaves the session and loses any streak or unresolved down. This is the only change to detection, and it applies only to players idle for more than 6 h.
  - Orphaned down credits older than the replay budget are pruned. Confirming one only ever counted `late_credits`, so pruning has no visible effect.
- **Kept on purpose:** a small record per server (frontier, clock-offset estimate, up to 1024 `MatchId` bindings). The frontier is what rejects replays of events already processed, so it must not be forgotten.
- **New API:**
  - `HighlightEngine::state_counts() -> EngineStateCounts` reports servers, matches, ended_matches, scrims, players, pending, buffered, dedupe_ids, bound_match_ids and floors.
  - `EngineStats::expired_matches`.
  - New config fields `match_idle_timeout_ms` and `scrim_compact_players`.
  - Crate docs have new sections "State lifetime (P-H5)" and "Snapshots".
- **Restore with a caller-supplied config.** `HighlightEngine::restore_with_config(snapshot, config)` and `EngineSnapshot::config()`.
  - `from_snapshot(s)` now equals `restore_with_config(s, s.config().clone())`.
  - The config is validated. A smaller `dedupe_capacity` trims the ring to its newest ids.
  - Snapshots stay backward compatible: `SNAPSHOT_VERSION` is still 1, and every new field has a serde default (`last_event_at`, `seen_at`, `compact_at`, the config fields and the stats counter).
  - A pre-change fixture is pinned at `tests/fixtures/snapshot_v1_2026-12-07.json`. It was written by d427dda and is restored by the new code.

### API for Agent 08 (replaces `override_max_event_age` in `services/api/src/highlights.rs`)
```rust
let snap: EngineSnapshot = serde_json::from_value(row_snapshot_json)?;
// Option A — keep the stored config, environment wins for one field (today's semantics):
let mut cfg = snap.config().clone();
cfg.ingest.max_event_age_ms = self.cfg.ingest.max_event_age_ms;
let engine = HighlightEngine::restore_with_config(snap, cfg)?;
// Option B — the deployment's whole config wins (tuning changes apply after a restart):
let engine = HighlightEngine::restore_with_config(snap, self.cfg.clone())?;
```
Option B is recommended. With A, a snapshot keeps the defaults it was taken with, so this release's new `match_idle_timeout_ms` / `scrim_compact_players` defaults reach old snapshots only through serde defaults, and later default changes never would. Either way, window, detection and scoring changes also apply to highlights that were open at snapshot time; see the rustdoc on `restore_with_config`. Errors are unchanged: `SnapshotError::{Version, Config}`.

### Files
- Created:
  - `crates/csl-highlights/tests/snapshot_compat.rs` (6 tests + an ignored fixture writer)
  - `crates/csl-highlights/tests/fixtures/snapshot_v1_2026-12-07.json`
  - `crates/csl-highlights/tests/state_bounds.rs` (7 tests + 2 ignored measurements)
- Modified: `crates/csl-highlights/src/{config,engine,lib,matchstate,output}.rs`.

### Tests
```
cargo fmt --all --check                                   : clean
cargo clippy --workspace --all-targets -- -D warnings     : clean (Finished, 0 warnings)
cargo test -p csl-highlights                              : lib 16, evaluation 3, properties 6, scenarios 24,
                                                            snapshot_compat 6 (+1 ignored), state_bounds 7 (+2 ignored),
                                                            throughput 0 (+1 ignored), doc 1 — 0 failed
cargo test --workspace (PG 16 csl_test, CSL_REQUIRE_S3 unset): 582 passed, 0 failed, 11 ignored
cargo test -p csl-highlights --release --test throughput -- --ignored : ok (asserts 0 late/clock/unverified)
```
Key tests:
- `old_snapshot_restores_and_continues_identically`: the pre-change snapshot, continued on the new engine, finalizes exactly the 13 highlights the old engine finalized.
- `scrim_compaction_never_changes_detection`: across 12 seeded scrims, outputs and stats are identical with compaction at every frontier advance and with compaction off.
- Mutation checks, temporary and reverted, against that equivalence test: dropping streak-1 players, not keeping downers, clearing clip floors, and an over-eager idle rule each make it fail. Removing the orphan-owner rule does not, because that rule is redundant with the downer rule.
- `state_of_ended_matches_is_dropped_across_many_matches`: 4 servers × 30 back-to-back 8v8 matches. Peak and final counts are bounded; at the end only the 4 server records remain.

### Measurements (for Agent 10 / BENCHMARKS.md, closes H5)
Host: 4 vCPU Linux dev container under load (load average 5–8 during the runs). Release builds.

1. `tools/perf` `highlights_bench mem 8v8 <rounds>`. Method unchanged: 1000 concurrent matches, fresh process per case, 60 % fed, then finished plus `tick(far future)`.

| rounds to win | 3 | 13 | 50 |
|---|---|---|---|
| JSON snapshot after match end, before (BENCHMARKS §4) | 3.5 KiB | 15.9 KiB | 63.0 KiB |
| JSON snapshot after match end, after | **0.2 KiB** | **0.2 KiB** | **0.2 KiB** |
| RSS per live match, after (before: 16.4 / 27.2 / 63.9) | 17.1 KiB | 27.9 KiB | 64.7 KiB |
| JSON mid-match, after (before: 7.2 / 14.8 / 43.2) | 7.2 KiB | 14.8 KiB | 43.2 KiB |

   The per-match "after" figure is the engine-wide snapshot divided by 1000 servers: one server record plus the shared config and counters. Live state is unchanged within noise.

2. `cargo test -p csl-highlights --release --test state_bounds -- --ignored --nocapture`. Method: 20 synthetic 8v8 matches back to back on one server, 60 s apart, tick every 500 ms; snapshot JSON size 30 s after each match ends.

| rounds to win | before: first / max / last | after: first / max / last | peak dedupe ids while live (after) |
|---|---|---|---|
| 3 | 6,109 / 63,868 / 63,868 B | 2,875 / 2,992 / 2,992 B | 98 |
| 13 | 21,362 / 162,663 / 162,596 B | 2,918 / 3,000 / 2,933 B | 524 |
| 50 | 60,411 / 162,678 / 162,678 B | 2,889 / 3,015 / 3,015 B | 1,838 |

   Two further cases from the same run:
   - **Unended 8v8 match, then 24 h of silence:** before, the match was kept (1 match, 5,442 B); after, it expires at 6 h (0 matches, 2,597 B).
   - **FFA scrim, 5000 kills by distinct players over about 21 h:** before, 2,845,358 B and growing linearly; after, 638,262 B, with players peaking at 2,878 (1,980 at the end). This is bounded by the players active within the idle timeout. At the end, about 160 KB of that is the dedupe ring of the still-active scrim.

3. Ingest throughput (`tests/throughput.rs`, events/s on one thread, 8v8): before 212,988 and 200,312; after 246,540, 177,685, 195,635 and 213,918. There is no measurable change at this noise level. The pruning work runs at frontier advances and is O(1) unless something is pruned.

### Outstanding issues
- Duplicate classification after the reset: a repeat that arrives after an idle server dropped its ring is counted as `ignored_late` (or as `ignored_stale` if older than `max_event_age_ms`), not as `ignored_duplicate`. csl-api warns on `ignored_stale` growth. That can only happen for repeats more than 10 min old, which csl-api's SQL dedupe already removes before the engine. On restore replay, the stored `received_at` keeps them out of the stale range.
- A scrim player idle for more than 6 h who returns loses their streak. This is documented and is the only change to detection.
- `bind_match_id` bindings for matches the engine never sees start (for example a stale `MatchStarted`) are still capped at 1024 per server, not expired.
- The per-server record is kept for ever, about 200 B JSON per server. csl-api's per-server engines stay as they are.
- Clip-floor pruning inside a scrim cannot be observed in tests unless it is far too eager (clearing all floors is caught). The horizon is replay budget + pre-roll + clip, which is wider than the server-level rule.

### Dependencies on other agents
- **Agent 08:**
  - Switch `EngineSink::restore` from `override_max_event_age` (JSON patch) to `HighlightEngine::restore_with_config`, as shown above, and delete the patch helper. Option B is recommended.
  - Optionally export `EngineStats::expired_matches` and `HighlightEngine::state_counts()` via `GET /v1/admin/stats/telemetry`, and alert on `expired_matches` growth (plugins stopping mid-match).
- **Agent 01:** if Agent 08 exports them, add additive fields to `csl_contracts::api::TelemetryEngineStats` (`expired_matches`; optionally state counts).
- **Agent 10:** copy the measurement tables above into BENCHMARKS.md §4 and close H5 / P-H5.
- **Agent 13:** optional env knobs for `match_idle_timeout_ms` if ops want them (the defaults are fine).

### Recommended next steps
- Agent 08 adopts `restore_with_config` (Option B). After that, `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` becomes an ordinary config field.
- Expose `state_counts` as metrics, so engine memory per server shows up in production dashboards.

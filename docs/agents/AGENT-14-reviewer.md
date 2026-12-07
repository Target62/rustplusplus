# AGENT-14 — Independent Code Review

## 2026-12-06 — T3.3 pre-pilot code review

### Tasks completed

- Merged `claude/csl-capture-multi-agent-9c4sq9`. This started at `5d781cf`, was re-merged at `cedd244` after the lead's T2.9 update, and finally fast-forwarded on 2026-12-07 to `8b3d55c` (T2.11 uploader reasons/`Retry-After`, security round 2).
- Read `docs/reviews/security-2026-12-round2.md` after forming my findings. I cross-referenced the overlaps instead of duplicating them: m-18 = SEC-201, m-24 = SEC-013, m-23 relates to SEC-021, and the CI security jobs are covered by SEC-203. I corrected my ADR-0012 server-side statement to point at SEC-202.
- Reviewed the T2.11 diff (`crates/csl-uploader/src/{error,backend,worker,config}.rs`) and added m-25: the `reason` vocabulary is a wire contract that lives outside `csl-contracts`.
- Reviewed the full scope:
  - all crates;
  - `services/api`, including T2.9: `verifier.rs`, the hub/realtime/auth revocation changes, migration `20261209100001`, and the additive contract fields;
  - `apps/desktop` (web and `src-tauri`) and `apps/admin`;
  - the Oxide plugin;
  - `tools/qa`, `tests/`, `.github/workflows` and `infra/`.
- Read the code first. Checked the agent-report claims against it afterwards (review section 6).
- Ran a systematic convention audit with counts: unwrap/expect/panic, unsafe/SAFETY, anyhow in libraries, cfg(windows) gating, and the fake-data gates.
- Ran cargo-machete, a duplicate-dependency survey and the bundle-size measurement.
- Wrote `docs/reviews/code-review-2026-12.md`:
  - 0 Blocker, 4 Major, 25 Minor and 7 Nit findings, each with file:line, impact, fix and owner (2 Minor findings are cross-references to round-2 SEC ids);
  - an architecture/ADR consistency section;
  - an overall assessment;
  - recommendation: **conditional GO** for a single-instance pilot. The conditions are M-1 and M-2 fixed, M-3 and M-4 fixed or accepted, and round 2's SEC-201 and SEC-202 fixed.

### Files created/modified

- `docs/reviews/code-review-2026-12.md` (new).
- `docs/agents/AGENT-14-reviewer.md` (new).
- No product code was modified.

### Tests performed and results

Environment: PG16, moto S3 emulator on :5141 (`CSL_S3_TEST_ENDPOINT` set).

| Command | Result |
|---|---|
| `cargo fmt --all --check` (at `8b3d55c`) | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` (at `8b3d55c`) | exit 0 |
| `cargo test --workspace` (at `8b3d55c`) | `514 passed, 0 failed, 9 ignored` (54 test binaries). At `cedd244`: 502 / 0 / 8. The extra ignored test is `sec2_206`, which reproduces SEC-206. |
| `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets` (at `8b3d55c`) | exit 0 |
| apps/desktop (at `cedd244`; no `apps/` source changes since) | typecheck OK, lint OK; `Test Files 14 passed (14)`, `Tests 142 passed (142)`; build OK; `check-prod-bundle: OK: no dev fixture data` |
| apps/admin (at `cedd244`) | typecheck OK, lint OK; `Test Files 15 passed (15)`, `Tests 181 passed (181)`; build OK; `check-no-fixtures: dist/ is clean (9 markers checked)` |
| apps/desktop/src-tauri | fmt OK, clippy clean (exit 0), tests **50 passed, 0 failed** (48 lib + 2 integration). Re-run at `8b3d55c` with the same result. Uses a placeholder sidecar binary, deleted afterwards. |
| `cargo machete` | unused `tower` (`services/api`). `uuid` in the desktop crate is used only by fixtures. |

### Outstanding issues

The Major findings, which need fixing or the lead's acceptance:

| # | Finding | Owner |
|---|---|---|
| M-1 | Upload create holds the global capacity advisory lock and a pooled connection across `create_multipart` (R2 network call). | 08 |
| M-2 | CI runs the workspace tests before the emulator starts. The API S3 tests (including T2.9 hashing) and the server e2e suite skip in CI. | 13, 08/12 |
| M-3 | The desktop `RoundGate` ignores `match_id`, so a missed `MatchEnded` opens the gate during live rounds of the next match (ADR-0012). | 07 |
| M-4 | The admin contract fixtures are a stale copy (8 T2.9 fixtures missing), and the admin UI does not show `sha256_verification`/`quarantined_at`. | 09 |

- I could not judge the Windows-only runtime behaviour (WGC/MF/WASAPI) beyond compiling it. It depends on the hardware matrix.

### Dependencies on other agents

The fixes are listed per owner in the review:

- **08**: M-1, m-1 to m-12, m-23, m-24.
- **13**: M-2, m-14.
- **07**: M-3, m-16, m-17, m-18.
- **09**: M-4.
- **12**: m-15, n-5.
- **02** and **03**: m-19 to m-22.
- **05**/**06**: m-11, m-13, m-25 (uploader side).
- **01**: string mappers into contracts; the SEC-201 mix-source field; `ApiError.reason` as a shared type (m-25).
- **10**: ingest and audio measurements.
- **Lead**: the stale TASKS.md checkboxes (F-03a, F-04a, F-06a, F-08a, F-08b, F-09a, F-13a); acceptance decisions on M-3/M-4.

### Recommended next steps

1. Fix M-1 and M-2 (about a day each), then re-run the S3 and e2e suites in CI.
2. Decide on M-3/M-4 (fix or accept in writing).
3. Before or early in the pilot, add a migration with the missing foreign-key indexes (m-7) and supervision and alerting for the verifier (m-4).
4. After the pilot, a cleanup sprint on the API duplication (m-11 to m-13).

## 2026-12-07 — T2.77 independent code review of T2.55 to T2.76

### Tasks completed
- I reviewed the merged diffs of T2.55, T2.58, T2.59/T2.60, T2.63, T2.64, T2.65, T2.66, T2.67,
  T2.75 and T2.76, plus F-80 (`5b2c30b`) and the env.example reaper variables (`3e7a476`). Range
  `f459466..43905a4`. I read the code, not the agent summaries.
- Report: `docs/reviews/review-2026-12-07-t255-t276.md`. 0 Critical, 0 High, 1 Medium, 4 Low,
  7 Nit.

### Files created/modified
- Created `docs/reviews/review-2026-12-07-t255-t276.md`.
- Appended this section to `docs/agents/AGENT-14-reviewer.md`.
- No code changed.

### Tests performed + results
- `cargo test -p csl-api --test t255_refresh_window --test f77_upload_reaper`:
  `test result: ok. 7 passed` (f77) and `test result: ok. 31 passed` (t255).
- `cargo test -p csl-clock -p csl-capture -p csl-audio`: `ok. 63 passed; 1 ignored` (csl-audio),
  `ok. 77 passed; 2 ignored` (csl-capture), integration binaries 1 + 1 + 5 + 5 passed.
  `arena_alloc` and `latency_no_alloc` exit 0.
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -p csl-clock`:
  `Finished`, exit 0.
- `apps/admin` `vitest run src/components/__tests__/clipParts.test.tsx`:
  `Tests 7 passed (7)`.

### Outstanding issues
- **T77-01 (Medium):** the admin thumbnail refetch guard is keyed by URL. Every presign yields
  a new URL, because `X-Amz-Date` changes each second. A thumbnail that keeps failing therefore
  keeps re-invalidating the queue and collection queries. Examples: an undecodable JPEG that
  passes the sniff, a missing object, a blocked host.
- **T77-02 (Low):** the upload reaper can mark aborted an upload that `complete` has already
  assembled at the provider. `NoSuchUpload` counts as success, and `complete` holds no row lock.
- **T77-03 (Low):** reaper failures count toward the batch, so the oldest persistent failures
  starve the rest. Each attempt holds a transaction across a provider call of up to 60 s in the
  shared maintenance loop.
- **T77-04 (Low):** the key-ring tick shares that loop, so the documented "held at most 2G +
  one tick" bound does not hold while a long job runs. This affects memory residency only; the
  key is never usable past 2G.
- **T77-05 (Low):** the "measured 1.06–1.09×" replay overhead predates PacketArena. The bench
  does not use the arena, and the arena's own bound is up to 12.5 %.
- **Nits T77-06 to T77-12:** listed in the review.
- I did not judge Windows runtime behaviour (WASAPI, MF, WER, NSIS) beyond compiling it.
- An untracked `services/api/build.rs` appeared in the shared worktree during my run. Another
  agent created it (its comment says T2.78), and I did not commit it.

### Dependencies on other agents
- 09: T77-01, T77-12.
- 08: T77-02, T77-03, and `CSL_RL_DEVICE_POLL_IP_PER_MIN` (T77-09).
- 08b: T77-04.
- 02/10: T77-05 re-measurement; 02: T77-06, T77-07.
- 07: T77-05 constant and copy, T77-11.
- 03: T77-08.
- 13: T77-09, T77-10.

### Recommended next steps
1. Fix T77-01 before staff use the queue on a slow link. It is small: a per-clip cooldown and
   coalesced invalidation.
2. Add the reaper `HEAD` check (T77-02) and persistent failure ordering (T77-03). Move the
   key-ring tick to its own task (T77-04).
3. Re-run `capture_bench ring` through `PacketArena`, then update the desktop overhead constant
   (T77-05).

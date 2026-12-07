# Agent Team — responsibilities, ownership, model allocation

The Lead Orchestrator owns integration into `claude/csl-capture-multi-agent-9c4sq9` (the
project's main development branch), the shared docs (PROGRESS/TASKS/TESTING/CHANGELOG), and
final approval of milestones. Agents work in isolated git worktrees and hand back commits.

| # | Agent | Owned paths | Model tier |
|---|---|---|---|
| 01 | Systems Architecture | `crates/csl-contracts`, ARCHITECTURE.md, DECISIONS.md, API.md | High (opus) |
| 02 | Recording Engine | `crates/csl-capture`, `crates/csl-clock` (shared QPC clock, T2.75) | High (opus) |
| 03 | Audio Engineering | `crates/csl-audio`; co-owner of `crates/csl-clock` | High (opus) |
| 04 | Highlight Detection | `crates/csl-highlights` | High (opus) |
| 05 | CSL Integration | `crates/csl-telemetry`, `plugins/`, `docs/csl-integration-spec.md` | Balanced (sonnet) |
| 06 | Cloud & R2 | `crates/csl-storage`, `crates/csl-uploader`, `infra/terraform` | Balanced (sonnet) |
| 07 | Desktop UI/UX | `apps/desktop` | High (opus) — escalated, see note |
| 08 | Backend & Database | `services/api`, `crates/csl-localdb` | Balanced (sonnet) |
| 09 | Admin Dashboard | `apps/admin` | Balanced (sonnet) |
| 10 | Performance | `tools/perf`, `docs/perf`, BENCHMARKS.md | High for analysis / balanced for harness |
| 11 | Security & Anti-Cheat | SECURITY.md inputs, audit reports | High (opus) |
| 12 | QA & Testing | `tools/qa`, `tests/` (cross-crate), TESTING.md inputs | Balanced (sonnet) |
| 13 | DevOps & Distribution | `.github/`, `infra/deploy`, installer/updater config | Balanced (sonnet) |
| 14 | Independent Code Review | review reports in `docs/reviews/` (no code ownership) | High (opus) |

Lightweight tier (haiku) is used for documentation consolidation, formatting and log triage.

Escalation note (07): the product requirement that the UI must feel like a polished commercial
gaming application, not a generic dashboard, made design quality the critical risk; the lead
escalated UI design/implementation to the high tier. Routine UI follow-ups use balanced.

## Role briefs (summarised; full briefs are in the task prompts recorded in TASKS.md)

* **02 Recording** — WGC capture, D3D11 GPU conversion, MF hardware encoders (NVENC/AMF/QSV),
  60–240 fps pacing, encoded replay ring buffer, MP4 muxer, `csl-recorder` process + IPC,
  device-removed recovery, minimal in-game impact.
* **03 Audio** — WASAPI process loopback (game, Discord), mic, separate tracks + mix,
  QPC-based sync, drift correction, device hot-plug, AAC encoding.
* **04 Highlights** — match state machine, multi-kill/streak/clutch/team-wipe/round-win
  detection, scoring, dynamic windows, overlap merging, false-positive controls.
* **05 CSL Integration** — signed telemetry protocol, Oxide/Carbon plugin, CSL directory
  adapters, integration spec for CSL, match/player identification.
* **06 Cloud** — R2 multipart orchestration & presigning, desktop resumable uploader,
  bandwidth limiting, dedupe, lifecycle/cost policy as Terraform.
* **07 Desktop UI** — original CSL brand, dark premium UI: dashboard, clip library, player,
  recording controls, tournament view, settings, upload progress, tray, toasts, a11y.
* **08 Backend** — axum API, Postgres schema/migrations, auth (Steam OpenID, device flow),
  sessions, RBAC, clip metadata, telemetry ingest endpoint, WebSocket fan-out, local SQLite.
* **09 Admin** — staff SPA: highlight queue, filters, previews, approvals, assignments,
  collections, storage analytics.
* **10 Performance** — reproducible benchmarks (CPU/GPU/RAM/disk/latency/FPS impact).
* **11 Security** — EAC compatibility analysis, threat model, auth/API/upload audits,
  dependency audit (cargo-audit / pnpm audit), privacy.
* **12 QA** — independent verification, test harnesses (Postgres, S3 emulator, ffprobe),
  e2e tests, regression suite.
* **13 DevOps** — CI (Linux + Windows), NSIS/MSI installer, code-signing prep, updater,
  release docs, crash reporting.
* **14 Reviewer** — independent review of every major component before it is marked done.

# Progress

_Last updated: 2026-12-06 by Lead Orchestrator_

## Current milestone
P1 complete (all 8 components merged & independently re-verified). P2: T2.0 contracts hardening,
T2.4 admin dashboard, T2.5 CI/CD, T3.1 security round 1 merged; integration wave (T2.1–T2.4b, T2.7) in progress.

## Verified state (lead re-runs, 2026-12-06)
* `cargo test --workspace`: 403 passed / 0 failed / 11 ignored; clippy -D warnings clean; Windows-target check clean.
* apps/desktop: 112 UI tests, src-tauri tests green, prod bundle fixture-free. apps/admin: 85 tests, a11y 0 violations.
* S3-emulator (moto) storage + uploader e2e green. Audio 4 h drift sim: worst 619 µs.
* Not verifiable here: all Windows runtime paths (WGC, MF encoders, WASAPI), C# plugin compile, live R2, live Steam OpenID, GitHub Actions runs.

## Security status
Round 1: 0 Critical / 4 High / 5 Medium / 13 Low / 8 Info. Highs addressed by ADR-0012/13/14 + T2.2b (in progress).

## Environment facts (dev container)
* Linux x86_64, 4 vCPU, 15 GB RAM. Rust 1.97 + `x86_64-pc-windows-msvc` std (type-check only;
  no Windows linker/SDK → Windows binaries are built in Windows CI).
* PostgreSQL 16 local; ffmpeg/ffprobe (libx264) available; Docker daemon not running;
  PyPI reachable (moto S3 emulator); dl.min.io blocked.

## Blockers / external dependencies (need humans)
1. **CSL infrastructure**: access to CSL tournament servers to install the telemetry plugin;
   any CSL/8v8.gg API for player/team/tournament directory and account linking (none known).
2. **Cloudflare R2**: account id, bucket, API token (server-side only) for live validation.
3. **Hosting**: backend deployment target + domain + Postgres instance.
4. **Code signing**: Windows code-signing certificate (EV/OV) for installer and updater.
5. **Hardware validation**: Windows PCs with NVIDIA, AMD, Intel GPUs + Rust (game) to measure
   FPS impact and validate WGC/MF/WASAPI paths.
6. **Anti-cheat**: confirmation from CSL/Facepunch that recording approach is acceptable.
7. **Steam Web API key** (optional) for display names/avatars.
8. **GitHub access**: the Claude GitHub App lacks access to Target62/rustplusplus — nothing can be pushed; all work exists only as local commits in this container.

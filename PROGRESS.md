# Progress

_Last updated: 2026-12-06 by Lead Orchestrator_

## Current milestone
P0 complete → P1 parallel build in progress.

## Verified state
* `cargo test --workspace`: green (contracts: 6 tests).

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

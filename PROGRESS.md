# Progress

_Last updated: 2026-12-07 by Lead Orchestrator_

## Current milestone
P1 (all components) and the P2 integration wave are merged. Security rounds 1-3 and two
independent code reviews are done; their findings are fixed or tracked in TASKS.md. The work since
round 3 has been closing the round-3 items and building the operational pieces a pilot needs:

* SEC-305 server-side file audio check: one handler-name vocabulary in `csl_contracts::audio_names`,
  the verifier reads the uploaded MP4's track labels during the SHA-256 pass, staff see "declared vs
  labels in file", fail closed on odd layouts, recheck command for older clips (T2.32-T2.43).
* P-H4 encode-latency histogram (recorder, contract, desktop About row; 4.6-4.9 ns per frame).
* ADR-0016 read-only monitoring credential: backend, admin page, alert poller and runbook.
* Refresh-token hardening: family re-read after the row lock, no-store on token responses, desktop
  keeps rotated tokens when the credential store fails, admin cross-tab refresh coordination.
  ADR-0017 idempotent retry window implemented (T2.55), reviewed (T2.57: approve) and merged,
  **default off**; follow-ups F-73/F-74 done; enabling it is gated by the runbook in
  `infra/deploy/README.md` (verified client-IP resolution, API reachable only through the proxy).
* Release guards: `dev-loopback` refused in any release-profile build (uploader and desktop);
  `serde_json` 1.0.157 (RUSTSEC-2026-0649).

## Verified state (lead re-runs, 2026-12-07; details in TESTING.md)
* `CSL_REQUIRE_S3=1 cargo test --workspace` (PostgreSQL 16 + moto): 755 passed, 0 failed,
  12 ignored (csl-api 264 after T2.58); fmt and clippy `-D warnings` clean; Windows-target check for csl-capture/csl-audio OK.
* `tools/qa/e2e.sh --strict`: 1 passed, `findings reproduced: 0` (now safe to run concurrently).
* apps/admin: 306 tests, build OK, a11y 0 violations on every page. apps/desktop: 390 tests,
  build OK (no dev fixtures in the bundle), a11y no serious/critical; desktop core 94 tests;
  `cargo audit` 0 vulnerabilities and `cargo deny` all ok for the desktop lock.
* Not verifiable here: all Windows runtime paths (WGC, MF encoders, WASAPI), Windows builds of
  crates using `aws-lc-sys` (F-69), the C# plugin compile, live R2, live Steam OpenID, GitHub
  Actions runs, real FPS impact.

## Security status
Round 3 (2026-12-07): open items are Info-level and tracked (SEC-304..313 mostly closed since).
Review 2026-12-07 of T2.32-T2.39: 0 critical, 0 high, 2 medium (fixed), 6 low (fixed or
documented), 7 nit. ADR-0017 design reviews T2.45 and T2.51: approved with required changes, all
applied to the ADR.

## Environment facts (dev container)
* Linux x86_64, 4 vCPU, 15 GB RAM. Rust stable + `x86_64-pc-windows-msvc` std (type-check only;
  no Windows linker/SDK or C toolchain, so `aws-lc-sys` cannot be cross-built here).
* PostgreSQL 16 local; moto S3 emulator in `~/.moto-venv`; ffmpeg/ffprobe available; Docker not
  running.

## Waiting on the project owner
1. **Windows CI job (F-69)**: adding a Windows build job to the GitHub workflows was blocked by the
   session's permission check; needs the owner's go-ahead.
2. **Windows hardware run** with EAC (checklists 27-35, incl. SEC-205/206/301) and GPU hardware
   for FPS-impact measurement (P-WIN).
3. **Written CSL partner confirmation** on file (SEC-311); legal entity name for the installer
   copyright; code-signing certificate.
4. **Cloudflare R2** account, bucket and server-side credentials; the `CSL_UPLOAD_HOSTS`
   repository variable for release builds.
5. **CSL infrastructure**: tournament server access for the telemetry plugin; any CSL/8v8.gg
   directory or ranking API (none known).
6. **Anti-cheat**: EAC/Facepunch confirmation of the recording approach.
7. Optional: Steam Web API key; Diamond/Godly badge art; roster retention rule (F-46); branch
   protection.

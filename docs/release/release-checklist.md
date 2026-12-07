# Release checklist

Copy this file into the release PR description / release issue and tick it. A **stable** release
needs every section; a **beta** needs sections 1-4 and the bold items of 5. Owner: release
manager (the lead until delegated). Nothing here has been executed yet: the hardware items in
section 5 are the unresolved P4 gates of PROGRESS.md.

## 0. Preconditions (first public release only)

- [ ] Code-signing credential in place and tested on a throw-away build (`code-signing.md`);
      SmartScreen behaviour documented for players.
- [ ] Updater key pair generated, public key committed in `tauri.conf.json`, private key stored in
      two places (GitHub secret + offline vault). Losing it means every installed app must be
      reinstalled manually.
- [ ] **Anti-cheat position confirmed in writing** by CSL/Facepunch (PROGRESS.md blocker 6): that
      WGC-based capture of `RustClient.exe` plus WASAPI process loopback and no process
      access/injection is acceptable. Attach the confirmation to the release record. Without it,
      ship to invited testers only, with the disclaimer text from `SECURITY.md` (never claim
      official EAC approval - CLAUDE.md hard rule).
- [ ] Hosting, domain, backups and monitoring live (`infra/deploy/README.md` first-deployment list)
      and `CSL_PUBLIC_BASE_URL` matches the URL compiled into the desktop app.
- [ ] CSL authorisation for the telemetry plugin on their servers; plugin staged first.
- [ ] Privacy notice / ToS text reviewed (clips, voice audio, telemetry, crash uploads).
- [ ] **Written CSL partner confirmation on file** (SEC-311): the installer says "Official CSL
      partner". Record a reference to the written agreement; without it, invited testers only or
      remove the partner wording. Not an EAC/Facepunch claim (`installer-open-inputs.md`).
- [ ] Legal entity name set in `bundle.copyright`/`publisher` (`installer-open-inputs.md`).
- [ ] Repository variable `CSL_UPLOAD_HOSTS` set to the production bucket host and the release log
      shows no "CSL_UPLOAD_HOSTS empty" warning (`upload-hosts.md`, SEC-211/304).
- [ ] Alert poller running against production (`ops-alerting.md`, F-58).

## 1. Prepare

- [ ] Release PR: workspace version bumped, `.github/scripts/sync-version.sh` run, `Cargo.lock` updated, `CHANGELOG.md` section written.
- [ ] No open P0/P1 issues; DECISIONS.md has an ADR for every contract/protocol change in this release.
- [ ] DB migrations in this release reviewed against the compatibility rules (`infra/deploy/README.md`, Migrations).
- [ ] CI green on the release commit: `ci-ok`, including the nightly-only items last run < 24 h ago
      (audio drift simulation, `cargo audit`).
- [ ] `cargo audit` / `pnpm audit --prod`: no unaddressed high/critical findings; exceptions recorded.

## 2. Build

- [ ] Tag `vX.Y.Z[-beta.N]` pushed from `main`; `release.yml` finished; draft release exists.
- [ ] Signing line in the release body reads the expected mode (**not** "UNSIGNED BUILD" for anything player-facing).
- [ ] Assets present: `*-setup.exe`, `*.sig`, `latest.json`, `SHA256SUMS.txt`, `*.cdx.json` SBOMs.
- [ ] Download the installer on a clean Windows VM: `Get-FileHash` equals `SHA256SUMS.txt`;
      `Get-AuthenticodeSignature` shows `Valid` (signed builds) for the installer, `CSL Capture.exe`, `csl-recorder.exe`.
- [ ] `latest.json`: `version`, `platforms.windows-x86_64.url` points at the draft/public asset,
      `signature` non-empty.

## 3. Backend (when the release includes backend changes)

- [ ] Backup taken immediately before deploy (`backup-postgres.sh`); `--verify` of the previous night's dump passed this week.
- [ ] Deploy the new image to staging; `/health/ready` green; admin login via device flow works.
- [ ] Production deploy; smoke: device login, upload a 50 MB clip (multipart), highlight appears in admin, telemetry batch accepted (use `telemetry-sim` from `tests/integration`).
- [ ] Previous image tag recorded for rollback.

## 4. Install / upgrade tests (clean Windows 10 22H2 and Windows 11 VMs)

- [ ] Fresh install; app starts without elevation; recorder sidecar present next to the app exe.
- [ ] Upgrade from the previous stable via the in-app updater (stable channel) and, for betas, from the previous beta; settings and local DB survive.
- [ ] Uninstall removes the app and the WER registry entry (if per-machine) and keeps user data unless the user opts to delete it.
- [ ] Update is refused/deferred while a recording is active.
- [ ] Offline start: the app works without network and queues uploads.

## 5. Hardware validation gates (Windows, real GPUs)

Run on **NVIDIA (NVENC), AMD (AMF), Intel (Quick Sync)** and one hybrid laptop, Rust running in
borderless and exclusive fullscreen. Gates are inherited from the agent reports; record results in
TESTING.md.

- [ ] **Recording**: full checklist in `docs/agents/AGENT-02-recording.md` ("Hardware validation checklist", 16 steps): encoder selection, 60 s saves at 1080p/1440p x 60/144/240 fps, colour correctness, dropped frames < 0.1 % over 10 min, encode latency < 5 ms, bitrate modes, device loss recovery, multi-monitor, pipe ACL, game FPS impact < 3 % at 1440p144, 2 h soak with flat memory/handles, no WGC border.
- [ ] **Audio**: full checklist in `docs/agents/AGENT-03-audio.md` ("Hardware validation checklist", 14 steps): Game/Voice track isolation, Discord restart, device unplug, Windows 10 1909 fallback, AAC priming constant, **A/V offset < 5 ms at start and after 4 h**, 4 h run bounded, **engine wake-ups ≈ 90-110/s and mean block emission lateness 5-10 ms** (step 13, T2.84; read `wakeups_per_s` and `emit_lateness_mean_us` from the "audio feed stopped" log line, T2.92), **two voice apps at once, one quitting mid-recording** (step 14, T2.90).
- [ ] **End to end**: 5v5 scenario with the telemetry plugin on a staging Rust server: highlight appears in the app within the target latency, clip uploads and plays in the admin dashboard.
- [ ] **Clip window and clock alignment**: with the desktop clock offset by -30 s, +2 s and +45 s, a highlight's saved clip (real recorder, `ClockMapping::server_unix_to_capture`) contains the peak moment within pre/post-roll (±1 s) after time sync (min-RTT over ≥ 5 pings). (Replaces the removed `e2e_clock_skew_alignment` placeholder, T2.66.)
- [ ] **Crash folder rotation**: on a per-machine install, force an in-process recorder crash (`crash-*` files) and a fast-fail/abort (WER `csl-recorder.exe.<pid>.dmp`) several times; confirm both land in `%LOCALAPPDATA%\CSL Capture\crashes`, the handler keeps its newest 10 files / 100 MB, WER keeps 5 dumps, and WER's `DumpCount` does not delete the handler's `crash-*.dmp` files (T2.83, docs/release/crash-reporting.md).
- [ ] **Stability**: 4 h play session with the app buffering; no crash dumps; if one exists, triage before release (`crash-reporting.md`).
- [ ] **Performance regression**: BENCHMARKS.md numbers re-measured for anything touched (CLAUDE.md: performance claims need measurements).
- [ ] Anti-cheat: game launched with EAC enabled throughout the above; no kick/ban/warning; no handle opened to the game process by `csl-recorder` (verify with Process Explorer / `handle.exe`).

## 6. Plugin (only when `plugins/oxide-csl-telemetry` changed)

- [ ] `plugin` CI job green (compiles against current Rust/Oxide).
- [ ] Staging server: install, `csl.selftest` passes, `csl.status` healthy, full match flow per the plugin README verification checklist.
- [ ] Plugin version/`ProtocolVersion` compatible with the deployed backend.

## 7. Publish

- [ ] Beta: publish as pre-release (`update-channels.yml` refreshes `channel-beta`). Stable: publish as latest.
- [ ] Verify the updater end to end from the previous version against the **published** manifest.
- [ ] Announce (changelog excerpt, known issues, how to report problems, signing/SmartScreen note).
- [ ] Tag the backend image `vX.Y.Z` (when a registry exists).

## 8. After release (first 48 h)

- [ ] Watch error logs, `/health/ready`, upload failure rate, crash reports.
- [ ] Decide go/no-go for promoting beta to stable, or roll back (`updates-and-rollback.md`).
- [ ] Move the `Unreleased` follow-ups into TASKS.md; record the actual hardware results in TESTING.md.

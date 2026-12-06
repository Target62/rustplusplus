# Crash reporting (design)

Status: **design only.** Nothing here is implemented. Goals: find out why the recorder or the app
died on a stranger's PC, without recording anything the player did not agree to share.

## Principles (privacy first)

* Crash data stays **local by default**. Upload is **opt-in**, per crash, with a preview of what is sent.
* A minidump can contain memory of the crashing process (paths, usernames, window titles, possibly
  frame data). For `csl-recorder` that can include pieces of captured game frames and audio buffers
  in the ring. Therefore: **dumps are never uploaded without explicit consent for that file**,
  `DumpType 1` (mini, no heap) is used rather than full dumps, and the upload endpoint documents
  retention (proposal: 30 days) and access (staff only).
* No game-process data: the recorder never reads game memory (CLAUDE.md), so dumps contain only
  CSL Capture's own memory.
* Reports contain: app/recorder version, git sha, Windows build, GPU vendor/model/driver version,
  chosen encoder, uptime, last 200 log lines with paths and the Windows username scrubbed, panic
  message + backtrace. They never contain the Steam ID, tokens, clip contents, or IPs beyond what the
  HTTP request inherently shows (the endpoint does not store them).
* The Settings page has a "Send crash reports" switch (default off) and "Open crash folder".

## Layers

### 1. Recorder native crashes (`csl-recorder.exe`): minidumps

Two supported mechanisms; the installer picks what is possible:

**A. WER LocalDumps (no code in the recorder).** Windows Error Reporting writes a dump when the
named executable crashes, if this key exists (documented by Microsoft, "Collecting User-Mode Dumps"):

```
HKLM\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe
    DumpFolder  REG_EXPAND_SZ  %LOCALAPPDATA%\CSL Capture\crashdumps
    DumpCount   REG_DWORD      5
    DumpType    REG_DWORD      1        (1 = minidump, 2 = full)
```

The NSIS hook in `tauri-bundle-config.md` writes it under the sidecar's installed name
(`csl-recorder.exe`) and removes it on uninstall. **Limitation:** the key lives in HKLM, so it can
be written only by an elevated (per-machine) install. A default per-user install cannot; the
recorder (or app) must then fall back to B. The app should also be able to write the key itself
after a one-time UAC prompt if the user enables crash dumps (optional).

**B. In-process handler (works per-user, recommended primary).** On start, `csl-recorder` installs
a crash handler that writes a minidump (`MiniDumpWriteDump`, `MiniDumpNormal | WithThreadInfo`) to
`%LOCALAPPDATA%\CSL Capture\crashdumps\` and exits non-zero. An out-of-process handler (the
`crash-handler` + `minidumper` crates, or a tiny helper spawned by the app) is more reliable than an
in-process filter because the crashed process's heap may be corrupt. This needs a recorder change
(Agent 02) - proposed, not done; `unsafe` stays confined to `win/**` per CLAUDE.md.

Both write to the same folder, rotated to the newest 5 files / 100 MB.

### 2. Rust panics (recorder, app core, backend)

* A panic hook (`std::panic::set_hook`) in each binary writes `crash-<timestamp>.json`
  (message, location, backtrace, versions, scrubbed log tail) next to the dumps, then lets the
  process abort/unwind per the existing profile (`panic = "unwind"` in release so the supervisor
  sees a clean exit code).
* The supervisor in the app detects recorder exit codes != 0 / pipe loss, shows "The recorder
  stopped unexpectedly", offers restart (bounded retries) and links to the crash folder.
* Backend: panics are logged as JSON by `tracing`; a process supervisor restarts the container.
  Server-side error aggregation can be Sentry (self-hosted or cloud) later; not needed for launch.

### 3. WebView / frontend errors

React error boundary + `window.onerror` write a scrubbed entry to the same local crash log; same
opt-in applies.

### 4. Opt-in upload endpoint (proposal for Agent 08)

`POST /v1/crash-reports` (auth: the player's access token, so abuse is attributable and rate
limited; 5 requests/h/user), multipart: `report` (JSON, <= 256 KiB) and optional `dump` (<= 20 MiB,
zstd). Stored in R2 under `crash/` with lifecycle expiry 30 days, indexed in a `crash_reports` table
(version, build, GPU, fingerprint = hash of top frames). Admin dashboard lists reports by
fingerprint; dumps are downloadable by admins only via presigned URL (audit-logged, like clips).
Symbols: release builds keep `debug = "line-tables-only"` (workspace profile); `release.yml` should
additionally upload the `.pdb` for `csl-recorder.exe` and the app as a **private** workflow artifact
(or private release asset) for symbolication with `cargo-symbolicate`/WinDbg; PDBs are never shipped
to players.

## Triage workflow

1. Player sends the report/dump (or attaches it to a support ticket).
2. Fingerprint -> existing issue? Otherwise open an issue with version, GPU, last log lines.
3. Reproduce on matching hardware from the release checklist matrix; add a regression test or a
   checklist item.
4. Fix lands in the next PATCH; the changelog `Fixed` entry names the symptom, not the dump.

## Open questions for the lead

* Per-user vs per-machine install default (affects mechanism A).
* Whether CSL wants any telemetry beyond crashes (separate consent, separate document).
* Retention and legal basis wording for the privacy notice.

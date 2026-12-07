# Crash reporting

Status: the recorder's local crash handling is **implemented** (panic report + native minidump);
the installer registers WER LocalDumps as a per-machine fallback. Everything is **local only**:
there is no upload code, endpoint or consent UI yet (see "Not built yet").

## One folder

Everything is written to `%LOCALAPPDATA%\CSL Capture\crashes\`
(`crash_dir()` in `crates/csl-capture/src/crash.rs`; `$CSL_CRASH_DIR` overrides it, mainly for
tests; non-Windows dev builds use `$XDG_STATE_HOME/csl-capture/crashes`). The WER fallback uses the
same folder (`apps/desktop/src-tauri/windows/installer-hooks.nsh`). Earlier drafts said
`crashdumps`; that name is no longer used.

Two mechanisms therefore share this folder, and they do not know about each other:

| | In-process handler (items 1, 2) | WER LocalDumps (item 3) |
|---|---|---|
| Files | `crash-<ms>-<pid>.json` / `.dmp` | `csl-recorder.exe.<pid>.dmp` |
| Rotation | `prune()`: newest 10 `crash-*` files, 100 MB | WER `DumpCount` = 5 dumps |
| Honours `CSL_CRASH_DIR` | yes | **no** (fixed path) |

* **Rotation is separate per mechanism.** `prune()` matches only `crash-*`; WER rotates only the
  files it wrote. Whether WER's `DumpCount` also counts or deletes the handler's `crash-*.dmp`
  files in the same folder is **unverified** (Windows-only; needs the P-WIN check). Until then,
  do not assume the "10 files / 100 MB" and "5 dumps" caps are independent.
* **`CSL_CRASH_DIR` affects only the in-process handler.** The installer writes the WER
  `DumpFolder` as the fixed value `%LOCALAPPDATA%\CSL Capture\crashes` at install time. With the
  override set (tests, dev), in-process files go to the override folder while WER dumps still go
  to the default one, and "Open crash folder" shows only the former. Production installs do not
  set the override, so there is one folder.

## Principles (privacy first)

* Crash data stays **local**. A future upload must be **opt-in, per crash**, with a preview.
* A minidump holds memory of the crashing process (paths, usernames, window titles, possibly
  pieces of frame or audio buffers). Only mini-dumps are written, never full memory, and dumps are
  never uploaded without explicit consent for that file.
* The recorder never reads game memory (CLAUDE.md); dumps contain only CSL Capture's own memory.
* Players can delete the folder at any time (item 19 in
  `docs/security/privacy-data-inventory.md`). Uninstalling does not delete it.

## What exists

### 1. Rust panics (recorder) - `crates/csl-capture/src/crash.rs`

A panic hook writes `crash-<unix_ms>-<pid>.json` (build, OS, thread, message, location, backtrace,
last `RecorderStatus`) and exits with `exit_code::PANIC`. The desktop supervisor
(`apps/desktop/src-tauri/src/recorder/supervisor.rs`) classifies the exit (`classify_exit`),
restarts with backoff after a crash, and counts crashes (Settings shows "Crashes").

### 2. Native crashes (recorder, in-process) - `crates/csl-capture/src/win/crash.rs`

`SetUnhandledExceptionFilter` wakes a pre-started dumper thread that writes
`crash-<start_ms>-<pid>.dmp` (`MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory`,
not full memory) and terminates the process with the exception code. Works for per-user installs
(no elevation). Rotation: `prune()` keeps the newest 10 `crash-*` files and at most 100 MB
(`KEEP_FILES`, `KEEP_BYTES`).

Limits (stated in the module docs): `__fastfail`, `abort()` / `process::abort`, stack-cookie
failures and crashes under a debugger bypass the filter.

### 3. WER LocalDumps fallback - installer hook

For **per-machine** installs only (HKLM needs elevation) `NSIS_HOOK_POSTINSTALL` writes:

```
HKLM\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe
    DumpFolder  REG_EXPAND_SZ  %LOCALAPPDATA%\CSL Capture\crashes
    DumpCount   REG_DWORD      5
    DumpType    REG_DWORD      1        (1 = minidump)
```

This covers what the in-process filter cannot (fast-fail, abort). WER names files
`csl-recorder.exe.<pid>.dmp` and rotates them itself (`DumpCount` 5); the recorder's `prune()`
only touches `crash-*`, so it neither counts nor deletes them. `NSIS_HOOK_POSTUNINSTALL` deletes
that registry key and leaves the folder and its files in place. On per-user installs the key is
not written and only mechanisms 1 and 2 apply. The hook is untested on Windows (no NSIS toolchain
in the dev container); verify against the generated `installer.nsi`.

## Desktop UI (T2.67)

Settings → About has "Open crash folder" next to the crash count and shows the path under
Folders; Home offers the same button while the recorder restarts after an unexpected stop.
`FolderKind::Crashes` resolves through `csl_capture::crash::crash_dir()` (the UI never sends a path).

## Not built yet

* Panic hooks / error boundaries in the app core, backend and WebView, and a scrubbed log tail in
  reports (recorder reports have none).
* **Opt-in upload** (`POST /v1/crash-reports`, R2 `crash/` prefix, 30-day expiry, admin-only
  presigned download, audit-logged) and a "Send crash reports" switch (default off). Proposal for
  Agent 08.
* **Symbols**: release builds keep `debug = "line-tables-only"`; `release.yml` should publish the
  `.pdb` files for `csl-recorder.exe` and the app as a **private** artifact only, never to players.

## Triage workflow

1. Player sends the report/dump (or attaches it to a support ticket).
2. Fingerprint (top frames) -> existing issue? Otherwise open one with version, GPU, last status.
3. Reproduce on matching hardware from the release checklist matrix; add a regression test or a
   checklist item.
4. Fix lands in the next PATCH; the changelog `Fixed` entry names the symptom, not the dump.

## Open questions for the lead

* Per-user vs per-machine install default (decides how often the WER fallback exists).
* Retention and legal basis wording for the privacy notice once upload exists.

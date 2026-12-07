# CSL Capture — Easy Anti-Cheat (EAC) compatibility analysis

Owner: Agent 11 (Security). Round 1, 2026-12-06 at `f274fe8`; **re-checked in round 2, 2026-12-06
at `cedd244`** (merged recorder, audio engine, desktop app and realtime server).
Status: **analysis only — no approval exists or is claimed** (see §6).

This document describes, with code references, what the CSL Capture recorder does on a player's
PC while Rust (`RustClient.exe`, protected by Easy Anti-Cheat) is running, what it never does,
how that compares with mainstream recorders, and which residual risks remain. Findings referenced
as SEC-0NN are in `docs/reviews/security-2026-12-round1.md`, SEC-2NN in
`docs/reviews/security-2026-12-round2.md`.

## 1. Summary

* The recorder (`csl-recorder.exe`, `crates/csl-capture/src/bin/csl-recorder.rs`) is a normal,
  unelevated user-mode process. It never opens the game process with read/write/VM/thread rights,
  never injects code, never hooks APIs, never draws into the game, and never sends input.
* Video comes from **Windows.Graphics.Capture** (DWM compositor output), audio from **WASAPI**
  (process loopback serviced by the Windows audio engine), encoding from **Media Foundation**
  hardware MFTs. This is the same API class used by the Windows Game Bar, OBS Studio
  ("Windows 10 (1903 and up)" capture method / application audio capture), and NVIDIA/AMD
  driver recorders' non-hooking paths.
* Only two kernel handles to the game process are ever requested, both with the least privileged
  rights that exist: `PROCESS_QUERY_LIMITED_INFORMATION` (transient, to read the image name while
  finding the window) and `PROCESS_SYNCHRONIZE` (held while game audio is captured, to notice the
  game exiting). Both are reductions candidates (§5, SEC-019).
* One **non-technical** integrity risk was found in round 1 that matters more than any API call:
  the backend pushed live enemy alive-counts and a kill feed to players (SEC-003). **Round 2: fixed
  for players** (ADR-0012; server `services/api/src/realtime.rs:300-311,355-367,571-632`, desktop
  `apps/desktop/src-tauri/src/core.rs:953-1003` strips `alive` and drops `FeedEvent` again).
  **Staff sockets, fixed 2026-12-07 (SEC-202, ADR-0012a, T2.13a)**: editor/admin connections get
  the same player view as players: no alive counts anywhere (WebSocket or REST), `MatchUpdate`
  only at match/round boundaries, and the kill feed only when the round has ended
  (`services/api/src/realtime.rs:361-362,395-421,544-560`); `GET /v1/matches/live` returns `null`
  to anyone not playing in the match. Covered by the e2e (staff observer socket receives 0 entries
  mid-round, all at round end; `tests/integration/tests/e2e_server_pipeline.rs:1084-1088`), which
  passes in `tools/qa/e2e.sh --strict`. The admin dashboard therefore has no live mid-round enemy
  information. A caster/observer view with a broadcast delay is **not** implemented and would
  need a CSL decision (who gets it, how long the delay is) and a new ADR before any code.
* Round-2 re-check of the merged code found **no** process-memory access, injection, hooks,
  overlays or input synthesis anywhere in `crates/` or `apps/desktop/src-tauri/src` (§2a).

## 2. What the recorder does (code paths)

| # | Operation | API | Code | Touches game process? |
|---|---|---|---|---|
| 1 | Find the game window | `EnumWindows`, `IsWindowVisible`, `GetWindow(GW_OWNER)`, `GetWindowLongW(GWL_EXSTYLE)`, `GetWindowThreadProcessId`, `GetClientRect` | `crates/csl-capture/src/win/window.rs:56-118` | Window-manager queries only (user32), no process handle |
| 2 | Identify which process owns a window | `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)`, handle closed immediately | `crates/csl-capture/src/win/window.rs:30-49` (called per visible window at `:95`) | **Yes — transient query-only handle** (verified: no other access bits are requested) |
| 3 | Create the capture item | `IGraphicsCaptureItemInterop::CreateForWindow(hwnd)`, fallback `CreateForMonitor` | `crates/csl-capture/src/win/wgc.rs:88-118` | No (DWM composes the window; WGC never enters the target process) |
| 4 | Receive frames | `Direct3D11CaptureFramePool::CreateFreeThreaded`, `GraphicsCaptureSession` (`SetIsCursorCaptureEnabled`, `SetIsBorderRequired(false)`), `Closed` event | `crates/csl-capture/src/win/wgc.rs:120-160` | No |
| 5 | GPU colour conversion | `ID3D11VideoProcessor` (BGRA→NV12) on the recorder's own D3D11 device | `crates/csl-capture/src/win/convert.rs`, `d3d.rs` | No (own device; shares only the adapter) |
| 6 | Encode | Media Foundation `MFTEnumEx(MFT_ENUM_FLAG_HARDWARE)` → NVENC/AMF/QSV MFT; software MFT fallback | `crates/csl-capture/src/win/mf.rs` | No |
| 7 | Game audio | `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK{TargetProcessId, INCLUDE_TARGET_PROCESS_TREE})` | `crates/csl-audio/src/win/capture.rs:594-687` | No handle: the PID is a parameter; `audiodg.exe` taps the render stream |
| 8 | Find the game/Discord PID for audio | `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` | `crates/csl-audio/src/win/process.rs:13-42` | No handle (snapshot of names/PIDs) |
| 9 | Notice game exit (audio) | `OpenProcess(PROCESS_SYNCHRONIZE)` + `WaitForSingleObject(h, 0)` | `crates/csl-audio/src/win/process.rs:51-66`, used at `capture.rs:268,379` | **Yes — long-lived SYNCHRONIZE-only handle** |
| 10 | Microphone / system loopback fallback | WASAPI shared-mode capture / `AUDCLNT_STREAMFLAGS_LOOPBACK` on the default render endpoint | `crates/csl-audio/src/win/capture.rs` | No |
| 11 | Scheduling | MMCSS `AvSetMmThreadCharacteristicsW("Capture"/"Pro Audio")`, `THREAD_MODE_BACKGROUND_BEGIN` for the saver | `crates/csl-capture/src/thread_role.rs`, `crates/csl-audio/src/win/mod.rs:114` | No (own threads only) |
| 12 | IPC with the desktop app | Named pipe, current-user DACL, `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE` | `crates/csl-capture/src/win/pipe.rs` | No |
| 13 | Highlights | Computed server-side from signed tournament-server telemetry; client only receives a time window | ADR-0006, `services/api/src/telemetry.rs` | No |

Search performed over every Rust source in `crates/` for the APIs that anti-cheats watch
(`ReadProcessMemory`, `WriteProcessMemory`, `VirtualAllocEx`, `CreateRemoteThread`,
`SetWindowsHookEx`, `SetWinEventHook`, `LoadLibrary*` into remote processes, `DuplicateHandle`,
`NtQuerySystemInformation(SystemHandleInformation)`, `SendInput`/`keybd_event`, DXGI/D3D `Present`
hooks, `DuplicateOutput`, `PrintWindow`/`BitBlt` on the game window, `SetWindowDisplayAffinity`):
**no occurrences**. Only `OpenProcess` hits are rows 2 and 9.

### 2a. Round-2 re-check (merged code at `cedd244`)

Same search repeated over `crates/**` and `apps/desktop/src-tauri/src/**`, extended with
`GetAsyncKeyState`, `RegisterRawInputDevices`, low-level keyboard/mouse hooks (`WH_KEYBOARD_LL`,
`WH_MOUSE_LL`), `UpdateLayeredWindow`/`WS_EX_LAYERED`/`WS_EX_TOPMOST`/`alwaysOnTop`: **no
occurrences**. `OpenProcess` still appears only at `crates/csl-capture/src/win/window.rs:32`
(`PROCESS_QUERY_LIMITED_INFORMATION`) and `crates/csl-audio/src/win/process.rs:54`
(`PROCESS_SYNCHRONIZE`); `OpenProcessToken` in `crates/csl-capture/src/win/pipe.rs:83` reads the
recorder's **own** token (pipe ACL). Video is only `CreateForWindow`/`CreateForMonitor`
(`crates/csl-capture/src/win/wgc.rs:96-116`); game audio only `ActivateAudioInterfaceAsync` with
process loopback (`crates/csl-audio/src/win/capture.rs:594-640`).

Desktop app (`apps/desktop`, Tauri v2), new since round 1:

| # | Operation | Mechanism | Code | Touches game process? |
|---|---|---|---|---|
| D1 | Save-clip / toggle hotkeys | `tauri-plugin-global-shortcut` → `global-hotkey` 0.8 → Win32 `RegisterHotKey` (a registered hotkey message, **not** a keyboard hook; verified in the crate source `platform_impl/windows/mod.rs:96`) | `apps/desktop/src-tauri/src/hotkeys.rs` | No |
| D2 | Notifications | Native Windows toasts (`tauri-plugin-notification` → WinRT toast), shown only when the app window is hidden/minimised; nothing is drawn over or into the game | `apps/desktop/src-tauri/src/lib.rs:85-98` | No |
| D3 | Tray icon, own window | Normal top-level window (frameless, not topmost, not layered), tray icon | `tauri.conf.json`, `src/tray.rs` | No |
| D4 | Recorder supervision | Spawns `csl-recorder.exe` (`CREATE_NO_WINDOW`), named-pipe client | `src/recorder/launcher.rs` | No |
| D5 | Encoder/device lists, voice-track strip | In-process calls to `csl_capture::list_encoders` (MF enumeration), `csl_audio::list_devices` (MMDevice enumeration), `csl_capture::mux::remux_without_roles` (file I/O on our own MP4) | `src/media.rs` | No |
| D6 | Realtime | WebSocket to the CSL Capture backend; ADR-0012 filtering applied again on receipt | `src/realtime.rs`, `src/core.rs:953-1003` | No (network only; no game data) |

The desktop process never opens a handle to the game, never reads its files, and never enumerates
its windows itself (the recorder does, rows 1-2).

## 3. What the recorder does not do

* No read/write of game memory, no `PROCESS_VM_*`, `PROCESS_DUP_HANDLE`, `PROCESS_CREATE_THREAD`,
  `PROCESS_ALL_ACCESS` or `PROCESS_QUERY_INFORMATION` (full) handles.
* No DLL injection, no graphics/API hooking (no Present/swap-chain hooks, no overlay renderer in
  the game), no in-game overlay at all. Notifications are native Windows toasts from the desktop
  app process (verified in round 2, row D2).
* No input synthesis, no reading of the game's input, no packet capture, no file access inside
  the game's install directory, no kernel driver.
* No computer vision on game frames for gameplay information; highlight detection uses only
  server-side telemetry after the fact (ADR-0006).

## 4. Comparison with mainstream recorders

| Tool / method | Mechanism | Same class as CSL Capture? |
|---|---|---|
| Windows Game Bar / Game DVR | WGC-equivalent compositor capture + MF encode, audio via audio engine | Yes |
| OBS Studio "Window Capture (Windows 10 1903+)" / "Display Capture (WGC)" | `CreateForWindow`/`CreateForMonitor` | Yes |
| OBS "Application Audio Capture" | WASAPI process loopback (`ActivateAudioInterfaceAsync`) | Yes |
| OBS "Game Capture" | DLL injection + D3D/OpenGL/Vulkan Present hooks (graphics-hook), signed so EAC allows it | **No** — CSL Capture deliberately does not use this class |
| ShadowPlay / ReLive "instant replay" | Driver-level capture of the display/swap chain + vendor encoder | No (driver-level; we stay in user mode, documented APIs) |
| Medal.tv / Outplayed (Overwolf) | Mix of WGC/desktop duplication and, for some titles, game-integrated hooks/overlays | Partially (we use only the non-hook subset) |

WGC and process loopback are therefore strictly less invasive than the hooking path that EAC
already tolerates for OBS and Overwolf, but tolerance is a vendor decision, not a property of the API.

## 5. Residual risks

| Risk | Detail | Likelihood | Mitigation / action |
|---|---|---|---|
| Handle-based heuristics | EAC's driver strips rights from handles opened to the protected game (`ObRegisterCallbacks`) and may enumerate handle tables. Our handles are `QUERY_LIMITED_INFORMATION` (transient) and `SYNCHRONIZE` (held for the session). Neither grants memory/thread access; both are commonly held by Task Manager, Discord, overlays. Still, the held handle is avoidable. | Low | SEC-019: replace the SYNCHRONIZE handle with WGC `GraphicsCaptureItem.Closed` / audio session `OnSessionDisconnected` / periodic Toolhelp snapshot; identify the window owner via the Toolhelp snapshot PID→name map instead of `OpenProcess` (row 2), so the game process is **never** opened. |
| Polling while the game is starting | Row 2 runs for every visible top-level window on each retry (~1–2 s) until the game window appears, i.e. repeated query-only handle opens to the game during EAC's launch phase. | Low | Same as above (Toolhelp map; or match `UnityWndClass` + PID from snapshot). |
| WGC on a protected/anti-capture window | If Rust or EAC ever sets `WDA_EXCLUDEFROMCAPTURE`/`SetWindowDisplayAffinity`, window capture returns black frames; the code falls back to monitor capture only when `CreateForWindow` fails, not when frames are black. Monitor capture of an excluded window is also black. This is a functional, not an AC-safety, risk; we must never try to bypass it. | Low today | Detect all-black frames and surface "capture blocked by the game" instead of retrying other methods. |
| Process loopback of the game tree | Audio engine feature (`audiodg.exe`), PID only. No known AC interaction. Windows < 19041 falls back to whole-system loopback (captures Discord into the Game track — privacy, see inventory). | Very low | None for AC. |
| Yellow capture border / capture consent | `SetIsBorderRequired(false)` is honoured for unpackaged desktop apps on Windows 11; on Windows 10 the border may show. Not an AC risk. | — | — |
| Unsigned binaries | EAC and Windows Defender reputation treat unsigned executables that open handles to the game with more suspicion. | Medium until signed | Authenticode-sign `csl-recorder.exe` and the desktop app (EV cert) before any public build (Agent 13). |
| Server push of live match state to **players** | Round 1 (SEC-003): alive counts and kill feed pushed live to both teams. **Fixed (ADR-0012)**: players get boundary-only `MatchUpdate` without `alive`, kills only after `RoundEnded`; desktop strips/drops again. Pinned by backend test `telemetry_realtime::match_updates_and_feed_events_reach_rostered_players`, QA e2e (0 feed entries mid-round) and `tests/integration/tests/security_round2.rs::sec2_ok_adr0012_*`. | Low (residual) | Keep both layers; re-run this analysis on any realtime payload change. |
| Server push of live match state to **staff sockets** | Round 2 (SEC-202): editor/admin connections not on the roster got enemy alive counts and the live kill feed. **Fixed in T2.13a (ADR-0012a)**: staff receive the player view (no alive counts, no kill feed until `RoundEnded`; `services/api/src/realtime.rs:361-362,411-421,544-560`). Pinned by the QA e2e (staff observer: 0 feed entries mid-round, all at round end). Residual: only the e2e covers a staff socket; an in-crate test is recommended. | Low (residual) | Keep the single player-view path for every subscriber. A delayed caster view needs a CSL decision and a new ADR first. |
| Highlight timing as signal | `HighlightDetected` for the player's own actions arrives after post-roll; the desktop holds its notification and hides the clip until `RoundEnded` (`apps/desktop/src-tauri/src/core.rs:646-682,837-875`). Residual (SEC-218): the file appears in the clips folder mid-round and the socket message is readable by a modified client; whether a highlight can follow an event the player did not see (e.g. a downed enemy bleeding out out of sight) depends on the engine rules. | Low | CSL to confirm; option: hold such kinds server-side until round end. |

## 6. Approval status and confirmation path

### 6a. What exactly must be confirmed (round 2)

With **Facepunch / EAC** (via CSL's contact or EAC developer support), in writing:
1. A separate, unelevated user-mode process may, while `RustClient.exe` runs under EAC:
   capture the game window with `Windows.Graphics.Capture` (`CreateForWindow`, monitor fallback);
   capture the game's audio with WASAPI **process loopback** (`ActivateAudioInterfaceAsync`,
   target PID, include process tree); open the game process with
   `PROCESS_QUERY_LIMITED_INFORMATION` (transient) and `PROCESS_SYNCHRONIZE` (held) — or confirm
   that these handles are fine, or ask us to remove them first (SEC-019, planned).
2. A global hotkey registered with `RegisterHotKey` (no hooks) and Windows toast notifications
   while the game is focused are acceptable.
3. Which signing is expected (Authenticode/EV for `CSL Capture.exe` and `csl-recorder.exe`) and
   whether EAC wants the binaries' hashes or a test build in advance.
4. Whether an EAC-protected Rust client could flag or block WGC capture (e.g. future
   `WDA_EXCLUDEFROMCAPTURE`); we will not try to bypass it.

With **CSL / 8v8.gg** (tournament organiser), in writing:
5. The recorder is permitted in CSL events, and players may run it during official matches.
6. The realtime data policy: players get no enemy alive counts, positions or kill feed until the
   round ends (ADR-0012), and **staff live data**: none today (ADR-0012a, interim and fail-closed); confirm that CSL does not need a delayed caster view, or define it (who, delay length).
7. The residual in SEC-218 (own-highlight message mid-round, clip file appears mid-round) is
   acceptable, or the highlight push must be held until round end.
8. CSL runs the telemetry plugin on its servers and accepts the privacy notice items in
   `docs/security/privacy-data-inventory.md` §3.

Nothing above has been confirmed yet.

**No approval from Easy Anti-Cheat (Epic Games), Facepunch Studios or CSL/8v8.gg is claimed,
implied or held.** Nothing in the product, installer, website or marketing may state or suggest
that CSL Capture is "EAC approved", "whitelisted" or "safe from bans" until written confirmation
exists.

Confirmation path (tracked in PROGRESS.md §Blockers; owner: lead + CSL liaison):

1. **CSL / 8v8.gg (tournament organiser)** — share this document and the SEC-003 decision; obtain
   written approval that (a) the recorder is permitted in CSL events, (b) the realtime match data
   policy is acceptable, (c) CSL runs the telemetry plugin on its servers.
2. **Facepunch Studios** — via CSL's existing contact (server-side plugin + client-side recorder
   description). Ask whether a third-party recorder using WGC/WASAPI is acceptable under the Rust
   EULA/ToS for tournament participants.
3. **Easy Anti-Cheat (Epic Games)** — EAC integrates per game; third-party tool reviews go through
   the game developer (Facepunch) or EAC developer support. Provide: signed binaries + hashes, this
   API inventory, the statement that no handles beyond `QUERY_LIMITED_INFORMATION`/`SYNCHRONIZE`
   are opened (or none, after SEC-019), and a test build.
4. **Empirical validation (necessary, not sufficient)** — closed beta on non-tournament servers
   with EAC enabled across NVIDIA/AMD/Intel, Win10 22H2 and Win11 24H2+: monitor for EAC kicks,
   "untrusted system file" or integrity violations, and Defender alerts; record results in
   BENCHMARKS.md/TESTING.md. A clean beta does **not** constitute approval.
5. Re-run this analysis on any change to `crates/csl-capture/src/win/**`,
   `crates/csl-audio/src/win/**`, `apps/desktop/src-tauri/src/{hotkeys,lib,tray,realtime,core}.rs`,
   `apps/desktop/src-tauri/tauri.conf.json` (window flags), or realtime payloads
   (`services/api/src/realtime.rs`, `crates/csl-contracts/src/realtime.rs`).

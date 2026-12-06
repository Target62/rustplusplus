# CSL Capture — Easy Anti-Cheat (EAC) compatibility analysis

Owner: Agent 11 (Security). Round 1, 2026-12-06. Code reviewed at `f274fe8` (dev).
Status: **analysis only — no approval exists or is claimed** (see §6).

This document describes, with code references, what the CSL Capture recorder does on a player's
PC while Rust (`RustClient.exe`, protected by Easy Anti-Cheat) is running, what it never does,
how that compares with mainstream recorders, and which residual risks remain. Findings referenced
as SEC-NNN are in `docs/reviews/security-2026-12-round1.md`.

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
* One **non-technical** integrity risk was found that matters more than any API call: the backend
  pushes live enemy alive-counts and a kill feed to players during a match (SEC-003). That is an
  information advantage a tournament organiser or Facepunch could classify as a cheat aid,
  independent of EAC. It must be fixed or explicitly approved by CSL before any live use.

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

## 3. What the recorder does not do

* No read/write of game memory, no `PROCESS_VM_*`, `PROCESS_DUP_HANDLE`, `PROCESS_CREATE_THREAD`,
  `PROCESS_ALL_ACCESS` or `PROCESS_QUERY_INFORMATION` (full) handles.
* No DLL injection, no graphics/API hooking (no Present/swap-chain hooks, no overlay renderer in
  the game), no in-game overlay at all. Notifications are native Windows toasts from the desktop
  app process (desktop app not present in the repository yet — re-verify when `apps/desktop`
  lands).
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
| Server push of live match state | `MatchUpdate` (per-team alive counts incl. enemy) and `FeedEvent` (kill feed with weapon/headshot) pushed to both teams during a live round: an information channel outside the game client (SEC-003). | **High (integrity)** | Withhold enemy-team state and other players' kills until round end, or make it a CSL-approved server-side setting, default off. |
| Highlight timing as signal | `HighlightDetected` for the player's own kills arrives after post-roll; it does not reveal anything the player did not just experience. | Very low | Keep highlights strictly player-scoped (verified in `services/api/src/telemetry.rs:277-291`). |

## 6. Approval status and confirmation path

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
   `crates/csl-audio/src/win/**`, the desktop overlay/notification code, or realtime payloads.

# Windows / GPU benchmark plan (P4)

Owner: Agent 10 (Performance). Status: **plan only. Nothing in this file has been measured.**
The Linux container used for development has no Windows, no GPU, no NVENC / AMF / Quick Sync
and no WebView2, so every number a reader might want from this document (FPS impact, encoder
latency, GPU utilisation, VRAM, WebView2 idle cost) can only come from the procedure below
run on real hardware. The Linux micro-benchmarks in `BENCHMARKS.md` do **not** predict any of
them and must never be quoted as FPS or GPU numbers.

Commands marked *(untested)* were written without a Windows machine to run them on. The first
person to run this plan fixes them in place and notes the date.

## 1. Questions and pass/fail gates

| # | Question | Metric | Gate |
|---|---|---|---|
| Q1 | What does buffering cost the game? | median FPS loss, recorder ON vs OFF, same scene | **< 3 %** at 60 fps, **< 5 %** at 144 and 240 fps. 3 to 5 % at 60 fps is "investigate"; > 5 % anywhere is a fail |
| Q2 | Does it hurt smoothness? | 1 % low FPS and p99 frame time, ON vs OFF | loss in 1 % low FPS < 5 %; p99 frame time increase < 1 ms at 60 fps, < 0.5 ms at 144 fps and above |
| Q3 | How long does a frame sit in the encoder? | recorder `encode_latency_us` (mean, from `Status` events) and `fps_actual` | `fps_actual` within 1 % of the configured fps for 10 min, `frames_dropped` = 0 in a normal run |
| Q4 | What do the GPU engines cost? | GPU engine utilisation by engine type (3D, Copy, VideoEncode, VideoProcessing), ON vs OFF | report only; flag if the 3D engine of the game process loses > 3 points |
| Q5 | Replay buffer memory | private bytes of `csl-recorder.exe`, VRAM (dedicated) of the recorder, time to fill | within the configured cap; no growth after the buffer is full (slope < 1 MiB / 10 min) |
| Q6 | Can the recorder keep up at the top of the supported range? | dropped frames, buffer behaviour at 1440p144 and 4K60 | `frames_dropped` = 0, `overflow_resets` not increasing (see section 6) |
| Q7 | **F-36** UI idle cost with motion paused | CPU and GPU of the Tauri/WebView2 process tree, window visible vs hidden vs minimised | hidden or minimised window: CPU < 0.5 % of one core and 0 % on the 3D / compositor engine for the WebView2 GPU process (section 8) |

Thresholds are proposals made on 2026-12-06 (task T3.2). Agent 10 asks the lead to confirm them
before the first run; once confirmed, do not change them after seeing results.

## 2. Hardware matrix

Run every row that applies. A row is complete only when Q1 to Q6 were measured at all of its
listed settings. Record the driver version and Windows build; do not update either mid-matrix.

| Id | Vendor path | GPU class | Encoder under test (MF MFT) | CPU class | Why |
|---|---|---|---|---|---|
| N1 | NVIDIA, NVENC | RTX 40-series mid (e.g. 4060/4070 class) | NVENC H.264, NVENC HEVC | 6-8 core desktop | primary target |
| N2 | NVIDIA, NVENC | RTX 30-series or older RTX (e.g. 2060/3060 class) | NVENC H.264 | any | older NVENC generation |
| A1 | AMD, AMF / VCN | RX 7000-series mid | AMF H.264, AMF HEVC | 6-8 core desktop | primary AMD |
| A2 | AMD, AMF / VCN | RX 6000-series | AMF H.264 | any | older VCN |
| I1 | Intel, Quick Sync | Arc A-series or B-series discrete | QSV H.264, QSV HEVC | any | discrete Intel |
| I2 | Intel, Quick Sync | integrated (UHD / Iris Xe) with **no** discrete GPU | QSV H.264 | 4-6 core | worst case: encoder and game share one GPU |
| H1 | hybrid laptop | iGPU + NVIDIA or AMD dGPU | encoder on the GPU that renders the game, then force the other | any | cross-adapter copy path |
| S1 | software fallback | any | software MFT H.264 (no hardware encoder) | 6-8 core and a 4-core | CPU cost of the fallback; confirms the UI warns the user |

For each row also record: CPU model, RAM (size, speed, channels), GPU VRAM, display (resolution,
refresh), Windows edition and build, GPU driver version, HAGS (hardware-accelerated GPU
scheduling) on or off, Game Mode on or off, power plan, and whether the machine is a laptop on AC.

Rows N1, A1 and I1 are the minimum for a P4 sign-off. Rows N2, A2, I2, H1 and S1 are required
before a public release.

## 3. Test scenes and settings

Games: the target game is Rust (with Easy Anti-Cheat running as it does for players; the
recorder never touches the game process, see CLAUDE.md hard rules). Rust has no built-in
benchmark, so a repeatable scene has to be built once and then frozen:

1. Local, empty, offline-capable server or the CSL scrim server in a fixed map seed.
2. A scripted camera path of 120 s (fixed spawn, fixed route, no other players, no weather).
   Prefer a recorded input macro; otherwise a fixed-camera scene at a busy location. *(untested;
   the first tester picks one and commits it to this plan: map seed, spawn, route, graphics preset.)*
3. The scene must reach the same average FPS within 2 % between two consecutive OFF runs, otherwise
   it is not repeatable enough. Record that check in the results.

Because Rust is often CPU-bound, also run **one GPU-bound title or benchmark** so the GPU
contention is exposed (any game with a built-in benchmark and a locked camera path is
fine; pick one per vendor row and keep it for the project, record name and version). Both kinds
of scene are required: a CPU-bound result alone proves nothing about the encoder's GPU cost.

Resolution / refresh / bitrate cases (settings in the CSL Capture app; defaults in
`crates/csl-contracts/src/settings.rs`):

| Case | Game resolution | Game fps cap | Recorder settings |
|---|---|---|---|
| C1 | 1920x1080 | 60 | defaults: H.264, VBR 30/45 Mbit/s, keyframe 1000 ms, replay 150 s / 1024 MiB |
| C2 | 1920x1080 | 144 | H.264, VBR 30/45 Mbit/s |
| C3 | 2560x1440 | 144 | H.264, VBR 60/80 Mbit/s, replay 150 s, memory cap 2048 MiB |
| C4 | 2560x1440 | 240 (if the panel supports it) | H.264, VBR 60/80 Mbit/s |
| C5 | 3840x2160 | 60 | H.264, VBR 80/100 Mbit/s, replay 150 s, memory cap 2048 MiB |
| C6 | 1920x1080 | 60 | HEVC at the same bitrate as C1 (where the encoder supports it) |

The bitrates in C3 to C5 are test inputs chosen to bracket realistic upper settings; they are
not product recommendations. Other settings for every run: VSync off, no driver frame limiter,
the in-game cap set to the case's fps cap (or uncapped for the max-throughput run, recorded as
C-max), audio capture enabled with the default four tracks, the clip save never triggered during
a measured window unless the run is labelled "with save".

## 4. Machine hygiene (every run)

* Fresh boot per matrix row; wait 5 minutes after login; close browsers, launchers and overlays
  (Discord overlay, GeForce / Adrenalin overlays, Xbox Game Bar, OBS) unless a case says otherwise.
* Windows power plan: High performance. Plugged in. Record ambient state; keep the room stable.
* GPU thermals: run the scene for 3 minutes to warm up before the first measured run of a
  session. Record GPU core clock and temperature at the start and end of each run (section 5.3);
  discard a run if temperature differs by more than 5 C from the median of the session.
* Antivirus real-time scanning: leave it enabled as users have it, but exclude nothing; note the product.
* The game and the recorder write to different drives if possible; note the drive types. A clip
  save writes to the user's clip folder; use an NVMe drive and record it.
* Always capture the **same** run order: ABBA (OFF, ON, ON, OFF) repeated, never AAAABBBB, so drift
  (thermals, background services) hits both conditions equally.

## 5. Tools and exact procedure for Q1 to Q4

### 5.1 Frame metrics: PresentMon

Use Intel PresentMon. Record the version. Column names differ between the 1.x console
application (`msBetweenPresents`) and the 2.x service / CLI (`FrameTime`); all formulas below
use "frame time" and must be mapped to the column of the installed version.

```powershell
# one measured run: 120 s of the target process, CSV out, no console stats. (untested)
.\PresentMon.exe --process_name Rust.exe --timed 120 --terminate_after_timed --output_file .\runs\N1_C2_OFF_01.csv
```

Check the flags with `PresentMon.exe --help` for the installed version before the first run.
Capture only the game process. Do not run PresentMon's overlay while measuring.

Derived values per run, computed by `tools/perf/analyze_presentmon.py` *(not written yet; part of
the P4 work. It must read the version-specific column and compute the values below; a plain
spreadsheet is acceptable meanwhile)*:

* average FPS = 1000 / mean(frame time ms)
* 1 % low FPS = 1000 / mean of the slowest 1 % of frame times
* 0.1 % low FPS likewise
* p50, p95, p99, p99.9 frame time
* dropped / not-displayed frames if the column exists
* CPU busy / GPU busy columns where the PresentMon version provides them (2.x)

### 5.2 Conditions

For every (matrix row, case, scene):

* **OFF**: CSL Capture installed but recorder stopped (the app may be running, replay disabled in
  settings, the `csl-recorder.exe` process absent). This is the baseline.
* **ON**: replay buffer running, audio on, the app window hidden to the tray after start (the
  normal in-game state).
* **ON+SAVE**: as ON, plus one Save Clip (30 s) at 60 s into the run, to expose the muxer and
  disk write burst. Report separately; the gate applies to ON, the save burst is reported as the
  worst 1 s frame time around the save.

Runs per condition: **at least 6** after 2 discarded warm-ups, in ABBA order. Run length 120 s.
Coefficient of variation of the OFF runs' average FPS must be < 2 %; if not, fix the scene or the
machine before continuing.

### 5.3 GPU and system counters during each run

Sample every second to a CSV next to the PresentMon file. Counter names exist in Windows;
the exact instance names depend on the machine. *(untested)*

```powershell
# GPU engine utilisation per process/engine, process CPU, memory, GPU memory
typeperf "\GPU Engine(*)\Utilization Percentage" "\GPU Process Memory(*)\Dedicated Usage" `
         "\Process(Rust)\% Processor Time" "\Process(csl-recorder)\% Processor Time" `
         "\Process(csl-recorder)\Private Bytes" "\Process(csl-recorder)\Working Set" `
         -si 1 -sc 120 -o .\runs\N1_C2_ON_01_counters.csv
```

* Engine split: parse the `GPU Engine` instances (`pid_<pid>_..._engtype_3D`, `_Copy`,
  `_VideoEncode`, `_VideoDecode`, `_VideoProcessing`) and sum per process and engine type.
  This is the vendor-neutral way to see the encoder (VideoEncode), the BGRA to NV12 conversion
  (VideoProcessing or 3D) and the capture copy (Copy / 3D).
* NVIDIA extra: `nvidia-smi dmon -s pucvmet -d 1 -c 120` (power, utilisation incl. `enc`, clocks, memory, temperature).
* AMD / Intel extra: the vendor overlay is **not** used during runs (it perturbs the game). Use the
  Windows counters above plus the vendor tool's logging to file where it has one.
* Record the average and the maximum of each series; compare ON vs OFF for the **game** process
  (3D engine) and for `csl-recorder.exe` (all engines).

### 5.4 Deep trace: GPUView / WPA (only when a gate fails or a result is surprising)

```powershell
wpr -start GPU -filemode          # built-in GPU profile. (untested)
# ... 30 s of the scene with the recorder ON ...
wpr -stop .\runs\N1_C2_ON_trace.etl
```

Open the `.etl` in GPUView (queue packets per engine; look for the recorder's packets delaying the
game's present packets) and in WPA (graph "GPU Utilization (FM)", "DWM frame details"). A finding
is only recorded with the `.etl` attached and the packet / time range written down.

### 5.5 Recorder-reported figures (Q3)

The recorder emits `Status` events over its IPC (`fps_actual`, `frames_dropped`, `buffered_ms`,
`buffered_bytes`, `encode_latency_us`, `encoder`, capture size). Log them once per second during
every ON run (the desktop app already receives them; use its log, or run the recorder under the
same driver as the Linux `recorder_run` tool once a Windows port of that driver exists).
Record the encoder name string the recorder reports, so the vendor and codec are provable from
the log and not from the tester's memory.

`encode_latency_us` is the recorder's own per-frame average, a mean. For the **distribution**
(p95, p99) of encoder latency, a new per-frame histogram has to be added to the recorder. That is
a request to Agent 02 (see the BENCHMARKS.md hotspot list), not something this plan can fake.

## 6. Replay buffer capacity cases (Q5, Q6)

Run C3 (1440p144) and C5 (4K60) for **10 minutes**, replay 150 s and the memory cap as listed
in section 3, and log every second: `buffered_ms`, `buffered_bytes`, `fps_actual`,
`frames_dropped`, private bytes and working set of `csl-recorder.exe`, dedicated VRAM of
`csl-recorder.exe`.

Expected from arithmetic (not measured on Windows; derived from the Linux ring buffer run in
BENCHMARKS.md, which showed resident memory about 1.07x the stored payload): payload is
`bitrate / 8 x buffered seconds`.

| Case | Mean video bitrate | Payload at 150 s | Fits default 1024 MiB cap? |
|---|---|---|---|
| C1 1080p60 | 30 Mbit/s | 536 MiB | yes |
| C1 at its 45 Mbit/s peak | 45 Mbit/s | 805 MiB | yes (this is how the default was sized) |
| C3 1440p144 | 60 to 80 Mbit/s | 1073 to 1431 MiB | **no**: set the cap to 2048 MiB or the buffer shortens |
| C5 4K60 | 80 to 100 Mbit/s | 1431 to 1788 MiB | **no**: same |

**CQP calibration (P-H6 follow-up, T2.67/T2.71).** The desktop's replay-memory estimate (`apps/desktop/src/lib/replayEstimate.ts`) scales the CQP bitrate linearly with width x height x fps from an assumed 40 Mbit/s at 1080p60 QP 20. That gives about 170 Mbit/s for 1440p144 and 160 Mbit/s for 4K60, roughly twice the 60-100 Mbit/s in the table above; real encoders scale sub-linearly, so the UI's suggested caps (3.5 GB / 3.3 GB at 150 s) are likely conservative. Neither figure is measured. In this run, also record the mean and p95 video bitrate of CQP 20 (and CQP 18/23 if time allows) for C1, C3 and C5 on each encoder, and the recorder's private bytes against the cap; Agent 07 then recalibrates the estimate (TASKS F-83).

Pass condition for Q5: after the buffer first holds its configured length, private bytes of the
recorder stay flat (least-squares slope below 1 MiB per 10 min, R^2 reported) and
`buffered_bytes` never exceeds the cap. If the cap is smaller than the payload, the buffer must
shorten gracefully (oldest GOPs evicted first, no crash, no growth); record the achieved
`buffered_ms`. Any `overflow_resets` (a single GOP larger than the cap) is a failure.

Save-clip latency at these settings: trigger a 30 s, 60 s and 150 s save and record the time
from the Save command to `ClipSaved` (the recorder log has both timestamps) with the drive type.
The Linux figures for the muxer alone are in BENCHMARKS.md; the Windows number additionally
includes the real disk and antivirus.

## 7. Results template

Copy one block per matrix row into `docs/perf/results/<date>-<row>.md` and append a summary line
to the BENCHMARKS.md table (date, metric, hardware, settings, method, result). Do not edit past
results; add a new dated block.

```markdown
# <date> <matrix id> <GPU> / <CPU>

Tester: <name>   Plan revision: <git sha of this file>   Recorder build: <csl-recorder version, git sha>
Windows: <edition + build>   Driver: <vendor + version>   HAGS: <on|off>   Game Mode: <on|off>
Power plan: <...>   Display: <WxH @ Hz>   RAM: <GB, MT/s, channels>   Storage (clips): <drive model, NVMe|SATA>
Game / scene: <name, version, map seed, route>   Scene repeatability (two OFF runs, % apart): <x.x>
PresentMon version: <...>   Encoder string reported by the recorder: <...>

## Q1/Q2 frame metrics (median of N runs; range in brackets)
| Case | Cond | N | Avg FPS | 1% low | 0.1% low | p99 frame ms | CV of avg FPS |
|---|---|---|---|---|---|---|---|
| C2 | OFF | 6 | | | | | |
| C2 | ON | 6 | | | | | |
| C2 | ON+SAVE | 3 | | | | | |

FPS loss (ON vs OFF), median: <x.x %>  95 % bootstrap CI of the difference: [<lo>, <hi>] %  Gate: <pass|investigate|fail>
1 % low loss: <x.x %>   p99 frame-time delta: <x.xx ms>

## Q3 recorder-reported
| Case | encoder | fps_actual (min/mean) | frames_dropped | encode_latency_us (mean of means) |

## Q4 GPU engines (game process / csl-recorder.exe), percent, mean and max over the run
| Case | Cond | 3D | Copy | VideoEncode | VideoProcessing | VRAM MiB | GPU W | GPU C |

## Q5/Q6 memory and capacity
| Case | cap | achieved buffered_ms | private bytes at full (MiB) | slope MiB/10 min (R^2) | peak VRAM MiB | overflow_resets | dropped |

## Notes / anomalies / traces attached
```

Statistics rules: report the median and the range of the runs, never only the mean; compute the
FPS loss on the per-condition medians; give a 95 % bootstrap confidence interval of the
difference of medians (10 000 resamples); only claim a gate passed when the upper end of the interval
is below the gate. If the interval straddles the gate, say "inconclusive, more runs needed".

## 8. F-36: UI idle with motion paused (Tauri / WebView2)

Goal: show that the window costs nothing when the player cannot see it, as `apps/desktop/src/lib/motion.ts`
intends (`data-motion="paused"` stops every CSS animation when the window is hidden or minimised).
The Linux numbers in BENCHMARKS.md use headless Chromium and are a **proxy only**; this section
is the real measurement.

Why it needs checking on Windows: motion.ts notes that WebView2 does not reliably report
hidden or minimised Tauri windows through `document.visibilityState`, so the app also watches the
native window state. Whether `data-motion` really flips in the shipped app is part of the test.

### 8.1 Setup *(untested)*

* Install the production NSIS build (not `tauri dev`), signed-in state not required.
* Enable WebView2 remote debugging for the test only, so the attribute can be read:
  `setx WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS "--remote-debugging-port=9222"` (user scope), restart the app,
  open `http://127.0.0.1:9222/json` to find the target, then in `edge://inspect` or any CDP client run
  `document.documentElement.dataset.motion` and `document.getAnimations().filter(a=>a.playState==='running').length`.
  **Remove the variable afterwards**: it must never be set on a machine used for the FPS runs of section 5.
* Counters: `\Process(msedgewebview2*)\% Processor Time`, `\Process(csl-capture*)\% Processor Time`,
  `\GPU Engine(*)\Utilization Percentage` filtered to the WebView2 GPU process id and the app id,
  `\Process(msedgewebview2*)\Private Bytes`. Identify the process tree from the app's pid (children are the WebView2 renderer, GPU, utility processes).

### 8.2 Conditions (10 minutes each, 5 s sampling, ABBA order, game **not** running)

| Id | State | Expected `data-motion` | Running infinite animations |
|---|---|---|---|
| U1 | window visible, home screen, animations on | absent | > 0 (record the count and which) |
| U2 | window visible, OS "Animation effects" off (`prefers-reduced-motion`) | absent | 0 by CSS |
| U3 | window hidden to tray | `paused` | 0 |
| U4 | window minimised | `paused` | 0 |
| U5 | window visible but fully covered by a fullscreen game | record what happens (likely not `paused`) | record |

U5 is a question, not an assumption: a covered window is not hidden to the compositor or to
`document.visibilityState`; if animations keep running the report must say so and propose a
fix (owner Agent 07).

Repeat U1 and U3 on screens that have a live indicator (`/tournament`) as well as home.

### 8.3 Game impact

On matrix rows N1, A1 and I1, run the Q1 procedure (C2 case) with the app **visible** (U1 state, on
a second monitor) and **hidden** (U3). The difference of the two ON conditions is the UI's own FPS
cost; U3 should be indistinguishable from OFF + recorder without a UI.

### 8.4 Pass criteria

* U3 and U4: summed WebView2 + app CPU < 0.5 % of one core, and zero running animations by the
  script above. 3D / compositor engine utilisation of the WebView2 GPU process is 0.0 % when sampled
  once per second for 10 minutes (peaks while the window is being hidden are ignored for the first 10 s).
* The `data-motion` attribute equals `paused` in U3 and U4 on **every** matrix row tested.
* U1 minus U3 is reported as the cost of the visible UI; no gate, informational.

## 9. Order of work for the Windows tester

1. Build and install the signed-off recorder + app build; record the git sha in every result.
2. Do section 8.1 first on the lowest-spec machine: it is the cheapest check and gates the rest.
3. Row N1 (primary): sections 3 to 6, C1 to C5, CPU-bound scene and GPU-bound scene.
4. Rows A1 and I1 the same way.
5. Remaining rows, then S1.
6. Append summary lines to BENCHMARKS.md, store the full result blocks and raw CSV under
   `docs/perf/results/` (raw CSV may be large: keep them as release artefacts and link them),
   and report gate failures to the lead with the owner agent (Agent 02 for the recorder and
   encoder, Agent 03 for audio, Agent 07 for the UI).

## 10. What the Linux benchmarks can and cannot tell you

| Linux measurement (BENCHMARKS.md) | Use it for | Never use it for |
|---|---|---|
| ring buffer push / evict cost, memory per second of video | predicting the CPU and RAM of the ring on Windows (same code), sizing caps (section 6 table) | FPS impact |
| MP4 mux throughput, save latency | upper bound on the muxer's CPU time; the disk part differs on Windows | save latency on a user's PC |
| audio DSP real-time factor | CPU of resample / mix / limit (AAC encoding on Windows is Media Foundation, not measured) | audio thread jitter under game load |
| recorder process soak (dev-synthetic) | leak detection in the pacing / ring / IPC code | encoder, capture or GPU behaviour: none of it runs there |
| desktop UI headless Chromium | bundle size, relative animation cost | WebView2 or Windows compositor cost |

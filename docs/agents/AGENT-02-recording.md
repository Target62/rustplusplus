# Agent 02 — Recording Engine (`crates/csl-capture`)

## 2026-12-06 — T1.02 Recording engine

Worktree `.claude/worktrees/agent-ab20ac8fb7211c7cf`, branch `worktree-agent-ab20ac8fb7211c7cf`.
Commits: `6aae7ee`, `b0706c5`, `7de3f68`, `918dc24`, `83dc76c`, and the commit that adds this report.

### Tasks completed

| # | Deliverable | Status |
|---|---|---|
| 1 | Replay ring buffer: GOP-aligned, bounded by duration and bytes, zero-copy snapshots | Done, tested on Linux |
| 2 | Pure-Rust MP4 muxer: H.264/HEVC plus up to 4 AAC tracks, faststart, co64, ctts, edit lists, atomic `.part` → rename | Done, validated with ffprobe and a full ffmpeg decode |
| 3 | CFR frame pacer (30–240 fps): emits, duplicates or drops frames | Done, tested |
| 4 | IPC framing (u32 LE length + JSON, 1 MiB cap) and protocol server | Done, tested (in-process and against the real binary over stdio) |
| 5 | Engine state machine, capture/saver threads, status, SaveClip with post-roll wait | Done, tested end to end with the dev-only synthetic backend |
| 6 | Windows backend: WGC, D3D11 video processor, Media Foundation encoders, device-removed handling, named pipe with the current user's SID in the ACL, thread priorities, `csl-recorder` binary | Written. **Type-checked and clippy-clean for `x86_64-pc-windows-msvc` only. It has never been linked or run.** |
| 7 | Report, hardware validation checklist, microbenchmarks | This file |

### Files (all under `crates/csl-capture/`)

- `Cargo.toml` adds these dependencies:
  - `bytes`, `anyhow` (binary only), and `tracing-subscriber` (binary only; fmt/std/ansi).
  - Under `cfg(windows)`: `windows` and `windows-core` **0.62.2**.
  - The feature `dev-synthetic` (DEV ONLY).
  - Dev-dependency: `tempfile`.
- Platform-independent sources in `src/`:
  - `lib.rs`, `clock.rs`, `buffer.rs`, `audio.rs`, `pacer.rs`, `ipc.rs`, `server.rs`, `thread_role.rs`
  - `mux/{mod,nal,aac,tests}.rs`
  - `engine/{mod,backend,capture,saver,tests}.rs`
  - `synthetic.rs` (only with `cfg(any(test, feature="dev-synthetic"))`)
  - `testutil.rs` (test only)
- Windows-only sources in `src/win/`:
  - `mod.rs` — `WindowsBackend`
  - `window.rs` — finds the game window and enumerates monitors
  - `d3d.rs` — creates the device and classifies device-removed errors
  - `wgc.rs` — Windows Graphics Capture source
  - `convert.rs` — video processor BGRA → NV12, BT.709 limited range, letterboxed
  - `mf.rs` — MFT encoder
  - `pipe.rs` — named pipe and ACL
- `src/bin/csl-recorder.rs` — the binary. It accepts `--session <id>` (named pipe, Windows) or `--stdio`, plus `--log-level`. With the `dev-synthetic` feature it also accepts `--dev-synthetic-video/-fps/-audio`. Logs go to stderr.
- `tests/recorder_stdio.rs` — spawns the real binary and runs the protocol over stdio.
- The root `Cargo.lock` changed because of the new dependencies. I could not avoid this.

### Tests (Linux, `CARGO_BUILD_JOBS=2`)

```
cargo test -p csl-capture
  lib:            test result: ok. 47 passed; 0 failed; 1 ignored (microbench)
  csl-recorder:   test result: ok. 1 passed
  recorder_stdio: test result: ok. 4 passed
cargo test -p csl-capture --features dev-synthetic   -> same counts, all ok
cargo clippy -p csl-capture --all-targets [--features dev-synthetic] -- -D warnings          -> clean
cargo clippy --target x86_64-pc-windows-msvc -p csl-capture --all-targets [--features dev-synthetic] -- -D warnings -> clean
cargo fmt -> clean
```

The muxer tests use ffmpeg and ffprobe, which are installed here, so none were skipped. They do the following:

- Generate real libx264/libx265/AAC streams:
  - H.264 at 60 fps with 2 audio tracks
  - H.264 at 144 fps with B-frames and 5 tracks
  - H.264 at 240 fps with co64
  - HEVC at 60 fps
- Check the muxed output:
  - Mux them and check track layout, durations, frame counts and edit-list alignment with ffprobe.
  - Fully decode each file with `-v warning -xerror`.
- Verify that a failure leaves no files behind.

Windows-only unit tests compile, but this host cannot run them:
- `mf::tests::{vendor_parsing, output_sizes}`
- `pipe::tests::names_and_sddl`
- the `convert` `fit_rect` test

**What was verified versus only type-checked:**
- **Verified:** everything platform-independent: buffer, muxer, pacer, IPC, server, engine with the synthetic backend, and the binary over stdio.
- **Only type-checked:** all of `src/win/**`, the QPC clock and thread-priority code under `cfg(windows)`, and the binary's named-pipe path.

### Microbenchmarks (Linux)

**Method:** run `cargo test --release -p csl-capture --lib microbench -- --ignored --nocapture` (source: `src/mux/tests.rs::microbench`).

Workload:
- A 1080p144-like H.264 stream at 50 Mbit/s: 43 KB P-frames and a 430 KB IDR every 2 s.
- Two 48 kHz AAC tracks with 512 B frames.
- A 60 s buffer.
- 180 s of interleaved pushes, so most of the time is spent in steady-state eviction.

Then:
- A 30 s snapshot is taken 200 times.
- The snapshot is muxed into a `Vec` and into a temp file (the file path includes fsync and rename).

Host and measurement conditions:
- Shared container: 4 vCPU, load average around 3.8 from other agents. Expect noise.
- Wall clock via `Instant`.
- Three runs:

| Metric | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| Ring push (42 794 packets) | 75 ns/packet | 42 ns | 41 ns |
| Snapshot 30 s of 60 s (4 608 video + 3 000 audio packets) | 255 µs | 173 µs | 183 µs |
| Mux 196 MB to memory | 731 MB/s | 1216 MB/s | 1150 MB/s |
| Mux 196 MB to file (with fsync and rename) | 562 MB/s | 582 MB/s | 678 MB/s |

What this means:
- The buffer lock is held for well under 1 µs per push.
- A snapshot holds the lock for about 0.2 ms, so it cannot stall the capture thread at 240 fps (4.2 ms per frame).
- Muxing a 30 s clip at 50 Mbit/s takes about 0.3 s on this host. Muxing runs on the background saver thread.

### Design decisions

1. **windows 0.62.2**: pinned to the same line as `csl-audio` (Agent 03) so the recorder links a single copy. The latest release was 0.101.0. Upgrade both crates together.
2. **The encoder owns scaling to a fixed output size.**
   - With `Native`, the output is the capture size at start, rounded down to even. With `Fit`, it is aspect-fitted into the requested size.
   - If the game window is resized mid-session, the new frames are letterboxed through the D3D11 video processor. The encoder is not reconfigured.
   - As a result, the codec config only changes when the session restarts.
3. **The ring buffer stores the codec config.**
   - It parses the SPS from each keyframe.
   - If the config changes, buffered video is discarded so a clip can never mix SPS.
4. **A missing game window means `WaitingForTarget`, not desktop capture.**
   - This is for privacy: we never silently record the desktop.
   - The engine retries every 1 s.
   - Monitor capture is used only when `CaptureTarget::Monitor` is configured. As a fallback, it is also used when `CreateForWindow` fails on a window that exists.
5. **SaveClip is Acked at once and then waits** until the end of the range is buffered (up to the end plus 3 s of grace). The result arrives as `ClipSaved` or `ClipFailed`. Ranges older than the buffer fail with `RangeNotBuffered`.
6. **`frames_dropped`** is the sum of:
   - pacer slots that were skipped
   - packets the ring rejected
   - frames the encoder dropped under back-pressure (`VideoEncoder::dropped_frames`)
7. **Encoder selection:**
   - Hardware MFTs are listed with `MFTEnumEx(HARDWARE|SORTANDFILTER)` and ordered: the requested vendor first, then the capture GPU's vendor, then the rest.
   - The software MFT is the last fallback.
   - A hardware MFT must be D3D11-aware. It gets frames zero-copy through `MFCreateDXGISurfaceBuffer` on an NV12 pool of 8 textures. At most 7 frames can be in flight; beyond that a frame is dropped and counted.
   - The software MFT receives a staging copy in system memory.
8. **Rate control** goes through `ICodecAPI`:
   - CBR, PeakConstrainedVBR, or Quality+QP for CQP.
   - GOP = fps × keyframe interval.
   - B-frames are disabled and low-latency mode is on.
   - A forced IDR uses `CODECAPI_AVEncVideoForceKeyFrame`. If the encoder drops a frame that carried a forced IDR, the request is repeated on the next frame.
9. **Device removal:**
   - Errors are classified as `DeviceRemoved` from the error HRESULT or from `GetDeviceRemovedReason`.
   - The capture thread then tears down and reopens the source, encoder and device after 2 s. These errors are transient.
   - Already-buffered video stays usable until the new keyframe's config differs.
10. **Named pipe:**
    - DACL `D:P(A;;GA;;;<current user SID>)`, plus `PIPE_REJECT_REMOTE_CLIENTS` and `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a pre-created squatter pipe makes startup fail.
    - The session id is restricted to `[A-Za-z0-9_-]{1,64}`.
    - Overlapped I/O lets reads and writes run at the same time on one handle.
11. **Thread priorities:**
    - Capture thread: ABOVE_NORMAL plus MMCSS "Capture".
    - Saver thread: `THREAD_MODE_BACKGROUND_BEGIN`, which also lowers its I/O priority.
    - Engine thread: normal.
    - Process DPI awareness is set to per-monitor v2.
12. **AV1** is rejected with `EncoderUnavailable` because the muxer has no `av01` support yet.
13. **Safety:**
    - No game-process access beyond `PROCESS_QUERY_LIMITED_INFORMATION` to read the executable name.
    - No hooks, injection or memory reads.
    - Every `unsafe` block has a `// SAFETY:` comment.
    - `unsafe` appears only in `win/**` and in the `cfg(windows)` FFI sections of `clock.rs` (QPC) and `thread_role.rs`.

### Hardware validation checklist (must be run on Windows; nothing here was executed)

Run `csl-recorder --session test` under the supervisor, or a small pipe client. Use Rust in borderless windowed mode, then in exclusive fullscreen. Do every step on each of **NVIDIA (NVENC)**, **AMD (AMF)** and **Intel (Quick Sync, iGPU)**, and on one hybrid laptop where the iGPU drives the display and the dGPU renders.

1. Build `cargo build --release -p csl-recorder` on MSVC. Startup logs show the adapter that drives the game's monitor and the chosen encoder, e.g. "NVIDIA H.264 Encoder MFT (hardware)".
2. `StartBuffer` while Rust is not running gives `WaitingForTarget`. Launch Rust and confirm the state becomes `Buffering` within about 1 s and `target_process` is `RustClient.exe`.
3. Make a 60 s save at 1080p and 1440p, at 60, 144 and 240 fps. Check each clip:
   - ffprobe shows the right fps, size, profile High (H.264) or Main (HEVC), BT.709 limited.
   - The colours look right next to a screenshot: no washed-out or crushed blacks.
4. Confirm `fps_actual` matches the setting, and that `frames_dropped` stays below 0.1 % during a 10-minute session.
5. Record `encode_latency_us`. Expect under 5 ms for hardware encoders.
6. Run CBR, VBR and CQP at 20, 50 and 80 Mbit/s and compare the measured `VideoInfo.bitrate_kbps` with the target. Repeat with HEVC.
7. With `EncoderPreference::Nvidia` on an AMD machine, expect a warning and an AMF fallback. With `Software`, the Microsoft MFT should be used and fps should stay at or below 60.
8. Resize or alt-tab between windowed and fullscreen during capture. The clip must stay decodable, with the new size letterboxed and no codec change.
9. Minimise the game and restore it. Close the game: expect `WaitingForTarget`, and the buffer must still be saveable.
10. Device loss:
    - Use `dxcap -forcetdr`, or disable and re-enable the GPU driver.
    - Expect a `DeviceRemoved` status error, recovery within about 3 s, and an existing buffer that can still be saved.
    - Also try a driver update while capturing.
11. Multi-monitor: with the game on the secondary monitor, the device must be created on that monitor's adapter. Also test `CaptureTarget::Monitor{index}`.
12. Pipe security:
    - A second user, or a non-elevated process of another user, cannot open the pipe (access denied).
    - A second `csl-recorder` with the same session fails to start.
13. Measure the game FPS impact (PresentMon, 3 × 2 min) with buffering off and on. Target: under 3 % at 1440p144. Record GPU encoder utilisation in Task Manager.
14. Leave the recorder buffering for 2 h. Check that memory stays flat at the buffer size plus about 100 MB, and that handle and GDI counts stay flat.
15. Check the MMCSS registration in the logs: `capture thread priority` raises no warnings.
16. Confirm that a cursor shows only when `capture_cursor` is set, and that no yellow WGC border appears on Windows 11 (`IsBorderRequired=false` honoured).

### Performance notes for Agent 10

- Ring push is about 40–75 ns per packet. A snapshot is about 0.2 ms for 30 s at 144 fps. Muxing runs at roughly 0.55–0.68 GB/s to file on this container.
- Encoding is zero-copy GPU → GPU on hardware MFTs. The only CPU copies are:
  - the encoded bitstream, once out of the MFT
  - the software-fallback path (a full NV12 readback)
- Untested assumptions:
  - The capture thread polls asynchronous MFT events with 1 ms sleeps for at most 30 ms when the encoder applies back-pressure. If profiling shows CPU wake-ups, switch to `BeginGetEvent` with a callback.
  - WGC frame pool: 2 buffers, free-threaded. Every frame is copied into one of 3 rotating BGRA textures so the pool frame is released immediately.

### Contract change requests

None. All new types are local to `csl-capture`. The audio interface agreed with Agent 03 (`EncodedAudioFrame`, `AudioTrackConfig`, `AudioFeed`) lives in `csl_capture::audio`.

### Dependencies on other agents

- **Agent 03 (audio):** implement `csl_capture::audio::AudioFeed` on top of `csl-audio`. Push `EncodedAudioFrame`s (raw AAC without ADTS, timestamps in µs on the shared clock `(qpc as i128 * 1_000_000 / freq as i128) as i64`) into the given `AudioSink`. Then return a `Box<dyn AudioFeed>` from `WindowsBackend::open_audio`, which currently returns `None` (P2).
- **Agent 07 (desktop core / supervisor):**
  - Launch `csl-recorder --session <id>` and connect to `\\.\pipe\csl-capture-recorder-<id>`. A short retry loop is needed until the pipe exists.
  - Send `Configure` before `StartBuffer`.
  - Treat stdout as unused in pipe mode. Capture stderr for logs; `CSL_RECORDER_LOG` or `--log-level` sets verbosity.
  - Exit code: 0 for `Shutdown` or peer closed, 1 for a protocol or start failure, 2 for usage errors.
- **Lead:** `Cargo.lock` changed (windows 0.62.2, anyhow, tracing-subscriber), and a release build of `csl-recorder` is needed for the installer.

### Outstanding issues and risks

1. **Nothing in `src/win/**` has run.** Expect fixes during hardware validation. Specific risks:
   - MFT attribute behaviour differs by vendor (`MF_SA_D3D11_AWARE`, `MF_LOW_LATENCY`, `GetOutputStreamInfo` sizes).
   - Some async MFTs might not publish `MF_MT_MPEG_SEQUENCE_HEADER`. The engine then parses the SPS from the first IDR, which is already handled.
2. **AAC encoder priming and delay** are not compensated: no `elst` media_time for audio and no `sgpd`/`sbgp` roll. This may add about 21 ms of A/V offset at the start of a clip.
3. AV1 is unsupported (muxer).
4. If the encoder runs more than 7 frames behind, frames are dropped and counted rather than blocking the capture thread. This is by design but needs tuning on hardware.
5. The QPC-µs clock is used directly as the MF sample time. This is fine for 64-bit hns, but some MFTs may assume timestamps start near 0. If an encoder misbehaves, rebase pts at session start.
6. There is no audio on Windows until Agent 03's adapter lands.
7. The `windows` crate is pinned at 0.62.x (see decision 1).

### Recommended next steps

1. Run the hardware validation checklist on NVIDIA, AMD and Intel.
2. Wire in the Agent 03 audio feed.
3. Add AAC priming edit lists.
4. Add the Windows CI job: `cargo test` on `windows-latest` runs the Windows-only unit tests, though WGC and MF need a GPU runner.
5. Fuzz `ipc::FrameReader` and `mux::nal` with cargo-fuzz.

## 2026-12-06 — T2.1a Recorder ↔ audio integration, ADR-0013, crash handling

Branch `worktree-agent-a8e8b06e3897b8570`. Commits: `2ababdd` (audio), `fc2499b` (capture adapter, priming, remux), `77dbebb` (end-to-end A/V test), `16966da` (crash handling, encoder list, Windows test hygiene), plus this report.

### Tasks completed

1. **AudioFeed adapter.** `csl_capture::audio::CslAudioFeed` wraps `csl_audio::AudioEngine`.
   - A pump thread moves `EncodedAudioFrame`s into the replay buffer.
   - Track order is Mix, Game, Voice, Microphone, for enabled sources only.
   - `Configure`, `StartBuffer` and `StopBuffer` drive the feed. A `Configure` that changes only volumes or `include_voice_in_mix` goes to `AudioFeed::update` (`csl_audio::requires_restart` decides) with no restart. Audio-only and replay-limit changes no longer restart video.
   - A lost device is reported as a recoverable `RecorderEvent::Error{AudioDeviceLost}` while video keeps buffering.
   - `WindowsBackend::open_audio` returns `CslAudioFeed::windows(game_exe)`.
2. **AAC priming.**
   - `AudioTrackConfig.priming_samples` comes from the encoder (`AacEncoderInfo`; MF assumes 1024).
   - The muxer's audio `elst` uses `media_time = pre_roll + lead-in`, where `pre_roll = max(priming, 1024)`.
   - Replay snapshots keep one pre-roll AU before the clip start.
3. **ADR-0013 in the mixer.**
   - Voice and Mic are mixed only when `include_voice_in_mix` is set, and that flag can change live.
   - A separate track exists only when its source is enabled.
   - A source that is in neither the Mix nor a separate track is not captured at all.
4. **`csl_capture::mux::remux_without_roles(src, dst, drop) -> Result<RemuxInfo, MuxError>`.**
   - Rewrites `moov` and copies chunks, so samples are bit-exact.
   - Output is faststart, written to `.part`, fsynced, then renamed. Works in place (`src == dst`).
   - Keeps the source's `stco`/`co64` width and switches to `co64` if the file grows past 4 GiB.
   - If the Mix track is dropped, the first remaining audio track becomes the default.
5. **`RecorderStatus.audio`.** One entry per source plus Mix, with interval peak/RMS, drift and connected state. The engine polls it every 250 ms in its existing tick; there is no extra thread.
6. **Listing helpers.**
   - `csl_capture::list_encoders()` uses MFTEnumEx for H.264 and HEVC, hardware first, one entry per CLSID, with vendor from the PCI id or "Microsoft".
   - `csl_audio::list_devices()` returns the contract types.
   - Both return an empty Vec off Windows.
7. **Crash handling (F-13c).**
   - Panic hook (`csl_capture::crash`):
     - On a panic in any thread, writes `crash-<unix_ms>-<pid>.json` with build, OS, thread, message, location, backtrace and the last `RecorderStatus` (recorded by the IPC writer).
     - Then exits with code 3.
   - Windows (`win::crash`):
     - `SetUnhandledExceptionFilter` wakes a pre-started dumper thread, which writes `MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory`.
     - The process then calls `TerminateProcess` with the exception code, e.g. `0xC0000005`.
   - Folder: `%LOCALAPPDATA%\CSL Capture\crashes\`, overridable with `$CSL_CRASH_DIR`. It is rotated to 10 files / 100 MB.
   - `crash::classify_exit` / `ExitKind` map exit codes as follows; Panic, NativeCrash, Failure and Killed should restart with backoff:

     | Exit code | `ExitKind` |
     |---|---|
     | 0 | Clean |
     | 1 | Failure |
     | 2 | Usage |
     | 3 | Panic |
     | ≥ `0xC0000000` | NativeCrash |
     | anything else, or a signal | Killed |
   - `build.rs` embeds an optional VERSIONINFO resource. It runs only on a Windows host with MSVC and `rc.exe` (from `RC`, PATH or the Windows Kits folder). On other hosts it does nothing; on Windows without `rc.exe` it prints a warning.
   - DEV ONLY: `--dev-crash panic|native[:ms]` (feature `dev-synthetic`).
8. **Windows test hygiene.** These tests print `SKIP <test>: <reason>` instead of failing when hardware is missing:
   - D3D device
   - WGC → MF keyframe
   - `list_encoders`
   - MF AAC encoder (one AU per block, ASC)
   - WASAPI endpoints
9. **F-03a.** Both crates now use `windows = "0.62.2"` and `windows-core = "0.62.2"`, and the lock file has a single `windows 0.62.2`.

### Tests (Linux, `CARGO_BUILD_JOBS=2`): all green

- `cargo fmt --all --check`: passes.
- `cargo clippy -p csl-capture -p csl-audio --all-targets -- -D warnings`: clean, with and without `dev-synthetic`.
- The same clippy with `--target x86_64-pc-windows-msvc`: clean, with and without `dev-synthetic`.
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets`: passes.
- `cargo check --workspace --all-targets`: passes.
- `cargo test -p csl-capture --features dev-synthetic`: lib 55 passed (1 ignored, microbench), bin 1, `recorder_stdio` 5.
- `cargo test -p csl-audio`: 48 passed (1 ignored).

New tests that prove the deliverables:
- **`engine::tests::audio_pipeline_end_to_end_alignment`.** Synthetic sources on the capture clock run through the real csl-audio pipeline (sync, resample, mix, limiter, timestamps), with ffmpeg AAC as a test-only encoder, then the replay buffer, then the muxer. It checks:
  - The MP4 has Video, Mix, Game and Voice tracks.
  - ffprobe start of each audio track is within 1 AAC frame of video, and its end within 1 AAC frame + 1 video frame.
  - Capture-clock clicks decode within 1 ms of their true time.
  - Voice is absent from the Mix (RMS < 0.003).
  - A live volume `Configure` causes no restart.
  - `AudioDeviceLost` is recoverable while fps stays above 30.
  - Meters are cleared on stop.
  - It passed 3 repeated runs.
- **`mux::tests::aac_priming_is_trimmed_by_the_edit_list`.** Uses ffmpeg AAC at offsets 0, +250 ms and −300 ms. It checks the `elst` media_time, ffprobe `start_time` within 1 ms, duration within 1 AAC frame, and a click decoding within 0.5 ms.
- **`mux::tests::remux_*`.** Covers dropping tracks bit-exactly (framemd5) for both `stco` and `co64`, in-place remux, a no-op remux being byte-identical, and that garbage or truncated input gives `InvalidMp4` and leaves no files.
- **csl-audio tests.**
  - `adr0013_voice_and_mic_are_kept_out_of_the_mix_by_default`: live opt-in changes the Mix from 0.1 to 0.6.
  - `adr0013_track_layout_and_capture_set`.
  - `restart_classification`.
- **`crash::tests` and `recorder_stdio`.**
  - Covers exit classification and report rotation.
  - A real `csl-recorder --dev-crash panic:1500` exits with 3 and writes a JSON report containing the last status.
  - Clean, protocol-error and usage exits are classified correctly and leave no crash files.

### Verified vs type-checked only

- **Verified on Linux:**
  - The adapter, engine lifecycle, mixer rules (ADR-0013), meters, priming and edit lists, remux, panic reports and exit codes.
  - This work used the real csl-audio DSP with synthetic sources and ffmpeg AAC.
- **Type-checked only (never run):**
  - `CslAudioFeed::windows` (WASAPI + MF AAC).
  - The MF AAC first-output/priming log, `list_encoders`, `list_devices` on Windows, the minidump writer, `RtlGetVersion`, the version resource, and all Windows hardware tests.

### Design decisions

1. **Priming convention.**
   - The pts of AU k is the capture time of timeline sample `k·1024 − priming`, so AU 0 starts before the epoch.
   - The muxer trims `pre_roll = max(priming, 1024)` samples plus the lead-in with `elst`. One extra AU of MDCT pre-roll is always kept in snapshots.
   - The MF AAC MFT's 1024-sample delay is assumed. csl-audio now logs the first output's sample time and warns if the AU count ≠ the block count, so hardware runs can confirm it.
2. **Audio restarts clear the ring's audio**, so tracks stay gap-free. A clip spanning an audio restart (device-set change, `StopBuffer`/`StartBuffer`) has audio only from the restart. Video is unaffected.
3. **Panics are fail-fast.** The recorder is a supervised child (ADR-0002), and exiting with 3 after any thread panics is safer than running with a dead pump or engine thread.
4. **Native crash path.**
   - The dumper thread is used because the crashing thread may have overflowed its stack.
   - `TerminateProcess` from the filter avoids SEH unwinding through Rust frames.
   - `__fastfail` and `abort()` are not caught in-process; WER LocalDumps (design option A) is needed for those.
5. **Crash folder name.** It is `crashes` as the task asked. `docs/release/crash-reporting.md` says `crashdumps`; the doc should be aligned (Agent 13 / lead).
6. **`Cargo.lock`.** It gained one line: the `csl-capture → csl-audio` edge. Adding the dependency requires this, even though the lock file is outside my ownership. No new external crates; only `windows` features were added.

### Dependencies on other agents

- **Agent 07 (desktop supervisor):**
  - Use `csl_capture::crash::classify_exit(status.code())`:
    - Restart with backoff on `should_restart()`.
    - On `is_crash()`, show "recorder stopped unexpectedly" and link to `crash_dir()`.
    - Do not restart on Usage or Clean.
  - Exit codes are listed above; 1 and 2 are unchanged from T1.02.
  - `remux_without_roles` has the agreed signature. Call it off the UI thread; it copies the whole file.
  - `list_encoders()` and `csl_audio::list_devices()` are ready for the Settings UI.
- **Agent 13 / lead:**
  - Align the crash folder name in `docs/release/crash-reporting.md` (`crashes`).
  - Consider a Windows CI job running `cargo test -p csl-capture -p csl-audio --features csl-capture/dev-synthetic`. Hardware tests skip cleanly on runners without a GPU.
  - Release builds want `rc.exe` on PATH (or `RC`) so the version resource is embedded.

### Windows hardware checklist (additions; run with the T1.02 list above)

17. **Priming click test.** Play a click track in game audio and save a clip. In Audacity, the click must sit within ±1 ms of the matching video frame (a screen flash synced to the click).
    - Check the `first AAC output` log line, which gives `first_sample_time_hns` and the assumed priming.
    - Confirm the log shows no "AU count ≠ block count" warning.
    - If MF reports a different delay, set it in `AacEncoderInfo.priming_samples`.
18. **A/V clap test.** Clap on camera/mic, or use an in-game gunshot with a muzzle flash, on NVIDIA, AMD and Intel. The offset must be under 1 video frame at 60 and 144 fps, for each track (Mix, Game, Voice, Mic).
19. **ADR-0013.** With Discord voice and mic enabled and `include_voice_in_mix = false`, the Mix track must contain no voice. Toggling it live must take effect without a buffer restart (`buffered_ms` keeps growing).
20. **Device loss.** Unplug a USB headset or mic while buffering. Expect:
    - a recoverable `AudioDeviceLost`;
    - video unaffected;
    - the meter shows `connected = false`, then recovers on replug.
21. **Meters.** `RecorderStatus.audio` updates about 4 times a second and peaks follow the game volume. With CPU usage of the recorder process unchanged, there is no extra wake-up thread.
22. **Remux.** Drop Voice/Mic from a saved clip with `remux_without_roles`. Check that:
    - the file plays in Windows Media Player and VLC;
    - the Mix track is the default;
    - the result works on a clip larger than 4 GiB (`co64`).
23. **Listing helpers.**
    - `list_encoders()` shows NVENC, AMF or QSV as hardware with the right vendor, plus "H264 Encoder MFT" (Microsoft, software).
    - `list_devices()` matches the Sound control panel, including the default flags.
24. **Minidump.** Run `csl-recorder --stdio --dev-crash native:500` (dev build). Then:
    - The exit code must be `0xC0000005` and a `crash-*.dmp` must appear under `%LOCALAPPDATA%\CSL Capture\crashes`.
    - The dump must open in WinDbg with the `csl-dev-crash` thread stack.
    - It must be under 64 MB.
    - Repeat with `panic:500`: expect exit code 3 and a JSON report.
25. **Version resource.** In Explorer → Properties → Details, `csl-recorder.exe` must show "CSL Capture recorder" with the crate version. In a build without `rc.exe`, check that the warning is printed and the build still succeeds.
26. **Windows unit tests.** Run `cargo test -p csl-capture -p csl-audio --features csl-capture/dev-synthetic` on a GPU machine: no `SKIP` lines should appear. Then run on a VM without a GPU or audio: only `SKIP` lines and no failures.

### Outstanding issues and risks

1. The MF AAC priming of 1024 samples is assumed (checklist item 17).
2. Audio from before an audio restart is dropped from the replay buffer (decision 2).
3. In-process minidumps cannot catch fastfail or abort, and can fail on a badly corrupted heap. An out-of-process handler (crash-reporting doc, option B note) is the robust follow-up.
4. Crash reports contain local paths (backtrace source paths, crash dir). Scrubbing is needed before any opt-in upload (Agent 08/11).

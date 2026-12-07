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

## 2026-12-07 — T2.13b Security round 2 (SEC-201, SEC-205, SEC-206/SEC-011, SEC-212, SEC-019), F-44, alignment test under load

Branch base: merged `claude/csl-capture-multi-agent-9c4sq9` (fast-forward to b62f97a). Commits:

| Commit | Summary |
|---|---|
| ab05c84 | contracts: `AudioTrackInfo.sources` (SEC-201) and local path rules (SEC-206) |
| 9dbd387 | audio: stamp encoded frames with their sources (SEC-201), F-44, SEC-019 |
| 6bb60f1 | capture: self-describing Mix track and fail-closed remux (SEC-201, SEC-212) |
| 2e76b43 | capture: confine SaveClip output paths (SEC-206/SEC-011) |
| 94993bd | capture: find the game window without opening the game process (SEC-019) |
| 015a5df | capture: verify the recorder pipe client and add `--clips-root` (SEC-205) |
| 6c44016 | contracts: ADR-0013 amendment for the self-describing Mix (SEC-201) |
| 4b12b7a | audio: give the F-44 threaded test a hang-only deadline |
| bc8650d | capture: wait for audio before saving; load-robust alignment test |

### Tasks completed

**SEC-201 (pilot blocker): the Mix says what it contains, and a missing answer fails closed.**
- *Contract (additive):* `AudioTrackInfo.sources: Option<Vec<AudioRole>>`.
  - It is skipped when `None` and defaults to `None`, so old JSON still parses. Lists are canonicalised on deserialise; a list that contains `mix` reads as `None`.
  - `None` on a Mix means "may contain Game, Voice and Microphone". `None` on a separate track means that track's own role.
  - Helpers: `AudioTrackInfo::may_contain(role)`, `may_contain_private_audio()`, the free function `tracks_may_contain_private_audio(&[AudioTrackInfo])`, `AudioRole::SOURCES` and `AudioRole::is_private()`.
- *Truthful stamping (csl-audio):*
  - Every `EncodedAudioFrame` carries a 1-byte `SourceSet` (no allocation per frame).
  - The Mix stamp is the union of the sources mixed into the last 8 blocks. This covers encoder delay and MDCT overlap. If the encoder delay is longer than that, the stamp falls back to "everything mixed since start" and a warning is logged.
  - The stamp is not sticky: once voice has left the overlap window, the Mix is stamped Game again.
  - Separate tracks are stamped with their own role.
- *Recorder:*
  - `EncodedPacket.sources` flows into the muxer.
  - `MuxSummary.audio_sources` is the union per track over the clip, and `ClipSaved.audio_tracks[i].sources` is set from it.
  - The MP4 `hdlr` names record the same thing:
    - `Mix (Game)`, `Mix (Game + Voice)`, `Mix (Game + Voice + Microphone)` or `Mix (none)`;
    - `Game`, `Voice` or `Microphone` for separate tracks;
    - a bare `Mix` (older files) means unknown content.
  - The dev synthetic feed stamps what the real engine would.
- Golden fixtures regenerated: 10 updated, 2 added (`clip/audio_track_info_mix_with_voice`, `clip/audio_track_info_mix_legacy`). The proptest generator now covers `sources`.
- The ADR-0013 amendment is in DECISIONS.md.

**SEC-212 (fail-closed remux).**
- `remux_audio(src, dst, &RemuxOptions { drop, keep_unidentified_audio })` removes:
  - every track that *may* carry a dropped role: a voice-carrying Mix, a legacy bare `Mix`, a Mix with unknown sources;
  - every unidentified audio track, unless `keep_unidentified_audio` is set.
- `remux_without_roles` is that call with `keep_unidentified_audio = false`.
- `probe_audio_tracks(path)` classifies a file without writing it.
- `RemuxInfo.audio_tracks` (`AudioTrackLayout { track_id, role, sources, handler_name }`) describes what was kept.
- Tests:
  - `mux::tests::remux_fails_closed_on_voice_in_mix_legacy_and_unidentified_tracks`;
  - the live opt-in section of `engine::tests::audio_pipeline_end_to_end_alignment`: a clip spanning a live "include voice in mix" switch reports `Mix (Game + Voice)` and the remux drops Mix and Voice.

**SEC-206 / SEC-011 (SaveClip paths are untrusted).**
- *Lexical checks:* `csl_contracts::paths::check_clip_file` / `check_local_dir`, with a Windows and a Posix flavour. The Windows flavour:
  - requires the `X:\` form;
  - rejects UNC paths (`\\`, `//`, mixed-slash forms) and device paths (`\\?\`, `\\.\`, `\??\`);
  - rejects relative paths, `..`, the characters `<>:"|?*`, control characters, a trailing dot or space, and DOS device names (CON, NUL, COM1, CONIN$ and so on);
  - rejects targets that are not `.mp4`, and paths over 1024 bytes.
- *Recorder (`engine::output::OutputPolicy`):* the lexical check, then:
  - the drive must be local (`GetDriveTypeW` FIXED, REMOVABLE or RAMDISK; a mapped share is refused without being contacted);
  - the path must be inside the clips root (lexical prefix check, then canonical containment, with no symlink or junction below the root);
  - the target must not already exist.
- *Writes:* the muxer creates `.part` fresh and renames it into place with `rename_no_replace` (Windows `MoveFileExW` without `REPLACE_EXISTING`; Linux `hard_link` + remove). An existing clip is never replaced.
- *CLI:* `csl-recorder --clips-root <dir>` sets the root.
  - An unsafe root exits with code 2 (usage).
  - Without a root, a warning is logged and only the lexical, drive and no-overwrite checks apply.
- `AppSettings::validate` now applies the same lexical rules to `clips.output_dir`.
- `sec2_206_unc_or_device_clips_folder_is_rejected` is un-ignored and passes.
- New tests:
  - `engine::tests::clips_root_confines_save_clip_targets`;
  - the invalid-target cases in `end_to_end_buffer_and_save` (UNC, `//`, `\\?\`, `.exe`, existing file);
  - `engine::output::tests::*`;
  - `recorder_stdio::clips_root_confines_save_clip` (real binary).

**SEC-205 (recorder named pipe).**
- *DACL:* tightened from `D:P(A;;GA;;;<user SID>)` to `D:P(A;;GRGW;;;<user SID>)`.
  - Clients keep exactly the read/write access a duplex open asks for; `WRITE_DAC`, `WRITE_OWNER` and `DELETE` are no longer granted.
  - The DACL is still protected, there is still only one instance, and remote clients are still rejected.
- *Peer verification after each connect (`win::pipe` + `peer::verify`):*
  - the client PID (`GetNamedPipeClientProcessId`) must equal the supervisor PID, which is `--parent-pid <pid>` or, if that is absent, the recorder's actual parent from a Toolhelp snapshot;
  - the client session (`GetNamedPipeClientSessionId`) must equal the recorder's (`GetNamedPipeServerSessionId`);
  - the client process must have been created no later than the recorder (`GetProcessTimes` on a `PROCESS_QUERY_LIMITED_INFORMATION` handle to the client, which is the desktop app and never the game). This rejects PID reuse.
- A refused client is disconnected and the pipe listens again; after 3 refusals startup fails. Any fact that cannot be read counts as a refusal.
- The decision logic is in `crates/csl-capture/src/peer.rs` and is unit-tested on Linux. The Windows code is behind `cfg(windows)`, with a `// SAFETY:` comment on every block.

**SEC-019 (minimal process rights).**
- *csl-audio:* `ProcessWatch` (`OpenProcess(SYNCHRONIZE)` on the process-loopback target) is replaced by `TargetWatch { pid }`. Target exit or replacement is detected from Toolhelp snapshots, so no handle to the game or the voice app is opened.
- *csl-capture:* `window::find_game_window` maps PIDs to executable names with one Toolhelp snapshot per lookup. It replaced `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` per window.
- Process handles the recorder now opens:
  - its own process token (`TOKEN_QUERY`), to build the pipe SDDL;
  - `PROCESS_QUERY_LIMITED_INFORMATION` on its pipe client (SEC-205);
  - none on the game.
- Documented in `win/mod.rs`, `win/window.rs` and `csl-audio/src/win/process.rs`.

**F-44 (`csl-audio engine::tests::threaded_engine_runs_live_volume_and_stops`).**
- The test no longer uses fixed sleeps or frame counts. It polls conditions (5 ms polls) through phases:
  1. steady meters;
  2. at least 10 loud Mix frames;
  3. after `set_volumes`, the last 5 Mix frames are silent;
  4. all sources active with latency under 500 ms;
  5. after stop, flush received, `dropped == 0`, contiguous Mix pts, Mix sources = all three, and separate tracks carrying only their own role.
- The test takes the frame receiver with `take_frames()`, using a 65,536-frame queue.
- The deadline exists only to catch a real hang. It is now 180 s: the slowest passing run took 54 s (see the results below).

**Lead follow-up: `csl-capture engine::tests::audio_pipeline_end_to_end_alignment` under load.**
- *Root cause, from packet dumps under load:*
  - With a load average around 15, the saver saved as soon as the video covered the clip end. Audio reaches the replay buffer later (150 ms mixing deadline plus AAC encode), so clips lost up to about 0.5 s of audio at the end ("Mix: end 2.731 vs video 2.95"). This affects real clips under load, not only the test.
  - ffprobe's per-stream `start_time + duration` double-counts the edit-list offset when audio starts slightly after video. Agent 10's "end 3.007 vs 2.967" is this artefact.
- *Product fix:*
  - The saver now also waits until every configured audio track covers the clip end (`ReplayBuffer::audio_end_us`).
  - The wait is bounded at 1.5 s after the video is ready, so a stalled audio pipeline cannot hold a save, and it still respects the existing 3 s `END_GRACE_US`.
  - A warning is logged if audio does not catch up.
- *Test changes:*
  - The clip range is chosen after the meters show all sources flowing, plus one GOP. The test waits on the capture clock instead of sleeping.
  - The SEC-201 second clip is likewise anchored on the switch time.
  - Alignment is asserted from `ffprobe -show_packets`:
    - each AAC track is one gap-free run;
    - a pre-roll frame is present;
    - the frame covering the first video frame starts at or before it;
    - the last AAC frame starts before the video end and ends within one AAC frame after it.
  - The exact-time click check (±1 ms) is unchanged.
  - The `fps_actual > 30` check after device loss became `> 0`. That check is about "video continues", not throughput.
- **P-H4** (per-frame encode latency histogram in RecorderStatus) was not done. It is optional, and it needs a contract field plus encoder-thread plumbing, which did not fit in this task. It is left for later.

### Files created / modified
- Created:
  - `crates/csl-contracts/src/paths.rs`
  - `crates/csl-audio/src/sources.rs`
  - `crates/csl-capture/src/{peer.rs, fsutil.rs, engine/output.rs, mux/handler.rs, win/fs.rs}`
  - `tests/integration/fixtures/contracts/clip/audio_track_info_mix_{with_voice,legacy}.json`
- Modified:
  - `crates/csl-contracts/src/{clip.rs, lib.rs, settings.rs}`
  - `crates/csl-audio/src/{aac.rs, engine.rs, lib.rs, win/capture.rs, win/process.rs}`
  - `crates/csl-capture/{Cargo.toml (features Win32_System_Diagnostics_ToolHelp, Win32_System_WindowsProgramming), src/audio.rs, src/bin/csl-recorder.rs, src/buffer.rs, src/engine/{mod.rs, saver.rs, tests.rs}, src/lib.rs, src/mux/{mod.rs, remux.rs, tests.rs}, src/server.rs, src/synthetic.rs, src/testutil.rs, src/win/{mf.rs, mod.rs, pipe.rs, window.rs}, tests/recorder_stdio.rs}`
  - `tests/integration/src/contract_cases.rs`
  - `tests/integration/tests/{contract_props.rs, security_round2.rs}`
  - 10 regenerated fixtures under `tests/integration/fixtures/contracts/`
  - `DECISIONS.md` (ADR-0013 amendment)

### Tests performed and results (Linux dev container, 4 cores, shared with other agents; load average 11–19)
- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: `Finished dev profile` (0 warnings).
- `cargo test --workspace` with `CSL_DATABASE_URL`/`CSL_QA_DATABASE_URL=postgres://postgres:postgres@localhost:5432/csl_test` (PG 16 running):
  - exit 0;
  - 54 suites, **533 passed, 0 failed, 8 ignored**;
  - this includes `security_round2`: `sec2_201_mix_with_voice_or_unknown_mix_counts_as_private ... ok`, `sec2_206_unc_or_device_clips_folder_is_rejected ... ok`.
- `cargo test -p csl-capture --features dev-synthetic`:
  - `test result: ok. 62 passed; 0 failed; 1 ignored` (lib);
  - `ok. 1 passed` (bin args);
  - `ok. 6 passed` (`recorder_stdio`).
- `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets`: `Finished`. Windows-target clippy `-D warnings` is clean for both crates, with and without `dev-synthetic`.
- `cd apps/desktop/src-tauri && cargo check`: `Finished` (exit 0).
- `cd apps/desktop/src-tauri && cargo check --tests`: **2 errors** (missing `sources`). The exact fixes are listed under "Dependencies on other agents". `apps/desktop` was not edited.
- `apps/admin`: `pnpm test` gives 15 files and 181 tests passed. The admin contract tests read the regenerated fixtures.
- `apps/desktop`: `pnpm typecheck` OK; `pnpm test` gives 14 files and 142 tests passed.
- **F-44 stress:** 30 sequential runs of `engine::tests::threaded_engine_runs_live_volume_and_stops` while 4 busy-loop hogs (one per core) and the rest of the csl-audio suite ran in a loop, plus other agents' builds.
  - First run (60 s deadline): `30/30 passed, 0 failed; mean 4814 ms, max 54441 ms`.
  - After the deadline change: `30/30 passed, 0 failed; mean 5458 ms, max 35629 ms`.
- **Alignment stress:** 30 runs of `engine::tests::audio_pipeline_end_to_end_alignment` under the same load.
  - Before the fix: 7/10 passed. Failures were "Mix (Game): end 2.731 vs video 2.95", "Voice: end 2.88 vs 2.95" and "Mix (Game): end 2.469 vs 2.95".
  - After the fix: `align stress: 30/30 passed, 0 failed; max 16045 ms; load 15.67 14.44 13.00`.
- Method: scripts that start `nproc` `while :; do :; done` hogs plus a looping run of the rest of the suite, then run the target test N times with `--exact`.

### Outstanding issues
1. The SEC-205 peer checks and the SEC-206 drive check have only been type-checked for Windows. They need the hardware checklist items below.
2. Without `--clips-root`, SaveClip has no root confinement; it only gets the lexical, drive and no-overwrite checks. The desktop must pass the flag (see below).
3. The PID/creation-time check trusts that the supervisor started the recorder. If the desktop app ever launches the recorder through a helper, it must pass `--parent-pid` with its own PID.
4. P-H4 (encode latency histogram) is not done.
5. If audio stalls, the saver can now take up to 1.5 s longer before saving with whatever audio it has (logged).

### Dependencies on other agents
**Agent 07 (desktop), required before the pilot:**
1. *Compile fixes (additive field):*
   - `apps/desktop/src-tauri/src/uploads.rs:619`, test helper `track()`: add `sources: Some(vec![role])`. Use `sources: None` instead where a test means "unknown/legacy".
   - `apps/desktop/src-tauri/fixtures/samples.rs:94`: add `sources: Some(vec![if role == AudioRole::Mix { AudioRole::Game } else { role }])`. This matches what the recorder writes with ADR-0013 defaults. Then regenerate any desktop fixtures that embed it.
2. *SEC-201 upload gate (`uploads.rs`):*
   - Decide from the **file**, not from stored roles. Before upload:
     - call `csl_capture::mux::probe_audio_tracks(path)`;
     - if `!settings.upload_voice_tracks` and any `layout.may_contain_private_audio()`, call `remux_without_roles(src, tmp, &[AudioRole::Voice, AudioRole::Microphone])`. This now also drops a voice-carrying, legacy (`Mix`) or unknown Mix, and any unidentified audio.
   - Then refuse the upload if any `info.audio_tracks[i].may_contain_private_audio()` (defence in depth).
   - If `info.audio_tracks` is empty, either upload video-only with UI text ("This clip's game-audio mix contained voice, so it was removed; the upload has no audio"), or refuse per policy. Never upload the original.
   - Build the uploaded clip's metadata from `RemuxInfo.audio_tracks`: take role, sources and track order from it, and codec and rate from the original track with the same role. Stop using `copy.audio_tracks.retain(|t| !PRIVATE_ROLES.contains(&t.role))`, which would keep a Mix entry the file no longer has.
   - `private_tracks()` must use `AudioTrackInfo::may_contain_private_audio()` / `tracks_may_contain_private_audio()`, not `PRIVATE_ROLES.contains(&role)`.
   - UI: show "Voice is in the game-audio mix" when `sources` contains Voice or Microphone, and "Unknown mix content (older clip)" when `sources` is absent on a Mix.
3. *SEC-205 desktop side (`launcher.rs`):*
   - Spawn the recorder with `--parent-pid <std::process::id()>`.
   - After connecting, verify `GetNamedPipeServerProcessId(pipe) == child.id()`, and that `Hello.pid == child.id()`.
   - Generate the session id from `OsRng` (32 hex characters) instead of `fastrand`.
   - Open the client with read/write only (the default); the DACL grants exactly GRGW.
4. *SEC-206 desktop side:*
   - Pass `--clips-root <clips folder>` when spawning, and restart the recorder when the clips folder setting changes.
   - In `settings_store.rs`, replace `is_absolute_path` (which accepts `\\`) with `csl_contracts::paths::check_local_dir(path, PathFlavor::host())` plus `GetDriveTypeW == DRIVE_FIXED` (or `csl_capture`'s logic).
   - Remove the `\\` acceptance and update the test that asserts `D:\Clips` is OK (it still is).
   - Build `output_path` in `core.rs:551-559` only under that folder.
5. *ClipSaved as untrusted input:*
   - Accept a `ClipSaved` only for a pending `clip_id`, and only with `path` byte-equal to the path that was requested.
   - Canonicalise it and check it is inside the clips folder before indexing, uploading or deleting.
   - `delete_file` must refuse anything outside the clips folders.

**Agent 08 (backend), optional:** accept and store `sources` on RegisterClip. A length of at most 3 with no `mix` entry is already enforced by deserialisation. The admin review page could flag "voice in mix" clips.

**TS mirrors (Agents 07 and 09):** add `sources?: AudioRole[]` to `AudioTrackInfo` in `apps/desktop/src/lib/contracts.ts` and `apps/admin/src/api/contracts.ts`, and to the `apps/admin/src/api/decoders.ts` decoder. It is optional, and absent means unknown, i.e. private. Current admin tests pass because the field is ignored.

**Lead:** record the F-44 and alignment stress results in TESTING.md, and the saver audio wait in CHANGELOG.

### Windows hardware checklist (additions)
27. **SEC-205 peer check.**
    - Start the desktop app: the log must show `supervisor connected client_pid=<desktop pid>`.
    - Before the desktop connects, a PowerShell client opening `\\.\pipe\csl-capture-recorder-<id>` must be refused ("pipe client refused … expected the supervisor"). After 3 such refusals the recorder must exit with code 1.
    - Check the pipe DACL with `accesschk -p` / `Get-Acl`: only the current user, with GENERIC_READ|GENERIC_WRITE.
28. **SEC-206.**
    - SaveClip to `\\server\share\x.mp4`, to `Z:\x.mp4` on a mapped drive, to `\\?\C:\x.mp4`, and to a path outside `--clips-root`: each must give `InvalidRequest` and write nothing.
    - With a junction inside the clips folder pointing elsewhere, SaveClip through it must be refused.
    - Saving over an existing clip must be refused, and the original must be unchanged.
29. **SEC-019.**
    - Process Explorer (Handles view of `csl-recorder.exe`) must show no handle to `RustClient.exe` or `Discord.exe` while buffering with process loopback.
    - Closing the game must still be detected within about 1 s.
30. **SEC-201.**
    - With voice enabled, toggle "include voice in mix" during buffering and save a clip that spans the toggle. In MediaInfo the Mix handler must read `Mix (Game + Voice)`.
    - A clip saved after the toggle has been off for at least 1 s must read `Mix (Game)`.
31. **Saver audio wait.** Under a CPU stress tool (e.g. `prime95` small FFTs), save clips. The audio must end within one AAC frame of the video end, and no "audio did not catch up" warning should appear unless audio really stalled.

### Recommended next steps
1. Agent 07 applies items 1–5 above. The pilot is blocked on items 1 and 2 (SEC-201).
2. Add a Windows CI job running `cargo test -p csl-capture -p csl-audio --features csl-capture/dev-synthetic`. It covers `win::pipe::tests` and `win::fs`.
3. P-H4: add `RecorderStatus.encode_latency_us: Option<LatencyHistogram { p50, p95, p99 }>` (additive), fed from a fixed-size histogram on the encoder thread with no allocation per frame.

## 2026-12-07 — T2.23 SEC-301 (pilot blocker): fail-closed game-audio fallback; SEC-313; SEC-309

Scope: Agent 02, also owning `crates/csl-audio` for this task (as in T2.13b). The additive `csl-contracts` changes are lead-approved under ADR-0011. Base: `2d9c7b5`. Commits:

| Commit | Summary |
|---|---|
| 06f9d46 | contracts: opt-in system-loopback fallback, GameAudioMode status, SEC-313 |
| 6ca0641 | audio: opt-in system-loopback fallback labelled as voice; classify activation errors (SEC-301) |
| e57c548 | capture: label system-loopback game audio as voice and report the game audio mode (SEC-301) |

### Tasks completed

**1. Activation errors are classified properly (`csl-audio/src/route.rs`, `win/capture.rs`).**
- `route::classify_activation_error(hresult)`:
  - Only `E_NOTIMPL` (0x80004001) and `REGDB_E_CLASSNOTREG` (0x80040154) count as `Unsupported`.
  - Every other HRESULT is a transient `Failed`.
  - It is applied both to the synchronous `ActivateAudioInterfaceAsync` error and to the activation-result HRESULT.
  - A compile-time assert in `win/mod.rs` pins both constants to the `windows` crate values.
- The OS build check (`RtlGetVersion` below 19041) is the third "unsupported" source, unchanged.
- `route::LoopbackPolicy`:
  - A transient failure never changes the route.
  - `Unsupported` moves to system loopback only when the fallback is allowed; otherwise it moves to `Unavailable`.
- Transient errors are retried with `route::Backoff`: 250 ms doubling to a 5 s cap, reset after a successful open. Nothing is sticky except a real "not supported".

**2. The fallback is opt-in.**
- Contract (additive): `AudioSettings.allow_system_loopback_fallback: bool`, `#[serde(default)]` = false. Older settings files read as off.
- `route::system_fallback_allowed(role, settings)` is true only for Game and only when the user opted in. `win::create_sources` uses it, so Voice never falls back.
- When the fallback is off and process loopback is unsupported, the source reports `SourceRoute::Unavailable`:
  - it opens nothing, so the Game track and the Game share of the Mix are silent;
  - it logs "this source records nothing" once;
  - the status says `unavailable`.
- Changing the setting restarts the audio feed (`requires_restart`).
- `AppSettings::validate`: there is nothing to validate. The field is a plain bool, and the privacy rule is its default. A comment in `validate` and a test cover this.

**3. Honest labels when the fallback is on.**
- New `SourceEvent::Route(SourceRoute)` in `csl-audio`:
  - It is sent before the first packet captured on a route, on the same channel, so the order is guaranteed.
  - A source that never sends one is `Direct`.
- On `SystemLoopback`, a source's blocks carry `{role, Game, Voice}`:
  - The separate Game track is stamped `{Game, Voice}`.
  - The Mix is stamped `{Game, Voice}` too, through the existing union of the mixed sources.
- Every track, not only the Mix, now keeps the 8-block source history (`Track::stamp`), which covers encoder delay and overlap.
- When a source leaves system loopback, the wide label stays on until that route's samples have left the FIFO and the resampler (production frontier + 2 blocks).
- Hot path: one shift and one byte OR per track per 1024-sample block, no allocation.
- csl-capture:
  - A separate track's `sources` is now the union of its AU stamps plus its own role (`mux::track_sources`). If any AU in the clip came from system loopback, `ClipSaved.audio_tracks[i].sources` is `["game","voice"]`.
  - `hdlr` name: such a Game track is written as **`Game (system loopback)`**, which parses as `[game, voice]`.
  - Other separate tracks carrying more than their role are written `<Role> (<sources>)`. Nothing writes those today.
  - Only canonical names parse; anything else is unidentified, and the strip drops it.
  - The existing desktop gate (`probe_audio_tracks` + `remux_without_roles`) therefore drops Game and Mix. No audio is left, so the desktop refuses the upload unless "Upload voice tracks" is on. This is verified by the remux/probe tests below.

**4. The mode is visible.**
- `RecorderStatus.game_audio_mode: Option<GameAudioMode>` (additive, `#[serde(default)]`):
  - Variants: `ProcessLoopback | SystemLoopback | Unavailable | Unknown`.
  - `Unknown` is the `#[serde(other)]` catch-all; the desktop should treat it like `SystemLoopback`.
  - `None` means no Game source is running, or the recorder is older.
  - `ProcessLoopback` is also reported while waiting for the game and while retrying a transient error.
- `AudioEngine::game_audio_mode()`:
  - The engine thread publishes stats immediately when a route changes.
  - The recorder pushes an unsolicited `Status` when the mode changes, and clears it when audio stops.

**5. SEC-313.**
- `AudioTrackInfo::may_contain(source)` is true whenever `self.role == source`, so a Voice or Microphone track is always private. `csl-capture`'s `AudioTrackLayout::may_contain` follows the same rule.
- `security_round3::sec3_313_voice_role_track_is_private_whatever_its_sources_say` is un-ignored and passes.

**6. SEC-309 (Info; same function, fixed because transient errors are now retried).**
- The activation `PROPVARIANT` and params are now heap allocations owned by the completion handler (`ActivationBlob`: raw pointers from `Box::into_raw`, freed in `Drop`).
- An activation timeout therefore no longer frees memory that the pending operation may still read.
- This has only been type-checked.

**7. Golden fixtures.**
- Regenerated with `UPDATE_FIXTURES=1 cargo test -p csl-integration-tests --test contract_fixtures`. 11 fixtures changed:
  - `desktop/app_status_{active,idle}`
  - `recorder/{command_configure,config,event_status_solicited,event_status_unsolicited,status_full,status_idle_defaults}`
  - `settings/{app_settings_custom,app_settings_default,audio_settings_default}`
- 7 fixtures added:
  - `recorder/game_audio_mode_{process_loopback,system_loopback,unavailable,unknown}`
  - `recorder/status_game_audio_system_loopback`
  - `settings/audio_settings_system_loopback_fallback`
  - `clip/audio_track_info_game_system_loopback`
- The fixture coverage test now requires all 4 `GameAudioMode` variants. The proptest generators cover both new fields.

### Files created / modified
- Created:
  - `crates/csl-audio/src/route.rs`
  - the 7 fixtures above
- Modified:
  - `crates/csl-contracts/src/{clip.rs, recorder.rs, settings.rs}`
  - `crates/csl-audio/src/{engine.rs, lib.rs, win/mod.rs, win/capture.rs}`
  - `crates/csl-capture/src/{audio.rs, engine/mod.rs, engine/tests.rs, mux/handler.rs, mux/mod.rs, mux/remux.rs, mux/tests.rs, testutil.rs}`
  - `tests/integration/src/contract_cases.rs`
  - `tests/integration/tests/{contract_fixtures.rs, contract_props.rs, security_round3.rs}`
  - the 11 regenerated fixtures

### Tests added
- **csl-contracts:**
  - `settings::tests::system_loopback_fallback_is_opt_in`
  - `recorder::tests::game_audio_mode_wire_and_compat`
  - SEC-313/301 cases in `clip::tests::sources_known_and_canonicalised`
- **csl-audio `route::tests`:**
  - `only_not_implemented_and_class_not_registered_are_unsupported` (10 transient HRESULTs)
  - `fallback_is_opt_in_and_game_only`
  - `transient_failures_are_not_sticky_and_unsupported_falls_back_only_when_allowed`
  - `system_loopback_is_labelled_as_voice`
  - `backoff_is_bounded_and_resets`
- **csl-audio `engine::tests`:**
  - `system_loopback_frames_are_stamped_as_voice_and_not_sticky`: process loopback, then system loopback, then process loopback, with an encoder delay of 1024. Every Game or Mix AU holding loopback samples is stamped `{Game, Voice}`, and the stamp is not sticky.
  - `threaded_engine_labels_a_system_loopback_source_and_reports_the_mode`: a fake source reports system loopback. All Game and Mix frames are stamped `{Game, Voice}`, and `game_audio_mode()` returns `SystemLoopback`.
  - `sources_default_to_the_direct_route`
  - `restart_classification` (extended)
- **csl-capture:**
  - `mux::tests::system_loopback_game_track_is_labelled_and_stripped_like_voice`: the fallback starts mid-clip. The file gets `Game (system loopback)` and `Mix (Game + Voice)`, and the declared sources are private. `remux_without_roles` drops both tracks and leaves no audio.
  - `mux::tests::layout_own_private_role_is_always_private`
  - `mux::handler::tests::names_round_trip_and_unknown_names_are_rejected` (extended)
  - `engine::tests::system_loopback_game_audio_is_reported_labelled_and_stripped`: end to end through the real csl-audio pipeline. It checks the status mode (solicited and pushed), the `ClipSaved` sources, the hdlr names, and the remux.

### Tests performed and results (Linux dev container, 4 cores shared with other agents)
- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: `Finished dev profile`, 0 warnings.
- `cargo test --workspace` with `CSL_DATABASE_URL` and `CSL_QA_DATABASE_URL` set to `postgres://postgres:postgres@localhost:5432/csl_test` (PostgreSQL 16 online; `CSL_REQUIRE_S3` unset):
  - exit 0
  - **61 suites, 627 passed, 0 failed, 11 ignored**
  - `contract_fixtures`: `ok. 15 passed`
  - `security_round3`: `ok. 6 passed; 0 failed; 0 ignored`
- `cargo test -p csl-capture --features dev-synthetic`:
  - lib: `ok. 65 passed; 0 failed; 1 ignored`
  - bin: `ok. 1 passed`
  - `recorder_stdio`: `ok. 6 passed`
- `cargo test -p csl-audio`: `ok. 58 passed; 0 failed; 1 ignored`.
- Windows target:
  - `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets`: `Finished`.
  - `cargo clippy` for the same target with `--features csl-capture/dev-synthetic -- -D warnings`: clean.
- `apps/desktop/src-tauri`:
  - `cargo check`: `Finished` (exit 0).
  - `cargo check --tests`: **1 error**, the expected additive-field literal: `error[E0063]: missing field game_audio_mode in initializer of RecorderStatus --> tests/../fixtures/samples.rs:529:19`. The fix is listed under Agent 07 below. `apps/` was not edited.

### Outstanding issues
1. All Windows behaviour has only been type-checked: classification of real HRESULTs, the route events from the capture thread, the SEC-309 ownership change, and the actual content of system loopback. It needs checklist steps 33–35 below.
2. The system-loopback stamp is `{Game, Voice}`, as the lead decided. If the user has Windows "Listen to this device" enabled, the microphone could also reach the render endpoint. That is still labelled private (voice), so every gate strips it, but the label would not say "microphone".
3. A real `Unsupported` result is sticky until the recorder restarts, by design: it is an OS property.
4. Toggling `allow_system_loopback_fallback` restarts the audio feed even when Game is disabled. This is harmless and rare.
5. `ARCHITECTURE.md` §5 still says "Fallback: system loopback … (documented limitation: Discord then mixes in)". The ADR-0013 amendment does not mention the opt-in yet. Both are owned by the lead/Agent 01; proposed text is under "Dependencies".
6. P-H4 is still open (unchanged from T2.13b).

### Dependencies on other agents
**Agent 07 (desktop). Required before the pilot:**
1. *Compile fix* (additive field): in `apps/desktop/src-tauri/fixtures/samples.rs:529`, in `status_live()`'s `RecorderStatus { … }`:
   - after `audio: meters(),` (line 540), add `game_audio_mode: Some(GameAudioMode::ProcessLoopback),`;
   - extend the import on line 26 to `use csl_contracts::recorder::{AudioSourceStatus, GameAudioMode, RecorderState, RecorderStatus};`.
   - Then regenerate the desktop fixtures (`cargo run --example gen_fixtures`, or the repository's usual command). `AppSettings::default()` and the status samples now carry the new fields, so `tests/fixtures_up_to_date.rs` and `src/lib/__fixtures__/app_settings.default.json` will need it.
   - `hub.rs:37` and `samples.rs:463` already use `..RecorderStatus::default()` and need no change.
2. *Settings UI:*
   - Add a toggle bound to `audio.allow_system_loopback_fallback`, default off, under the Game audio source in `src/screens/Settings.tsx`.
   - Label: "Record all system audio if game-only capture is unavailable".
   - Help text (required wording): "captures every app's sound, including voice chat".
   - Mention that clips recorded this way are treated like voice clips: they are not uploaded unless "Upload voice tracks" is on.
3. *Status warning:*
   - When `status.recorder.game_audio_mode` is `"system_loopback"` or `"unknown"`, show a persistent warning, for example: "Game audio is being recorded from your whole PC, including voice chat. These clips are treated as voice clips."
   - When it is `"unavailable"`, show an info notice, for example: "Game audio can't be recorded on this Windows version (needs Windows 10 2004 or later). Turn on 'Record all system audio' to record everything instead."
   - `null` means show nothing.
   - The recorder pushes an unsolicited `Status` when the mode changes.
4. *TS mirrors* (`src/lib/contracts.ts` and the zod/contract schemas in `src/test/contractSchemas.ts`):
   - `AudioSettings.allow_system_loopback_fallback: boolean`;
   - `type GameAudioMode = 'process_loopback' | 'system_loopback' | 'unavailable' | 'unknown'`;
   - `RecorderStatus.game_audio_mode: GameAudioMode | null` (optional on read).
5. *Clip details:* `format.ts` `mixVoiceNote` only looks at Mix tracks. Also show "Game audio was recorded from the whole PC (may include voice chat)" when a Game track's `sources` contains `voice`.
6. The upload gate needs **no code change**. It already decides from the file and fails closed. A clip from the fallback leaves no audio after the strip, so the upload is refused without voice opt-in; this was verified in csl-capture. Please add a desktop test equivalent to `sec_201_*` with a `Game (system loopback)` file.

**Agent 09 (admin):**
1. *SEC-306 / SEC-313:* in `apps/admin/src/lib/audio.ts:18-22`, change `mayContainVoice` to mirror the contract:
   - `if (isPersonal(t.role)) return true;`
   - `if (t.sources != null) return t.sources.some(isPersonal);`
   - `return t.role === 'mix';`
   - This way a Game track with `sources: ["game","voice"]` gets the voice badge.
2. *TS mirrors:* none in admin for `AudioSettings`/`RecorderStatus`. Run `fixtures:sync` so `src/api/__fixtures__/contracts/` picks up the 11 changed and 7 new fixtures.

**Lead / Agent 01 (docs):**
- ARCHITECTURE §5: replace the fallback sentence with: "Fallback (opt-in, `allow_system_loopback_fallback`, default off): system loopback of the default render endpoint into the Game track. Its frames are labelled `[game, voice]` (`Game (system loopback)`), so they are stripped from uploads like voice. With the fallback off, Game records nothing on unsupported systems. Only E_NOTIMPL/REGDB_E_CLASSNOTREG and the build check count as unsupported; other activation errors are retried."
- Add the same as an ADR-0013 amendment (SEC-301), and note `RecorderStatus.game_audio_mode`.
- Agent 11: update `docs/security/privacy-data-inventory.md` row 13 (SEC-301 fix column) and the SEC-306 follow-up.

### Windows hardware checklist (additions; numbered after both this file's 27–31 and the round-3 review's 28–32)
33. **SEC-301, fallback off (default).** Use a pre-19041 VM, or force activation to fail with `E_NOTIMPL`/`REGDB_E_CLASSNOTREG`. Start buffering with Discord audio playing. Expected:
    - log: "process loopback unsupported and the system-loopback fallback is off: this source records nothing";
    - status: `game_audio_mode = unavailable`;
    - the saved clip's Game track is silent and named `Game`, and the Mix is named `Mix (Game)`;
    - no Discord audio can be heard anywhere in the clip.
34. **SEC-301, fallback on** (covers review step 31). Same machine, with `allow_system_loopback_fallback = true`. Expected:
    - status `system_loopback` and the desktop warning;
    - MediaInfo shows `Mix (Game + Voice)` and `Game (system loopback)`;
    - `ClipSaved` sources are `["game","voice"]` for both tracks;
    - with "Upload voice tracks" off, the upload is refused (no audio left);
    - with it on, the clip uploads and the admin shows the voice badge on both tracks (after the Agent 09 fix).
35. **Transient errors are not sticky.** On build 19041 or later, with the game running and buffering, run `net stop audiosrv` and then `net start audiosrv`. Expected:
    - the log shows "audio source open failed; retrying" with back-off, and then "process loopback of RustClient.exe" again;
    - the status stays `process_loopback`;
    - "system loopback" appears nowhere, with the fallback off or on.

### Recommended next steps
1. Agent 07 applies items 1–4 (compile fix, toggle, warning, mirrors); 5–6 are follow-ups. With this change the recorder side of SEC-301 is closed: by default, voice can no longer reach the Game or Mix tracks unlabelled.
2. Run checklist steps 33–35 on Windows hardware before the pilot.
3. A Windows CI job (`cargo test -p csl-capture -p csl-audio --features csl-capture/dev-synthetic`) would exercise the capture-thread route reporting on a real host. Without real activation failures it would still not reach the classifier, so steps 33–35 remain necessary.

## 2026-12-07 — T2.36 SEC-305 shared handler names; P-H4 encode-latency histogram

Base `cfccdec` (lead T2.32 integration). Owned path only: `crates/csl-capture` (plus the
`Cargo.lock` entry for one new dev-dependency).

### Tasks completed
1. **Shared handler-name vocabulary (SEC-305).** `mux/handler.rs` no longer has its own naming
   logic. `label`, `list`, the old writer body, the old parser body and the local
   `GAME_SYSTEM_LOOPBACK` constant are deleted.
   * `audio_handler_name(role, SourceSet)` copies the set's roles into a 3-entry stack array
     and calls `csl_contracts::audio_names::audio_track_handler_name`.
   * `parse_audio_handler_name` maps `audio_names::parse_audio_handler_name` back to
     `(AudioRole, Option<SourceSet>)`.
   * The muxer's call site (`mux/mod.rs`, once per track when the `moov` box is written) and
     `remux.rs` are unchanged.
   * New test `written_names_are_pinned_byte_for_byte` pins all 32 role × source-set names
     byte for byte in a table inside the capture crate. It also checks:
     - every name parses back to the role and the full set it carries;
     - `classify_audio_handler_name` agrees with `SourceSet::contains_private`;
     - the distinct written names are exactly `audio_handler_vocabulary()`;
     - the SEC-301 alias equals `GAME_SYSTEM_LOOPBACK_HANDLER_NAME`.

     A change on the contracts side that would alter files on disk now fails a csl-capture
     test. The existing round-trip and rejection test passes unchanged, apart from a
     `label()` lookup that is now inlined.
2. **P-H4 `RecorderStatus.encode_latency_histogram`.** The new module `csl_capture::latency`
   provides `LatencyWindow`.
   * **Buckets:** 464 log-linear buckets. Values 0–15 µs each get their own bucket; above that
     there are 16 sub-buckets per power of two, up to 2^32.
     - A reported percentile is the nearest-rank bucket's upper bound, clamped to the exact
       max.
     - It is never below the true value, and at most 1/16 (or 1 µs) above it.
     - Values above `u32::MAX` saturate.
   * **Window:** a ring of 11 one-second slots, each tagged with its capture-clock second. A
     snapshot at `now` merges the slots tagged `[now_s − 10, now_s (+1 slack)]`, which gives
     a 10–11 s window as the contract allows.
     - Reading never resets the window.
     - `start_buffer` calls `reset()` before it spawns the capture thread, so every run
       starts empty.
     - After `StopBuffer`, the last run's samples remain until they age out, following the
       contract's "frames encoded in the window" wording.
   * **Hot path:** `record(us, now_us)` is called from `LiveStats::record_latency`, at the same
     point and with the same sample as the EWMA `encode_latency_us`, which is unchanged.
     - Each call computes a bucket index with `leading_zeros`, compares one slot tag, and
       does load+store pairs on a few atomics: max first, then count with Release.
     - There is no lock, no RMW (single writer: the capture thread) and no allocation.
     - Once per second the writer clears the slot it moves into. This is a seqlock write:
       invalidate tag → fence → clear → publish tag.
   * **Reader:** `status()` calls `snapshot(clock::now_us())`.
     - Each slot is read seqlock-style: tag, counts and max, fence, then the tag again.
     - A slot that rotates during the read is skipped. It is the oldest slot, which is
       leaving the window anyway.
     - The reader loads max after the counts, so p99 ≤ max always holds, and
       `is_consistent()` is guaranteed.
     - The reader uses only the stack (about 5.5 KB). `LatencyWindow` is about 20 KB, held
       inside the engine's single `Arc<LiveStats>`.
   * **Tests** (`latency::tests`, 8 plus 1 ignored timing test):
     - bucket coverage of the full u32 range, contiguous with width ≤ lower/16;
     - percentiles within the 1/16 bound on uniform, long-tail, constant, tiny, single-sample,
       saturating and pseudo-random distributions;
     - exact sub-16 values and exact max;
     - saturation;
     - empty window → `None`, and `reset` → `None`;
     - expiry at 10.x s and 11 s, and reads do not reset;
     - slot reuse over 30 s and after a long gap;
     - a racing writer and reader (rotations every ms) always give consistent summaries.

     Engine e2e (`end_to_end_buffer_and_save`) checks:
     - the histogram is `Some` while buffering, consistent, and holds 100–825 samples for the
       ~3 s run;
     - the EWMA is ≤ max;
     - two reads after stop return the same count;
     - a new `StartBuffer` restarts the window.
   * **Allocation proof:** `crates/csl-capture/tests/latency_no_alloc.rs` is its own test
     binary with `harness = false`, so no harness threads allocate during the measurement.
     - It uses the `stats_alloc` counting global allocator. This is a new **dev-dependency**:
       MIT licence, no transitive deps, and it keeps `unsafe` out of the crate.
     - It runs 14 400 records over 60 slot rotations, with values including 0 and saturation,
       then a snapshot and a reset.
     - Result: 0 allocations and 0 reallocations.
     - Mutation check: a temporary `vec![1u8; 10]` inside the measured region made the test
       fail with `allocations: 1`. It was then removed.

### Measurement (for Agent 10 / BENCHMARKS.md, which I did not edit)
Method:
`cargo test -q -p csl-capture --release --lib latency::tests::record_cost -- --ignored --nocapture`
* 50 M `LatencyWindow::record` calls with capture-clock spacing of 1/240 s. This includes the
  once-per-second slot clear at the real 240 fps ratio.
* 1 000 `snapshot` calls on a full 11-slot window.
* Linux dev container, Intel Xeon @ 2.30 GHz (4 vCPU), release profile (thin LTO, 1 CGU).
* Three runs.

Suggested BENCHMARKS line:

> P-H4 encode-latency histogram cost: `LatencyWindow::record` **4.6–4.9 ns/sample** (3 runs: 4.86, 4.59, 4.61), 0 allocations (`tests/latency_no_alloc.rs`); `snapshot` (status read) **1.8–1.9 µs**. Method: `cargo test -p csl-capture --release --lib latency::tests::record_cost -- --ignored --nocapture`, Xeon 2.3 GHz container. Below 0.0003 % of a 16.7 ms frame budget at 60 fps.

### Files
* New: `crates/csl-capture/src/latency.rs`, `crates/csl-capture/tests/latency_no_alloc.rs`.
* Modified: `crates/csl-capture/src/mux/handler.rs`, `crates/csl-capture/src/lib.rs`,
  `crates/csl-capture/src/engine/{mod.rs,capture.rs,tests.rs}`,
  `crates/csl-capture/Cargo.toml` (dev-dependency `stats_alloc = "0.1.10"` and the
  `[[test]] latency_no_alloc` target with `harness = false`), and `Cargo.lock` (the
  `stats_alloc` entry only).

### Commits
| Commit | Summary |
|---|---|
| f1887ec | capture: write audio handler names via csl_contracts::audio_names (SEC-305) |
| fec5e63 | capture: lock-free rolling encode-latency histogram (P-H4) |
| e7f0e62 | capture: report encode_latency_histogram in RecorderStatus (P-H4) |

### Tests
```
cargo fmt --all --check                                   -> exit 0
cargo clippy --workspace --all-targets -- -D warnings     -> exit 0 (Finished)
CSL_DATABASE_URL=postgres://postgres:postgres@localhost:5432/csl_test \
  cargo test --workspace --no-fail-fast                   -> 61 binaries: 672 passed, 1 failed, 12 ignored
  csl-capture lib:        test result: ok. 74 passed; 0 failed; 2 ignored
  latency_no_alloc:       latency_no_alloc: ok (...; 0 allocations in 14 400 records + snapshot + reset)
  recorder_stdio:         test result: ok. 5 passed; 0 failed
  csl-contracts lib:      test result: ok. 46 passed; 0 failed
  security_round3:        test result: FAILED. 15 passed; 1 failed   <- stale source pin, see below
cargo test -p csl-capture --features dev-synthetic        -> exit 0
  lib: 74 passed, 2 ignored; csl-recorder bin: 1 passed; recorder_stdio: 6 passed; latency_no_alloc: ok
cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio   -> Finished
cargo clippy --target x86_64-pc-windows-msvc -p csl-capture --all-targets -- -D warnings -> Finished
```
I did not run the TS apps: no TS changed, and `apps/` is not mine.

### Outstanding issues
* **`tests/integration/tests/security_round3.rs`,
  `sec3_301_game_system_loopback_track_parses_as_game_and_voice_and_is_private`, fails.** It
  source-pins the exact lines this task was asked to delete from `mux/handler.rs`: the local
  `GAME_SYSTEM_LOOPBACK` const, the writer's `else if role == AudioRole::Game && set ==
  SYSTEM_LOOPBACK_SOURCES` branch and the parser's `GAME_SYSTEM_LOOPBACK => ...` arm. The
  behaviour it protects is unchanged and is now pinned in two places: csl-capture's
  32-name table and the contract's own tests. The file is outside my path, so the fix is
  requested below. A temporary local overlay to run it was not permitted, so I have not run
  the replacement end to end. I did check its three needles against the new `handler.rs`
  with the test's own whitespace-squash rule, and all three match.
* The histogram still holds the last run's samples for about 10 s after `StopBuffer`. This is
  the contract's literal window semantics. If the desktop prefers `None` when not
  buffering, that is a one-line change in `status()`.

### Dependencies on other agents
**Agent 11 / Agent 12 (`tests/integration/tests/security_round3.rs`, needed for green
`cargo test --workspace`).** In `sec3_301_...`, replace the three `assert_has(handler, ...)`
calls with:
```rust
    // Since T2.36 the muxer delegates to the shared vocabulary in csl-contracts.
    assert_has(
        handler,
        "audio_names::audio_track_handler_name(role, &buf[..n])",
        "writer: shared contract vocabulary",
    );
    assert_has(
        handler,
        "audio_names::parse_audio_handler_name(name) \
         .map(|n| (n.role, n.sources.map(SourceSet::from_iter)))",
        "parser: shared contract vocabulary",
    );
    assert_has(
        handler,
        r#"(Game, 0b010, "Game (system loopback)"),"#,
        "writer pin: a Game track carrying voice is `Game (system loopback)`",
    );
    {
        use csl_contracts::audio_names::{
            GAME_SYSTEM_LOOPBACK_HANDLER_NAME, audio_track_handler_name, parse_audio_handler_name,
        };
        assert_eq!(GAME_SYSTEM_LOOPBACK_HANDLER_NAME, "Game (system loopback)");
        assert_eq!(
            audio_track_handler_name(AudioRole::Game, &[AudioRole::Game, AudioRole::Voice]),
            GAME_SYSTEM_LOOPBACK_HANDLER_NAME
        );
        let p = parse_audio_handler_name(GAME_SYSTEM_LOOPBACK_HANDLER_NAME).unwrap();
        assert_eq!(p.role, AudioRole::Game);
        assert_eq!(p.sources, Some(vec![AudioRole::Game, AudioRole::Voice]));
        assert!(p.may_contain_private_audio());
    }
```

**Agent 10 (tools/perf, BENCHMARKS.md).**
* Add the measurement line above.
* `RecorderStatus.encode_latency_histogram` is now live, so H4 can report p50/p95/p99/max from
  one status read taken after ≥ 10 s of buffering. No per-frame sampling is needed.
* Treat `None` or `!is_consistent()` as unavailable.

**Agent 07 (desktop).** The field is populated from this build onward. The TS mirror is
already listed in the Agent 01 T2.32 report.

**Agent 08 (services/api).** Nothing new from me. The recorder now uses the same vocabulary
module the T2.32 report asks the server to switch to.

### Recommended next steps
1. Apply the `security_round3.rs` pin update above, then re-run `cargo test --workspace`.
2. Agent 10: wire H4 p95/p99 into `tools/perf` and record a Windows hardware run, with real
   MF/NVENC latencies, in BENCHMARKS.md.
3. Optionally, the Windows hardware checklist could add a step: after 30 s of buffering,
   `GetStatus` shows `encode_latency_histogram.samples` ≈ fps × 10–11 and p99 ≤ max.

## 2026-12-07 — T2.75 Review m-22 (one shared capture clock, new `csl-clock`) and m-20 (video-path copies)

Scope given by the lead for this task: I could create `crates/csl-clock`, add it to the root
workspace members, and edit `crates/csl-audio/src/clock.rs` plus its call sites (normally
Agent 03's area), but only what m-22 needs.

### Tasks completed
**m-22: one clock.**
* New crate `crates/csl-clock`. It is a workspace member, edition 2024 through the workspace,
  and depends on `csl-contracts` for the `CaptureMicros`/`UnixMillis` aliases.
  * `#![deny(unsafe_code)]` is set at the crate root. The only `#[allow(unsafe_code)]` is on the
    `#[cfg(windows)]` FFI module, and each of its two `unsafe` blocks has a `// SAFETY:`
    comment.
  * API: `now_us`, `frequency`, `qpc_to_us`, `hundred_ns_to_us`, `unix_now_ms`,
    `sample_clock_pair`.
  * Windows: `QueryPerformanceFrequency` is read once into a `OnceLock<i64>`, with a fallback
    to 10 MHz if it is ever non-positive. Each `now_us` call then does one
    `QueryPerformanceCounter` call plus the agreed i128 formula.
  * Elsewhere: one process-wide `OnceLock<Instant>` anchor plus the 1 s base, the same values
    as the old capture clock.
* `windows = "0.62.2"` with only `Win32_System_Performance`. That is the exact version
  csl-capture and csl-audio use (F-03a). I removed the now-unused `Win32_System_Performance`
  feature from both of those crates. Feature unification still builds it once.
* `csl_capture::clock` is now a thin re-export:
  `pub use csl_clock::{frequency, hundred_ns_to_us, now_us, qpc_to_us, sample_clock_pair, unix_now_ms}`.
  Every existing call site compiles unchanged.
* `csl_audio::clock` re-exports `{frequency, now_us, qpc_to_us}` and keeps its own
  audio-specific `hns_to_us` (u64 WASAPI position) and `timeline_to_us`. Its call sites
  (`engine.rs`, `aac.rs`, `win/capture.rs`) are unchanged, and its tests are unchanged and
  still pass.
* The old audio `now_us` returned 0 if the frequency was ≤ 0. It now uses the shared 10 MHz
  fallback; the documentation says this case does not happen.
* The new crate is a path dependency in each crate's own `Cargo.toml`
  (`csl-clock = { path = "../csl-clock" }`). The only root edit is the members line.

**m-20: video-path copies and allocations.**
* New `csl_capture::arena::PacketArena` (platform-independent, in `src/arena.rs`).
  * It copies payloads back to back into 2 MiB `BytesMut` chunks and returns `split().freeze()`
    `Bytes` views.
  * The heap is touched once per chunk: the buffer plus the `bytes` shared header.
  * Payloads over 1/8 of a chunk (256 KiB, typically large keyframes) get their own exact
    `Bytes::copy_from_slice`, which bounds the unused tail of each chunk.
  * If every view of the current chunk has been dropped, `try_reclaim` reuses the chunk in
    place.
* `win/mf.rs` `MfEncoder` now holds an arena and copies the locked sample with
  `self.arena.copy(..)` instead of `from_raw_parts(..).to_vec()` followed by `Bytes::from`.
  * `EncodedPacket::data` is still `Bytes`, so the ring, snapshots and the muxer are
    unchanged.
  * A null or zero-length lock now yields an empty `Bytes` (it was already skipped
    afterwards).
  * The one remaining copy is out of the encoder-owned buffer, which has to happen before the
    sample is released, so it is not avoidable this way.
* `engine/capture.rs` `Session::store()` now reuses a `configs: Vec<Option<VideoCodecConfig>>`
  field (clear → push → `drain(..)`) instead of allocating a Vec per drain. Construction is
  factored into `Session::new()` so the test can build a session; `run_session` uses it.
  Behaviour is otherwise identical.
* Memory note, documented in `arena.rs`: a chunk is freed when its last packet drops. Because
  the ring evicts in order, resident payload memory can exceed the ring's accounted bytes by
  about two chunks plus under 1/8 of each chunk. I did not change the ring's accounting.

### Measurement (allocation counts only; for Agent 10, BENCHMARKS.md not edited)
Method: `cargo test -p csl-capture --test arena_alloc`.
* A `harness = false` binary with the same counting-allocator method as `latency_no_alloc`.
* 3 600 packets (60 s at 60 fps): 30–60 KiB P-frames plus a 150 KiB keyframe every 60th
  packet (~22 Mbit/s).
* A ring of 600 packets is kept alive, so chunks really are retained.

Result: **168 allocations (84 chunks) for 3 600 packets / 164 MiB, 0 reallocations**. A
per-packet `Vec` copy makes 3 600, one per packet. This is an allocation count only.

I did **not** measure CPU time or throughput, and I make no time-based performance claim.
Measuring that on Windows hardware (MF/NVENC) is for Agent 10.

Suggested BENCHMARKS line:

> m-20 encoded-payload copy: `PacketArena` makes 168 heap allocations for 3 600 video packets (60 s @ 60 fps, ~22 Mbit/s, 600 kept alive) vs 3 600 for the previous per-packet `Vec` copy; 0 reallocations. Method: `cargo test -p csl-capture --test arena_alloc` (stats_alloc counting allocator, harness = false). Allocation count only; CPU time not measured.

### Files
* New:
  * `crates/csl-clock/{Cargo.toml,src/lib.rs}`
  * `crates/csl-capture/src/arena.rs`
  * `crates/csl-capture/tests/clock_epoch.rs`
  * `crates/csl-capture/tests/arena_alloc.rs`
* Modified:
  * `Cargo.toml` (root: members gets `crates/csl-clock`; authorised)
  * `Cargo.lock`
  * `apps/desktop/src-tauri/Cargo.lock` (csl-clock entry, generated by `cargo check`)
  * `crates/csl-capture/{Cargo.toml,src/lib.rs,src/clock.rs,src/win/mf.rs,src/engine/capture.rs}`
  * `crates/csl-audio/{Cargo.toml,src/clock.rs}` (authorised for m-22)

### Commits
| Commit | Summary |
|---|---|
| f521ade | clock: add csl-clock, the one shared capture clock (review m-22) |
| 23e6bda | capture: pool encoded payload copies and reuse store() scratch (review m-20) |
| 20b5963 | clock: add csl-clock to the desktop Cargo.lock |

### Tests
New tests:
* csl-clock:
  * `now_is_monotonic_and_positive`
  * `monotonic_across_threads`
  * `frequency_is_cached_and_stable` (the `OnceLock` is populated after the first `now_us`;
    `frequency()` is stable)
  * `qpc_conversion_matches_agreed_formula`
  * `clock_pair_is_sane`
* csl-capture `clock::tests::same_clock_as_audio`: interleaved readings through both
  re-export paths.
* `tests/clock_epoch.rs`: its own process, so the first-call order is deterministic. The video
  clock is read first, then the audio clock 20 ms later, and the gap must be ≥ 20 ms. With
  the old per-crate anchors both first readings were ~1 s, so this test would fail. I
  reasoned this from the old code; I did not re-run the old code.
* `arena::tests`: three tests covering exact copies and shared chunks, large-payload bypass,
  and released-chunk reuse versus held-chunk retention.
* `engine::capture::tests::store_reuses_scratch_and_applies_configs`: a scripted encoder. The
  scratch vectors are never reallocated across six drains plus a flush. It also checks the
  leading-delta drop → `need_key`, latency matching, the keyframe config, a config change
  that resets the ring video, and track stamping.

```
cargo fmt --all --check                                         -> exit 0
cargo clippy --workspace --all-targets -- -D warnings           -> Finished (0 warnings)
cargo clippy -p csl-capture --features dev-synthetic --all-targets -- -D warnings -> Finished
cargo test -p csl-clock -p csl-capture -p csl-audio
  csl-audio lib:    test result: ok. 58 passed; 0 failed; 1 ignored
  csl-capture lib:  test result: ok. 77 passed; 0 failed; 2 ignored
  csl-recorder bin: test result: ok. 1 passed
  arena_alloc:      arena_alloc: ok (168 allocations, 84 chunks for 3600 packets / 168324 KiB; a per-packet Vec copy makes 3600)
  clock_epoch:      test result: ok. 1 passed
  latency_no_alloc: latency_no_alloc: ok (...; 0 allocations in 14 400 records + snapshot + reset)
  recorder_stdio:   test result: ok. 5 passed
  csl-clock lib:    test result: ok. 5 passed; 0 failed
cargo check  --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -p csl-clock -> Finished
cargo clippy --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -p csl-clock --all-targets -- -D warnings -> Finished
(cd apps/desktop/src-tauri && cargo check)                      -> Finished (Cargo.lock gained csl-clock; committed)
```
I did not run the full `cargo test --workspace`, because only the three crates above changed
behaviour. I did not run the TS apps: no TS changed.

### Outstanding issues
* The Windows `now_us` and `MfEncoder` arena path are type-checked and linted for
  `x86_64-pc-windows-msvc` but not executed: there is no Windows host here. They need the
  usual hardware checklist run, where the recording and clip should be byte-for-byte
  unaffected.
* The ring's byte cap counts payload bytes, not the chunks behind them. The overshoot is
  bounded (see above) but not reported in `BufferStats`.
* m-20 does not change the audio path. `csl_capture::audio` still does
  `Bytes::from(frame.data)` with the Vec produced by the csl-audio AAC encoder; that is m-19
  (Agent 03).

### Dependencies on other agents
* **Agent 03 (audio).** `csl_audio::clock` is now a re-export of `csl-clock` for
  `now_us`/`qpc_to_us`/`frequency`. Please treat `crates/csl-clock` as the single place for
  clock changes, shared with Agent 02.
* **Agent 01 / lead.**
  * Add `crates/csl-clock` to AGENTS.md (owner 02, co-owner 03) and ARCHITECTURE.md (crate
    map).
  * Optionally record a short note that the capture clock lives in `csl-clock` rather than
    `csl-contracts::time`. I kept it out of contracts because contracts is a pure data crate
    with no `unsafe`/FFI.
* **Agent 10.** Add the measurement line above. CPU time per packet for the arena versus the
  old Vec copy on Windows hardware is not measured.

### Recommended next steps
1. Run the Windows hardware checklist (60 s recording + clip save) on this build to execute
   the new `now_us` and arena paths.
2. Optionally add an arena chunk count to the recorder stats so the real resident memory of
   the ring is observable.
3. Agent 03: m-19's per-packet `Vec` on the WASAPI thread could reuse the same pattern.

## 2026-12-07 - T2.92 Audio-engine figures in the "audio feed stopped" log line

### Tasks completed
1. The `CslAudioFeed::stop` summary is still **one** structured `tracing::info!` line
   ("audio feed stopped"). It now carries the T2.84 and T2.90 `AudioStats` figures:

   | Field | Content |
   |---|---|
   | `lifetime_ms` | Time from `start` to `stop` of the feed (an `Instant` taken at start). |
   | `frames_sent`, `frames_dropped` | Unchanged. |
   | `blocks_emitted`, `ready_blocks` | `ready_blocks` is the population of the lateness mean. |
   | `engine_wakeups`, `wakeups_per_s` | Wake-ups per second over the feed's lifetime (one decimal; 0 for an empty lifetime). |
   | `emit_lateness_mean_us`, `emit_lateness_max_us` | Engine figures since start. |
   | `mix_limited_frames` | Engine figure. |
   | `track_limited_frames` | Per role with an own track (`separate_tracks`), in track order, formatted `game:3,voice:12`. `none` without own tracks. Mix is covered by `mix_limited_frames`. A role without an own track is left out: its counter is always 0. |
   | `voice_inputs`, `voice_inputs_attached` | Voice-app inputs (slots) and how many had a stream at stop. 0/0 without a Voice source. |

   * No PII: counts only, no process or device names.
   * Not on a hot path. The line is built once per feed stop; the only allocation is the
     small per-role vector.
2. The formatting is factored into pure code, which the tests cover:
   * `StopSummary::new(&AudioStats, &track_roles, lifetime)`;
   * the `TrackLimited` `Display`;
   * `log_stop_summary`, which emits the line.

   `Running` keeps the track roles from `start` and the start `Instant`.

### Files modified
* `crates/csl-capture/src/audio.rs`: `StopSummary`, `TrackLimited`, `log_stop_summary`,
  `Running::{track_roles, started}`, and a new `tests` module (3 tests).

### Tests performed
New tests in `audio::tests`:
* `stop_summary_takes_the_engine_figures` checks the following for 1234 wake-ups in 10 s:
  * `wakeups_per_s == 123.4`;
  * lateness, `mix_limited_frames` and `ready_blocks` are passed through;
  * Microphone, which has no own track, is left out of `track_limited`;
  * Voice reports 3 inputs, 2 of them attached.
* `stop_summary_without_own_tracks_voice_or_lifetime` checks that a zero lifetime gives
  0 wake-ups per second, that a Mix-only layout gives `none`, and that no Voice source
  gives 0/0.
* `stop_log_line_carries_every_field` captures the real `tracing` output through a
  `tracing_subscriber::fmt` writer. It asserts exactly one line and every `key=value` field.

```
cargo fmt --all --check                                   -> clean
cargo clippy --workspace --all-targets -- -D warnings     -> Finished
cargo test -p csl-capture -p csl-audio
  csl-audio lib:    test result: ok. 80 passed; 0 failed; 1 ignored
  csl-capture lib:  test result: ok. 80 passed; 0 failed; 2 ignored
  csl-recorder bin: test result: ok. 1 passed
  arena_alloc:      ok (168 allocations, 84 chunks for 3600 packets ...)
  clock_epoch:      test result: ok. 1 passed
  latency_no_alloc: ok (...; 0 allocations in 14 400 records + snapshot + reset)
  recorder_stdio:   test result: ok. 5 passed
cargo check  --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -> Finished
cargo clippy --target x86_64-pc-windows-msvc -p csl-capture --all-targets -- -D warnings -> Finished
```
I did not run `apps/desktop/src-tauri` `cargo check`. The feed lives in `csl-capture`, and no
public API changed: every new item is private to `audio.rs`.

### Outstanding issues
* None. Every requested figure is exposed by `csl-audio`, so no change to Agent 03's crate
  was needed.
* `wakeups_per_s` uses the feed's wall-clock lifetime, including engine start-up and the
  stop flush. That is negligible against a recording's length.

### Dependencies on other agents
* None.
* For Agent 10 / hardware checklist steps 13-14: the stop line is now where the wake-up rate,
  the lateness and the voice-slot attach state of a hardware run can be read.

### Recommended next steps
1. Hardware checklist step 13: record `wakeups_per_s` and `emit_lateness_mean_us` from this
   line in BENCHMARKS.md.

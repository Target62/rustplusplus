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

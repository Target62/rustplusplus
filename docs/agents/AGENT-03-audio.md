# Agent 03 — Audio Engineering — report

## 2026-12-06 — T1.03 Audio engine

### Summary
`crates/csl-audio` now contains a complete audio engine: a platform-independent DSP core
(format conversion → clock sync / drift correction → resampling → mixing → limiting → AAC
framing/timestamps), fully unit- and simulation-tested on Linux, plus Windows backends
(WASAPI process loopback / system loopback / microphone, device enumeration and hot-plug,
process discovery, Media Foundation AAC encoder). The Windows backends pass
`cargo check` / `cargo clippy -D warnings` for `x86_64-pc-windows-msvc` but **have not been
executed** (no Windows host here) — see the hardware validation checklist.

### Interface delivered to Agent 02 (exactly as agreed)
```rust
// csl_audio::{EncodedAudioFrame, AudioTrackConfig} (defined in csl_audio::aac)
pub struct EncodedAudioFrame { pub role: AudioRole, pub pts_us: i64, pub duration_us: i64, pub data: Vec<u8> }
pub struct AudioTrackConfig { pub role: AudioRole, pub sample_rate: u32, pub channels: u16, pub bitrate_kbps: u32, pub audio_specific_config: Vec<u8> }
csl_audio::clock::now_us()   // (qpc as i128 * 1_000_000 / freq as i128) as i64; Instant-based off Windows
```
Engine API (`csl_audio::AudioEngine`):
* `AudioEngine::start(&AudioSettings)` (Windows) / `start_with_options(&AudioSettings, EngineOptions { game_process, frame_queue, poll_interval })`;
  `start_with(settings, sources, encoder_factory, options, clock)` for any `CaptureSource`s (used by tests). Off Windows, `start` returns `AudioError::Unsupported`.
* `track_configs()` — Mix is always track 0, then Game, Voice, Microphone (each only if
  `separate_tracks` and the source is enabled at start).
* `frames()` → `&Receiver<EncodedAudioFrame>` (bounded `sync_channel`, default 1024 frames across
  tracks; if the consumer stalls, new frames are dropped and counted in `stats().frames_dropped`;
  the audio thread never blocks).
* `set_volumes(&AudioSettings)` live (20 ms linear ramps; `enabled=false` ramps to 0).
* `stats()` → per source: active, peak/RMS dBFS (post-gain, per 1024-frame block, for VU
  meters), gain, drift ppm, ratio adjustment ppm, phase error µs, underruns, late/overflow
  frames, silence inserted, dropped, discontinuities, anchors, packets, buffered/max buffered,
  errors; mix peak/RMS, limiter min gain, blocks, frames sent/dropped, emitted-until, latency.
* `take_errors()` → `Vec<RecorderError>` (`AudioDeviceLost`, `recoverable: true` for device
  loss / open failures; sources retry with 250 ms → 5 s exponential back-off).
* `stop()` flushes the encoders and returns the final stats. `epoch_us()` = capture time of
  timeline sample 0 (start of every track); `priming_samples()` per track (informational).
* `csl_audio::devices::list_devices()` → `[AudioDevice { id, name, kind: Input|Output, is_default }]`.

### Design decisions
1. **Own resampler, not `rubato`.** The drift controller needs the exact fractional input
   position of the next output sample (to predict where a packet lands on the timeline) and
   nudges the ratio ~100×/s. A single `f64` phase accumulator gives phase-continuous ratio
   changes at any granularity, exact position bookkeeping, zero group delay in timestamp terms
   (centred kernel), arbitrary chunk sizes and no allocation on the hot path. Kernel:
   Kaiser-windowed sinc (β = 8), 16 zero crossings/side (32 taps at unity, widened by in/out
   for down-sampling), cutoff 0.91 × lower Nyquist, 512 phases with linear interpolation,
   per-phase DC normalisation. Measured: ≥ 87 dB SNR (1 kHz, 44.1→48 kHz and 48→48 kHz with
   ±1000 ppm steering flipped every 10 ms), 15 kHz passband > 60 dB SNR, 30 kHz alias at
   96→48 kHz < −70 dB, no step discontinuities under steering.
2. **Sync model.** Output timeline at 48 kHz anchored at `epoch_us` (engine start, QPC µs).
   Per packet: phase error `e = predicted − target` (predicted from resampler state, target from
   the WASAPI QPC timestamp). Large errors (> 250 ms, first packet, restart) re-anchor; gaps
   insert silence — *exact* frame count from the device position when trusted
   (`DevicePositionFilter`: only after two contiguous packets; disabled if it stalls/goes
   backwards), otherwise from timestamps (> 20 ms, or > 2 ms when WASAPI flags
   `DATA_DISCONTINUITY` without positions); overlaps (> 20 ms) drop input. Residual error
   → 1-pole pre-filter (τ = 0.5 s, ±4 ms innovation clamp against timestamp spikes) → PI
   controller on the resampler ratio (critically damped, ωn = 0.5 rad/s for 15 s acquisition /
   5 s after a re-anchor, 0.1 rad/s tracking; output clamped to ±1000 ppm, anti-windup by
   integrator clamp). The integrator is the drift estimate (reported as `drift_ppm`).
3. **Mixer emission rule.** 1024-frame blocks emitted when every source has buffered them or
   when older than 150 ms (deadline); a late source contributes silence for that block and its
   late data is discarded (counted). Per-source FIFOs are hard-capped at 2 s. Consequence:
   encoded frames reach the recorder ≤ ~150 ms + 21 ms + encoder delay after capture time.
4. **Gain/limiter.** Linear 20 ms gain ramps (no zipper noise; unity is bit-exact).
   Stereo-linked peak limiter on every track: −1 dBFS threshold, instantaneous attack,
   100 ms exponential release, **zero latency** (no look-ahead → timestamps untouched);
   signals below threshold pass bit-exactly.
5. **Downmix.** ITU-R BS.775 Lo/Ro coefficients (C and surrounds −3 dB, back/top centre
   −6 dB, LFE dropped), generic over `dwChannelMask` (defaults by channel count if absent);
   intentionally not normalised (stereo content on a 7.1 endpoint would lose 7.7 dB); peaks
   are caught by the limiter. Mono → both channels at unity. Formats: u8, i16, i24 packed,
   i24-in-32 (MSB-aligned, padding ignored), i32, f32, f64.
6. **AAC timestamps (important for the muxer).** `pts_us` of AU `k` = capture time of
   timeline sample `k·1024 − priming`, `duration_us` = difference to the next AU (21 333/21 334 µs,
   exact integer arithmetic, no drift). I.e. **`pts_us` is the capture time of the first PCM
   sample the AU decodes to, priming already accounted for.** ASC generated in pure Rust
   (48 kHz stereo LC = `11 90`), cross-checked against FFmpeg's encoder in a test.
7. **Windows capture.** Each source owns an MMCSS ("Pro Audio" → "Audio") thread:
   process loopback via `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
   IAudioClient, AUDIOCLIENT_ACTIVATION_PARAMS{PROCESS_LOOPBACK, {pid,
   INCLUDE_TARGET_PROCESS_TREE}})` with an `IActivateAudioInterfaceCompletionHandler`
   (windows-rs `#[implement]`, agile), 48 kHz f32 stereo requested with
   `LOOPBACK|EVENTCALLBACK|AUTOCONVERTPCM|SRC_DEFAULT_QUALITY`, 100 ms buffer, event wait with
   10 ms timeout (so silent loopback streams are still drained). Build < 19041 (via
   `RtlGetVersion`) or activation failure → Game falls back to default-render-endpoint system
   loopback (limitation: Discord and everything else is then in the Game track); Voice is
   disabled in that case. Targets re-resolved every 2 s (exit via `WaitForSingleObject` on a
   SYNCHRONIZE handle, root-PID change) and while not running. Discord: the **root**
   `Discord.exe` (parent not Discord) with the largest same-named tree
   (`procs::select_root_process`, unit-tested). Microphone: shared-mode event capture of the
   selected endpoint (falls back to the default console capture endpoint if missing, and
   switches back when it reappears) using the device mix format. Hot-plug via
   `IMMNotificationClient` → reopen. Timestamps from `GetBuffer`'s QPC position (100 ns → µs);
   fallback `now − packet duration` on `TIMESTAMP_ERROR`/0. `SILENT` → zeros.
8. **MF AAC encoder.** `MFTEnumEx(AUDIO_ENCODER, PCM→AAC, SYNCMFT|LOCALMFT|SORTANDFILTER)` →
   fallback `CoCreateInstance(CLSID_AACMFTEncoder)`; input 16-bit PCM (the MFT rejects float),
   output `MF_MT_AAC_PAYLOAD_TYPE=0` (raw AUs), profile 0x29, bitrate via
   `MF_MT_AUDIO_AVG_BYTES_PER_SECOND` snapped to 96/128/160/192 kbit/s (the only values the
   MFT accepts; default 160 is exact). Created lazily on the engine thread (probe instance
   validates availability at start). MF's `MF_MT_USER_DATA` ASC is compared with ours (warn on
   mismatch). **Priming assumed 1024 samples — unverified** (see checklist).
9. `windows` crate **0.62** (well-known API; 0.101 exists — the lead may want to align with
   Agent 02's choice; only `Cargo.toml` versions + possibly a few signatures change).

### Files
Created/modified (all under `crates/csl-audio/`): `Cargo.toml`, `src/lib.rs`, `src/error.rs`,
`src/clock.rs`, `src/format.rs`, `src/resampler.rs`, `src/sync.rs`, `src/timeline.rs`,
`src/mixer.rs`, `src/aac.rs`, `src/engine.rs`, `src/procs.rs`, `src/devices.rs`, `src/sim.rs`
(test-only), `src/win/{mod,capture,devices,process,mf_aac}.rs`, `examples/dsp_bench.rs`;
`Cargo.lock` (windows 0.62 deps); this report.

### Tests (Linux container)
```
cargo fmt --all --check                                                         → clean
cargo clippy -p csl-audio --all-targets -- -D warnings                          → clean
cargo clippy --target x86_64-pc-windows-msvc -p csl-audio --all-targets -- -D warnings → clean
cargo check  --target x86_64-pc-windows-msvc -p csl-audio --all-targets         → clean
cargo test -p csl-audio      → test result: ok. 44 passed; 0 failed; 1 ignored (debug, 68 s on the shared box)
cargo test -p csl-audio --release four_hours_skew_jitter_dropouts_full_rate -- --include-ignored
                              → test result: ok. 1 passed (157 s on the shared box)
```
Coverage: format conversion (all sample formats, 5.1/7.1 coefficients, default masks, mono,
partial frames); resampler (SNR, alias rejection, steering click-freedom, exact output counts
under ±1000 ppm, DC gain, zero-delay timing, chunking invariance); timeline FIFO (holes, late
data, hard cap); sync (anchoring, exact position-gap repair, timestamp gap/overlap, jitter
absorption, re-anchor, rate change, position filter); mixer (gain accuracy < 0.01 dB, zipper
bound, limiter ceiling / transparency / release, meters); AAC (ASC for all rates, parse,
ADTS, FFmpeg cross-check, pts/duration with priming and encoder buffering); engine (track
layout, gain into mix, exact silence for a never-delivering source, threaded engine with live
volume change and stop, config validation); process selection (Discord root, largest tree,
PID-reuse cycles).

**Drift / A/V simulations** (`src/sim.rs`, simulated time, no sleeping). Three sources:
Game 48 kHz **+300 ppm**, device positions, 50 ms flagged dropouts every ~17 min, one 30 s
stall; Voice 44.1 kHz **−300 ppm**, *no* device positions, 100 ms unflagged gaps every ~23 min,
one 120 s stall; Mic 96 kHz +150 ppm, 20 ms flagged dropouts every ~7 min, starts 5 s late.
Timestamp jitter ±1 ms uniform (mic ±0.5 ms) plus 0.5 % late spikes up to 8 ms; engine thread
hiccups of 120/140/300 ms. Markers (impulses at known true capture times) are located in each
decoded separate track; the offset is exactly the A/V error vs. video on the same clock.
Assertions: max |error| < 2 ms (after 30 s), last-window max < 1 ms, RMS < 0.5 ms, drift
estimate within 25 ppm, max buffering < 0.75 s, no overflow.

4 h, production config (48 kHz, sinc, priming 2112), release:
```
Game:  skew +300 est +299.8 ppm | markers 3587 missing 0 | err mean +14.4 rms 30.5 max 401.3 µs final 78.6 µs | buffered max 320.9 ms overflow 0
Voice: skew −300 est −301.0 ppm | markers 3561 missing 0 | err mean +14.8 rms 32.7 max 619.2 µs final 69.1 µs | buffered max 321.0 ms overflow 0
Mic:   skew +150 est +149.2 ppm | markers 3593 missing 0 | err mean  +5.2 rms 12.6 max  45.0 µs final 30.0 µs | buffered max 311.7 ms overflow 0
```
(max buffering = 150 ms deadline + the injected 300 ms engine stall; steady state ≈ 170 ms.)
The same 4 h scenario also runs in the default debug suite at a 1/24-scaled sample rate with
the linear kernel (timing behaviour is rate-independent; 1 sample = 500 µs, so quantisation is
coarser), and a 3-minute full-rate sinc run:
```
4 h scaled:  Game max 517 µs final 78 µs | Voice max 1077 µs final 691 µs | Mic max 49 µs final 27 µs | drift est. within 0.8 ppm
3 min 48 kHz: Game max 140 µs | Voice max 323 µs | Mic max 30 µs
```

### Benchmark — DSP chain CPU cost
Method: `cargo run -p csl-audio --release --example dsp_bench`. Feeds 120 s of audio in 10 ms
ticks: Game 48 kHz f32 stereo (+250 ppm), Voice 48 kHz f32 stereo (−180 ppm), Mic 44.1 kHz i16
mono (+90 ppm) as raw device bytes → `Downmixer` → `EngineCore` (sync, sinc resampling, gain,
mix, limiter ×4, meters, 4 tracks to a null encoder). Wall time / ticks; 5 runs after warm-up,
median. Host: shared 4-vCPU Intel Xeon @ 2.1 GHz container, load average ≈ 2.3 from other agents.

| Workload | µs per 10 ms of audio | % of one core |
|---|---|---|
| 3 sources → 4 tracks, AAC excluded | **103.5** (runs 100.5–111.3) | **1.03 %** |

AAC encoding (MF MFT, 4 tracks) is not measurable here; to be measured on Windows (checklist).
Headroom exists if needed (explicit SIMD for the 32-tap dot products, skipping per-track
limiters when gains ≤ 1).

### Hardware validation checklist (Windows 10 19041+ / Windows 11, Rust + Discord running)
1. `list_devices()` shows all active mics/outputs with friendly names; `is_default` correct.
2. Game: start `AudioEngine` before and after launching `RustClient.exe`; Game track contains
   only game audio (no Discord/browser), source re-attaches after the game is restarted (≤ 2 s).
3. Voice: Discord in a call — Voice track contains other participants, not game audio; works
   with Discord started before/after the engine and after a Discord restart / update (root PID
   change). Check Discord PTB/Canary via `voice_process_names`.
4. Process loopback timestamps: log `qpc_pos` vs `now_us()` and `device_pos` continuity in
   process-loopback mode (if positions are 0/stalled the filter must disable them — verify
   `stats().sources[..].discontinuities` stays ~0 in a clean session).
5. Silence behaviour: with the game muted/paused, confirm whether process loopback keeps
   delivering (silent-flag) packets or stops (both are handled; note which for docs).
6. Microphone: selected device, default device, unplug USB mic mid-session (→ `AudioDeviceLost`
   recoverable error, fallback to default, switch back on re-plug), change default device in
   Windows settings (reopen when following default).
7. Fallback: on a Windows 10 1909 VM, game audio falls back to system loopback (warning
   logged), Voice reports "process loopback unsupported".
8. **AAC priming**: feed a click at a known timeline index through `MfAacEncoder`, write the
   AUs to ADTS (`aac::adts_header`) or MP4, decode with `ffmpeg -i x.aac -f f32le`, measure the
   click offset → set `MF_AAC_PRIMING_SAMPLES` (currently assumed 1024). Also confirm the MF
   `MF_MT_USER_DATA` ASC equals `11 90` (log line) and one AU is produced per 1024 samples.
9. **A/V sync end-to-end** with Agent 02's muxer: record a clap/beep test (e.g. a video of a
   flashing screen + click played by a test app), check offset < 5 ms in the saved MP4 at
   start and after a 4 h session; check `drift_ppm` values are plausible (|ppm| < 300).
10. Long run (4 h): stats show bounded `buffered_frames`, `underruns`/`late_frames` ≈ 0, no
    growth in memory/handles; CPU of the capture + engine threads < 1–2 % of one core
    including AAC (Task Manager / ETW).
11. Bitrate snapping (e.g. 140 kbit/s → 128) and 44.1 kHz output setting.
12. MMCSS: verify registration succeeds (no warning) and capture survives heavy game CPU load
    without discontinuities.
13. **Engine wake-ups and emission timing** (added T2.84; T2.76 event-driven engine, review
    T77-08). During the item 10 run (game + Discord voice + mic), note the system timer
    resolution (`powercfg /energy` report, or Sysinternals ClockRes) and whether another app
    (browser, the game) raised it. Read the final `AudioStats` (returned by
    `AudioEngine::stop()`) and check:
    * `engine_wakeups` ≈ 90–110 per second of capture (about 2 per 21.3 ms block plus 10/s
      for stats). About 200/s or more means a source did not accept the waker and the engine
      fell back to 5 ms polling (still correct, but costs CPU).
    * `emit_lateness_mean_us` ≈ 5–10 ms (Linux real-time test 5.6 ms; simulation 7.9 ms with
      either an exact or a 15.625 ms-tick timer). A mean of 16 ms or more means blocks wait for
      timed wake-ups instead of WASAPI packet notifications. Report it.
    * `ready_blocks / blocks_emitted` ≥ 0.95 in a clean session. The rest went out at the
      150 ms deadline because a source was silent or underran. Record `emit_lateness_max_us`
      without a threshold: it is bounded by the deadline plus one tick and is dominated by
      sources resuming after silence.
    * `underruns` and `late_frames` ≈ 0 (item 10), and the item 9 A/V offset is unchanged.
      Wake-up timing never enters `pts_us`.
14. **Two voice apps at once; one quits mid-recording** (added T2.90, F-03d). Settings: voice
    on, `separate_tracks` on, `voice_process_names = ["Discord.exe", "ts3client_win64.exe"]`
    (or TeamSpeak 5 `TeamSpeak.exe` / Mumble `mumble.exe`). Rust running.
    1. Start Discord and TeamSpeak, each in a call with a different person talking (or play a
       distinct test tone into each), then start recording. Log shows two "voice app found:
       capture slot assigned" lines (slots 0 and 1) and two "audio capture started ...
       voice slot N" lines. Both voices are audible in the Voice track, neither is doubled
       or echoed (helper processes not captured twice), and no game audio is in it.
       `stats().sources[Voice].inputs` has 2 entries, both `attached` and `active`.
    2. Quit TeamSpeak mid-recording (tray > Quit). Within about 3 s the log shows "voice app
       gone: capture slot released" and the slot reopens as waiting. Discord continues
       without a gap or click; the recording, the Voice track and the A/V offset (item 9)
       are unaffected; `inputs[1].attached` becomes false and its `underruns` stop
       increasing. Save a clip spanning the quit: the Voice track is continuous.
    3. Start TeamSpeak again: it is captured again within about 3 s (slot re-assigned,
       `reanchors` +1), without restarting the recording.
    4. Talk loudly in both at once: `sources[Voice].track_limited_frames` rises, no audible
       clipping. Note the value.
    5. Optional: add `steam.exe` to the list while the game runs: a warning "its process
       tree contains the game" is logged and Steam is not captured (otherwise the game would
       be recorded as voice). Confirms that Toolhelp lists processes in creation order (the
       PID-reuse guard relies on it); record any counter-example.

### Verified vs. type-checked only
* Verified by tests on Linux: everything outside `src/win/`.
* Type-checked only (cargo check/clippy for x86_64-pc-windows-msvc): `src/win/*`
  (WASAPI, MMDevice notifications, Toolhelp, MF AAC), `clock::now_us` on Windows.

### Contract change requests (none implemented; all additive)
1. `csl_contracts::desktop`: `AudioDeviceInfo { id, name, kind: "input"|"output", is_default }`
   for the settings UI device picker (mirror of `csl_audio::devices::AudioDevice`).
2. `csl_contracts::recorder::RecorderStatus`: optional
   `audio: Vec<AudioSourceStatus { role, active, peak_dbfs, rms_dbfs, drift_ppm, underruns }>`
   (`#[serde(default)]`) so the desktop VU meters can be fed from the recorder process.

### Dependencies on other agents
* **Agent 02 (recorder/muxer):**
  - Consume `AudioEngine::frames()` continuously (bounded channel; drops if not drained).
  - Use `pts_us` as the decoded-PCM time of each AU (priming already applied); `mp4a` track
    timescale = `sample_rate`, sample duration 1024, `esds` with `audio_specific_config`.
  - On clip cut at `T`: start one AU before the first AU covering `T` (MDCT pre-roll) and
    write an `elst` with `media_time = round((T − pts_first)·rate/1e6)`; optionally `sgpd/sbgp`
    `roll` with distance −1.
  - Audio arrives up to ~150 ms (+ 21 ms block + encoder delay ≈ 200 ms) after capture time;
    include that in "end of clip" readiness (post-roll is 4 s, so normally irrelevant).
  - Pass the game exe from `VideoSettings.capture_target` via
    `EngineOptions.game_process`; forward `take_errors()` as `RecorderEvent::Error`.
  - Every track starts at `epoch_us()` and is continuous (silence when a source is absent).
* **Agent 07 (desktop UI):** VU meters from `stats()` (peak/RMS dBFS per source + mix, ~10 Hz);
  device pickers from `list_devices()`; `set_volumes` is live; enabling a source that was
  disabled at start needs a pipeline restart (Configure).
* **Agent 01:** contract requests above; choose a single `windows` crate version workspace-wide.

### Outstanding issues
* MF AAC priming value unverified (affects absolute A/V offset by up to ~21 ms if wrong).
* Windows code never executed; process-loopback QPC/device-position semantics unverified.
* ~~Voice targets the first running name of `voice_process_names` only (no simultaneous
  Discord + TeamSpeak capture).~~ Resolved in T2.90 (every running voice app, cap 4).
* System-loopback fallback mixes Discord into Game (documented limitation).
* Default debug test suite spends ~70 s in csl-audio (4 h scaled + 3 min full-rate sims) on
  the shared box.

### Recommended next steps
1. Run the hardware checklist on a Windows 11 + Windows 10 1909 machine; fix priming.
2. Windows CI job: `cargo test -p csl-audio` (pure parts) + an MF AAC smoke test
   (encode 1 s of tone, check AU count and ASC) — hosted runners have the in-box AAC MFT.
3. Integrate with Agent 02's muxer and run the clap-test A/V measurement.

## 2026-12-07 — T2.76 Audio engine efficiency (code review m-19)

### Tasks completed
1. **No more fixed 5 ms polling.** The engine thread now waits on a wake hub (mutex + condvar)
   instead of calling `sleep(poll_interval)`.
   * Control messages (`set_volumes`, stop/drop) wake it at once in every mode, so shutdown no
     longer waits out a sleep.
   * New `CaptureSource::set_waker(SourceWaker) -> bool` (default `false`). A source that queues
     events from its own thread keeps the waker and calls `packets()` after queueing packets or
     `event()` after queueing a route change or error. Route and error events wake the engine at
     once, which keeps the SEC-301 route warning prompt. `WasapiSource` opts in.
   * When every source opts in, the thread sleeps until `EngineCore::next_block()` says the
     pending block can be emitted, or until stats are due (every 100 ms). A block can be
     emitted once its end has passed and every source that lacked it has delivered since, or
     once it is overdue (end + 150 ms deadline). The times are rounded up to the microsecond
     on which `process` emits, which a test checks. A single wait is capped at 100 ms.
   * The emission rule is unchanged. A block still goes out when all sources cover it or when
     it is overdue; the engine now notices that up to one poll period sooner.
   * When any source does not opt in (pull sources such as the test `ToneSource` or
     csl-capture's `SynthAudioSource`), the engine polls every `poll_interval` as before.
2. **Bounded-wait frame send.** `FrameSender::send_all` replaces the bare `try_send`. When the
   channel is full, it retries every 1 ms until `EngineOptions::frame_send_timeout` (new field,
   default 20 ms, under one AAC frame) and only then drops.
   * The timeout is one budget per batch, so a stalled consumer delays an engine step by at
     most 20 ms, not 20 ms per frame.
   * A disconnected consumer drops at once.
   * Drops are still counted in `frames_dropped`. The stop flush uses the same rule.
   * std `SyncSender` has no `send_timeout` on stable. I did not add crossbeam because it
     would change the `frames()` receiver type that csl-capture uses.
3. **No allocation per WASAPI packet.** New `CaptureSource::recycle(Vec<f32>)` (default: drop).
   The engine hands back each packet's sample buffer after `push`. `WasapiSource` returns it to
   its capture thread over a bounded pool (32 buffers; extra buffers are freed). `drain` takes
   a cleared buffer from the pool and allocates only when the pool is empty.
4. `AudioStats::engine_wakeups` (new field) counts engine wake-ups. `NextBlock` and
   `SourceWaker` are re-exported from the crate root.

`clock.rs` was not touched (T2.75). Everything is additive: `EngineOptions` gains a field
(csl-capture uses `..default()`), and the trait gains methods with default bodies.

### Files modified
* `crates/csl-audio/src/engine.rs`: wake hub, `SourceWaker`, `NextBlock`,
  `EngineCore::next_block`, `FrameSender`, engine thread loop, options/stats fields, 5 tests.
* `crates/csl-audio/src/lib.rs`: re-exports.
* `crates/csl-audio/src/win/capture.rs`: `EngineLink` (event channel + waker + buffer pool),
  `set_waker` / `recycle` for `WasapiSource`.

### Tests (new)
* `next_block_matches_process_emission_times`: `process` emits nothing 1 µs before
  `end_us` / `overdue_us` and emits exactly one block at that time. Also checks the `missing`
  mask.
* `bounded_send_waits_for_room_instead_of_dropping`: a full channel is drained 20 ms later and
  nothing is dropped.
* `bounded_send_drops_after_one_timeout_per_batch_and_counts`: 6 frames into a stalled
  1-slot channel give sent 1 and dropped 5 after one 200 ms budget, not 5 × 200 ms. A
  disconnected consumer drops at once.
* `event_driven_engine_wakes_per_block_not_per_poll_and_stops_at_once`: three WASAPI-like
  push sources, `poll_interval` set to 1 h. The Mix has no gaps, nothing is dropped, buffers
  are reused, stop is prompt, and there are ≤ 3 wake-ups per block. Measured: 96 wake-ups for
  48 blocks in 1.024 s, 93.8/s.
* `polling_engine_wakes_for_control_messages_and_stop`: with pull sources and a 1 h poll
  interval, `set_volumes` and `stop` each wake the thread once.

### Verification
```
cargo fmt --all --check                                        → clean
cargo clippy --workspace --all-targets -- -D warnings          → clean
cargo test -p csl-audio      → test result: ok. 63 passed; 0 failed; 1 ignored (65.8 s)
cargo test -p csl-capture    → ok. 74 passed; 2 ignored / 1 passed / 5 passed
cargo check --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture → Finished
cargo clippy --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture --all-targets -- -D warnings → clean
```

### Measurement (Linux dev container, not committed; for Agent 10)
* **Method:** a temporary `#[ignore]` test, not committed, run with `cargo test --release`.
  * Three push sources (10 ms, 48 kHz stereo tone packets in real time, as in the new test)
    feed a threaded `AudioEngine` with `PcmTestEncoder`, so there is no AAC.
  * Each run measures a 20 s window after 1 s of warm-up and alternates event-driven and
    polling mode (same source with `set_waker` returning `false`).
  * Engine-thread CPU is the first field of `/proc/self/task/<tid>/schedstat` (ns on-CPU)
    for the thread named `csl-audio-engin`. Wake-ups are `AudioStats::engine_wakeups`.
  * Machine: 4 vCPU container.
* **Results:**
  * Event-driven: 101.3 and 102.5 wake-ups/s; 1.50 % and 1.49 % of one core.
  * Polling (5 ms): 191.8 and 192.2 wake-ups/s; 1.71 % and 1.62 % of one core.
  * Both modes: 3 936 frames, 0 dropped.
* **Reading:** wake-ups roughly halve. Engine-thread CPU drops by about 0.1–0.2 points of one
  core, about 8–12 %, because the resampler and mixing dominate. This says nothing about
  Windows, WASAPI or MF AAC cost. The per-packet allocation saving was not measured.

### Outstanding issues
* Windows path type-checked only: WASAPI waker and buffer pool are not run on hardware. Add
  to hardware checklist item 10 (CPU / 4 h run): confirm `engine_wakeups` ≈ 100/s with game +
  mic, and no change in underruns or latency.
* On Windows, condvar timeouts follow the system timer resolution (as the old 5 ms sleep
  did), so a block-end wake-up can be up to one timer tick late. Emission still happens by the
  same rule.
* Event-driven mode costs about 2 wake-ups per block: one at the block end, and one when the
  last missing source delivers. The first is often useless (packets that arrived before the
  block end cannot normally complete it). I did not suppress it because sync phase correction
  could make such a packet complete the block, and suppressing it would then add latency.

### Dependencies on other agents
* **Agent 10:** record the measurement above in BENCHMARKS.md (method included) and the
  Windows CPU figure when hardware is available. Review item m-19's "record the CPU cost".
* **Agent 02:** none required. The `frames()` consumer behaviour is unchanged, except that a
  briefly slow consumer now loses no frames within 20 ms. `EngineOptions` gained
  `frame_send_timeout`; csl-capture already uses `..default()`.

### Recommended next steps
1. Windows hardware run of the checklist with the new `engine_wakeups` stat.
2. If more CPU matters, profile the sinc resampler and mixer, which dominate engine-thread
   time, before working on wake-ups.

## 2026-12-07 — T2.84 Windows wake-up granularity and prompt-stop tests (review T77-08)

### Tasks completed
1. **Windows timer granularity: decision and handling.** On Windows a timed condvar wait
   (`Condvar::wait_timeout`) is rounded up to whole milliseconds and ends on the next system
   timer tick (15.625 ms by default). Since Windows 10 2004, finer ticks are not guaranteed
   unless this process raises the resolution itself. A timed wake-up of the event-driven
   engine can therefore be up to about 16.6 ms late. Decision:
   * **Source notifications are the primary trigger and the timer is only a backstop.** A
     condvar notify ends the wait at once on every platform. In steady state the packet that
     completes a block arrives after the block end, so its notification emits the block. Any
     notification also re-checks the timer deadlines, so a late timer adds at most about one
     packet period (10 ms) while any source delivers. It adds up to one tick on top of the
     150 ms deadline only when every source is silent.
   * **Deadlines stay absolute and exact.** No early margin: on a tick grid, asking for the
     exact deadline already gives the first tick at or after it. An earlier request only adds
     a wake-up that finds the block not ready. Each wake-up re-checks the deadline against the
     clock, so lateness cannot accumulate. Wake-up timing never enters `pts_us`, so there is
     no A/V drift.
   * **No `timeBeginPeriod`.** It would cost power for the whole session to save at most one
     tick, on a path with a 150 ms budget and no sync effect.
   * The wait decision is now a pure function, `wake_deadline(plan, timer, state, now)`,
     plus `timed_wait`. The engine thread and the simulation both call the same code. The
     behaviour is unchanged (same conditions as T2.76). It is documented in a new module-doc
     section, "Wake-up timing and timer granularity".
2. **Measurement hooks for the hardware run.** `AudioStats` gains three additive fields:
   * `ready_blocks`: blocks emitted with every source present.
   * `emit_lateness_mean_us` and `emit_lateness_max_us`: `now − block end` at the emission of
     those blocks, since start.
   * The review asked for "emission lateness (`now − end_us`)". Blocks emitted at the deadline
     are excluded, because they are underruns, not wake-up delay.
3. **Simulation of the event-driven engine (`sim.rs`).** New `WakeModel::EventDriven(TimerModel)`:
   * It runs the production `wake_deadline` with a notification at each packet delivery
     (outages deliver nothing).
   * Timed waits end exactly (`Exact`) or per the Windows model (`Tick`: round up to whole
     ms, then to the 15.625 ms tick grid).
   * The existing polling simulations are unchanged (`WakeModel::Polling`), with identical
     figures.
4. **"Stops at once" tests tightened from 30 s to 500 ms** (`PROMPT_STOP`, shared helper
   `assert_prompt_stop`).
   * What `stop()` costs: one wake-up (a notify, µs), `finish` of a few blocks through the
     PCM test encoder, one frame batch, and joining the sources one by one. A push source
     sleeps up to 10 ms between packets.
   * Measured: 0.6–2.8 ms with one pull source and 12–33 ms with three push sources.
   * 500 ms is about 15× the slowest measured stop. That leaves room for a loaded CI runner
     to deschedule the test for several time slices. The bound still fails any engine that
     waits out its poll interval (1 h in both tests) or regresses to a multi-second stop.
   * The polling test has no packet wake-ups, so it proves the urgent stop notification
     itself.

### Files modified
* `crates/csl-audio/src/engine.rs`:
  * module docs (Windows wake-up behaviour);
  * `wake_deadline` / `timed_wait` (extracted from `WakeHub::wait_event_driven`);
  * `pub(crate)` on `STATS_INTERVAL_US`, `WakeState` and `source_bit`, for the simulation;
  * `AudioStats::{ready_blocks, emit_lateness_mean_us, emit_lateness_max_us}` and the
    `EngineCore` counters;
  * 2 new tests, and the tightened stop assertions.
* `crates/csl-audio/src/sim.rs`:
  * `WakeModel`, `TimerModel`, `WakeFigures`, `SimSource::next_delivery`;
  * `run` refactored into `SimEngine::{step, next_wake}`;
  * 3 new tests.
* `docs/agents/AGENT-03-audio.md`: hardware checklist step 13 (text below), and this section.

### Tests (new)
* `engine::tests::wake_deadline_runs_on_notifications_and_sleeps_to_absolute_deadlines`:
  * It runs at once on urgent, on a reached timer, on a reached overdue time, and when the
    block end is reached with every missing source delivered.
  * Otherwise it sleeps to the exact block end, or to the stats/overdue backstop.
  * A wake-up one Windows tick late runs at once.
  * `timed_wait` is between 1 µs and 100 ms.
* `engine::tests::emission_lateness_counts_ready_blocks_from_their_end`: lateness 3 ms and
  7 ms gives mean 5 ms and max 7 ms. In a catch-up step, each block is measured from its own
  end. An overdue block is not counted.
* `sim::tests::windows_timer_model_rounds_up_to_ms_then_tick`: the model ends on the tick
  grid, is never early, and is less than 1 ms + 1 tick late (100 000 random cases).
* `sim::tests::four_hours_event_driven_windows_timer_scaled_rate`: the 4 h drift scenario
  (±300 ppm skew, jitter and spikes, flagged dropouts, stalls, engine hiccups) driven by the
  event-driven engine on the Windows tick model.
  * It passes the same A/V bounds as the polling engine. Figures are identical to the
    polling run: max error 517 / 1077 / 48.5 µs, final 78 / 691 / 27 µs.
  * Overdue emission timer lateness is ≤ 9.3 ms (bound < 16.6 ms).
  * 27 820 of 28 124 blocks were complete; their mean emission lateness is 7.4 ms.
* `sim::tests::event_driven_exact_vs_windows_timer_full_rate`: 48 kHz timeline, 120 s, a 3 s
  window with every source silent, exact vs Windows timer.

  | Timer | Engine runs per block | Mean lateness, complete blocks | Max lateness | Overdue timer late by |
  |---|---|---|---|---|
  | Exact | 2.05 | 7 892 µs | 128.7 ms | 0 µs |
  | Windows | 1.99 | 7 902 µs | 133.8 ms | ≤ 16 083 µs |

  * The A/V figures are identical for both timers.
  * The assertions are:
    * the Windows mean is within 1 ms of the exact mean;
    * the Windows max is within one tick plus 1 ms of the exact max;
    * the overdue timer is late by < 16.6 ms on Windows and ≤ 1 µs on the exact timer;
    * there are fewer than 3 runs per block.
  * The 128 ms max is data arrival: a source resuming after a stall completes a block late.
    It is not wake-up delay, and both timers show it.
* The real-time test `event_driven_engine_wakes_per_block_not_per_poll_and_stops_at_once` now
  also prints emission lateness. On Linux: mean 5.6–5.8 ms, max 14–15.5 ms, about 102
  wake-ups/s.

### Verification
```
cargo fmt --all --check                                        → clean
cargo clippy --workspace --all-targets -- -D warnings          → clean
cargo test -p csl-audio      → test result: ok. 68 passed; 0 failed; 1 ignored (44–55 s)
cargo test -p csl-capture    → ok. 77 passed; 2 ignored / 1 passed / 1 passed / 5 passed
cargo check --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture → Finished
cargo clippy --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture --all-targets -- -D warnings → clean
```
Flakiness check: the whole `csl-audio` lib suite (68 tests, in parallel, so the two stop tests
run alongside the heavy simulations) ran 10 times in a loop. Result: 10 × "ok. 68 passed; 0
failed". Stop times per run, in ms (pull-source test / three-push-source test):
2.4/27.7, 1.3/17.2, 2.8/14.2, 2.3/26.3, 2.3/26.1, 1.5/33.2, 0.7/12.1, 1.3/27.6, 2.1/15.9 and
0.6/23.6. The worst is 33 ms against the 500 ms bound.

### Proposed hardware checklist item (exact text, added as step 13 of the "Hardware validation checklist" in this file)
```
13. **Engine wake-ups and emission timing** (added T2.84; T2.76 event-driven engine, review
    T77-08). During the item 10 run (game + Discord voice + mic), note the system timer
    resolution (`powercfg /energy` report, or Sysinternals ClockRes) and whether another app
    (browser, the game) raised it. Read the final `AudioStats` (returned by
    `AudioEngine::stop()`) and check:
    * `engine_wakeups` ≈ 90–110 per second of capture (about 2 per 21.3 ms block plus 10/s
      for stats). About 200/s or more means a source did not accept the waker and the engine
      fell back to 5 ms polling (still correct, but costs CPU).
    * `emit_lateness_mean_us` ≈ 5–10 ms (Linux real-time test 5.6 ms; simulation 7.9 ms with
      either an exact or a 15.625 ms-tick timer). A mean of 16 ms or more means blocks wait for
      timed wake-ups instead of WASAPI packet notifications. Report it.
    * `ready_blocks / blocks_emitted` ≥ 0.95 in a clean session. The rest went out at the
      150 ms deadline because a source was silent or underran. Record `emit_lateness_max_us`
      without a threshold: it is bounded by the deadline plus one tick and is dominated by
      sources resuming after silence.
    * `underruns` and `late_frames` ≈ 0 (item 10), and the item 9 A/V offset is unchanged.
      Wake-up timing never enters `pts_us`.
```

### Outstanding issues
* Still type-checked only on Windows. The tick model is a model, not a measurement. The real
  WASAPI delivery cadence and the timer resolution in effect need the step 13 hardware run
  (P-WIN).
* The 120 s comparison uses the linear kernel for debug-build speed (9.5 s). Wake-up timing
  does not depend on the kernel. A sinc run of the same test (about 58 s in debug) gave the
  same lateness figures (7 892 vs 7 902 µs became 8 222 vs 8 232 µs) and identical A/V figures.
* `cargo test -p csl-audio` wall time is about 48–55 s. The new 4 h event-driven simulation
  costs about as much CPU as the existing 4 h polling one (about 46 s each, run in parallel).

### Dependencies on other agents
* **Lead:** in `docs/release/release-checklist.md` §5, the Audio line says "12 steps". Change
  it to "13 steps" and add the step 13 check to its list. Proposed line:
  `- [ ] **Audio**: full checklist in docs/agents/AGENT-03-audio.md ("Hardware validation
  checklist", 13 steps): Game/Voice track isolation, Discord restart, device unplug, Windows 10
  1909 fallback, AAC priming constant, **A/V offset < 5 ms at start and after 4 h**, 4 h run
  bounded, engine wake-ups ≈ 100/s and emission lateness (step 13).`
* **Agent 02 (optional, helps step 13):** in `crates/csl-capture/src/audio.rs`
  `CslAudioFeed::stop`, add `engine_wakeups`, `blocks_emitted`, `ready_blocks`,
  `emit_lateness_mean_us`, `emit_lateness_max_us` and `latency_us` to the "audio feed
  stopped" `tracing::info!`. Hardware testers then get the figures from the log without a
  debugger. The fields are additive, and nothing else changes for csl-capture.
* **Agent 10:** BENCHMARKS.md may cite the simulated figures above, labelled as a model
  (method: the `sim.rs` event-driven model). The Windows numbers come from step 13.

### Recommended next steps
1. Run the P-WIN hardware session with checklist step 13. If `emit_lateness_mean_us` is 16 ms
   or more, first check that the WASAPI sources call `SourceWaker::packets()`, before changing
   any timer setting.
2. Only if hardware shows a real problem, consider a high-resolution waitable timer
   (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) for the backstop. Keep it in `src/win/` and do
   not use `timeBeginPeriod`.

## 2026-12-07 - T2.90 Several voice apps captured at once (F-03d)

### Tasks completed
1. **Process selection (`procs::select_capture_roots`, platform-independent).** Every
   distinct process-tree root of the configured voice executables is selected:
   * A matching process is a root unless one of its ancestors also matches. The ancestor walk
     crosses unlisted processes, so a listed app launched by another listed app (or Discord's
     helper processes) is not captured twice. Process loopback with
     `INCLUDE_TARGET_PROCESS_TREE` already captures it in the parent's tree.
   * A parent link is trusted only if the parent is listed **before** the child in the
     Toolhelp snapshot (creation order). A stale parent PID that was reused by a newer process
     is not treated as an ancestor. This also rules out PID-reuse cycles. It is a heuristic:
     hardware step 14.5 checks it.
   * A root whose tree contains the game (`EngineOptions::game_process`) is **not** captured
     and a warning is logged. Example: `steam.exe` launches `RustClient.exe`, so capturing it
     would record the game audio as voice.
   * Order: the main root of each name (largest tree, then lowest PID) in list order, then
     second instances. A capped capture therefore covers every listed app before it covers a
     second instance of any of them.
2. **Slots and the process group (`procgroup`, new, platform-independent).**
   * `VOICE_SOURCE_CAP = 4`. `voice_slot_count(names) = clamp(names.len(), 1, 4)`: one slot
     per configured app. With one name (the default), the cost is unchanged: one capture
     thread, as before.
   * `SlotTable::update` keeps assignments stable. A slot keeps its process while that
     process is wanted. A gone process frees its slot, and new roots take free slots in
     priority order. A running capture is never pre-empted; roots beyond the cap are
     reported and logged.
   * `ProcessGroup` is shared by the slots' capture threads. It takes at most one Toolhelp
     snapshot per second for all slots (`VOICE_GROUP_REFRESH`). A failed snapshot keeps the
     running captures. It logs assignments, releases, game-tree exclusions and over-cap apps
     when they change.
3. **Engine: several sources of one role (`engine.rs`).**
   * `EngineCore::new` accepts a role more than once. Each source of a role is an *input*
     with its own `SourceSync` (drift PI loop, resampler, re-anchoring) and `TimelineFifo`.
   * The role's block is the sum of its inputs, then the role's `GainRamp`. A role has one
     track, one meter and one `SourceStats` entry, so the track layout, `meter_roles`,
     `source_status` (one Voice VU) and the muxer are unchanged.
   * **Mixing policy:** the same as the Mix track, which already sums game, voice and mic:
     `f32` sum, then the existing zero-latency −1 dBFS limiter on the role's own track and on
     the mix. Nothing is clipped. Limited frames are counted: `Limiter::limited_frames`,
     `SourceStats::track_limited_frames` and `AudioStats::mix_limited_frames` are new.
   * **New `SourceEvent::Attached` / `SourceEvent::Detached`.** A detached input holds up no
     block (it is excluded from `ready` and from `NextBlock::missing`), counts no underruns
     and mixes as silence. What it buffered before detaching is still mixed. Sources start
     attached, so Game, Mic and every existing source behave exactly as before. This is
     what keeps the event-driven engine prompt with empty voice slots: before, a silent
     Voice source held every block until the 150 ms deadline.
   * `SourceStats` now aggregates its inputs: sums of the counters, maximum buffer figures,
     the clock figures of the first active input, and the widest route. Per-input figures are
     in `SourceStats::inputs: Vec<InputStats>` (new; includes `attached`, `active`,
     `peak_dbfs`, `drift_ppm`, `underruns`, `late_frames`, `reanchors`, `packets`).
   * Appear/disappear does not restart the track. A restarted app's stream is re-anchored by
     the existing `SourceSync` logic (gap > 250 ms), or bridged with silence if the gap is
     shorter.
4. **Windows glue (`win/`, type-checked only).**
   * Voice creates one `WasapiSource` per slot with the new
     `StreamTarget::ProcessSlot { group, slot }`. Threads are named `csl-audio-voice-N`.
   * A slot thread asks the group for its process. With none (or unsupported OS) it waits
     (2 s re-check) and reports `Detached`. It reports `Attached` before the first packet of
     an opened stream, and `Detached` after a stream error ends the stream. It reopens when
     the group says its app exited or was replaced, the same 2 s watch as before, now through
     the shared group snapshot. It never falls back to system loopback (SEC-301).
   * Game still uses `StreamTarget::ProcessLoopback` and `select_first_running` (unchanged).
5. **Default voice names: unchanged (`["Discord.exe"]`).** No names are added.
   * The default lives in `csl-contracts` (not my area). Users already add apps with
     `voice_process_names`, which `settings_store.rs` validates; up to 16 names, and 4 are
     captured at once.
   * Capturing more apps by default would record voice chat users did not choose (privacy,
     ADR-0013 opt-in spirit).
   * **`steam.exe` must not be a default.** It is the game's parent, so its tree contains
     the game. It is now excluded automatically while the game runs. Steam in-game voice for
     Rust is played by `RustClient.exe` itself, so it is already in the Game track.
   * Executable names for users who ask: TeamSpeak 3 `ts3client_win64.exe`, TeamSpeak 5
     `TeamSpeak.exe`, Mumble `mumble.exe`, Discord PTB/Canary `DiscordPTB.exe` /
     `DiscordCanary.exe`.

### Files created / modified
* `crates/csl-audio/src/procgroup.rs` (new): `VOICE_SOURCE_CAP`, `voice_slot_count`,
  `SlotTable`, `SlotChange`, `SlotUpdate`, `ProcessGroup`, `SnapshotFn`; 3 tests.
* `crates/csl-audio/src/procs.rs`: `ProcessTarget`, `RootSelection`,
  `select_capture_roots`; 4 tests.
* `crates/csl-audio/src/engine.rs`:
  * `InputSlot` / `SourceSlot` split and `input_map`;
  * `SourceEvent::{Attached, Detached}` and `EngineCore::set_attached`;
  * `InputStats`, plus `SourceStats::{inputs, track_limited_frames}` and
    `AudioStats::mix_limited_frames`;
  * module docs;
  * 3 tests.
* `crates/csl-audio/src/mixer.rs`: `Limiter::limited_frames`, test assertions, and a broken
  doc link fixed.
* `crates/csl-audio/src/sim.rs`:
  * per-source marker analyzers on a chosen channel, so two apps share one track;
  * `SimSourceCfg::{marker_channel, absent}`, with `Attached`/`Detached` driven by the
    absence windows;
  * `check` uses per-input stats;
  * `two_voice_apps_scenario` and `two_voice_apps_absences`;
  * 2 tests.
* `crates/csl-audio/src/lib.rs`: `pub mod procgroup`, the `InputStats` re-export and crate
  docs.
* `crates/csl-audio/src/win/mod.rs`, `win/capture.rs`: slot sources (see 4).
* `docs/agents/AGENT-03-audio.md`: hardware checklist step 14, the outstanding-issue entry
  struck through, and this section.

### Tests (new: 12; csl-audio 68 → 80)
* `procs::tests::every_voice_app_root_is_selected_once`: Discord, TeamSpeak and Mumble each
  captured once from their root; name order is priority.
* `procs::tests::nested_listed_apps_are_deduplicated_across_intermediates`
* `procs::tests::reused_parent_pid_is_not_an_ancestor`: includes a PID-reuse cycle.
* `procs::tests::game_trees_are_excluded_and_second_instances_come_last`
* `procgroup::tests::slot_count_is_capped`
* `procgroup::tests::slot_table_is_stable_and_capped`: start, a higher-priority app arriving,
  over-cap, quit and slot reuse, restart with a new PID.
* `procgroup::tests::group_refreshes_at_most_once_per_interval_and_survives_snapshot_errors`
* `engine::tests::voice_inputs_are_summed_into_one_track_and_limited_not_clipped`: 0.2 + 0.3
  gives a 0.5 Voice track. 0.6 + 0.6 is held at −1 dBFS: peak ≤ threshold, more than 40 000
  limited frames counted.
* `engine::tests::voice_input_appears_and_disappears_without_a_gap`:
  * An attached silent slot holds blocks for 150 ms. After `Detached`, latency is under
    25 ms.
  * The app starting and quitting changes the Voice track 0.2 → 0.5 → 0.2 on the right
    samples.
  * The track and mix are gap-free (contiguous pts), with 0 underruns and 0 late frames for
    the absent app.
* `engine::tests::threaded_engine_does_not_wait_for_a_detached_voice_slot` (real threads,
  event-driven):
  * With a detached empty slot, ≥ 80 % of blocks are complete. With a silent attached slot,
    ≤ 10 % are.
  * `source_status` still has one Voice entry.
* `sim::tests::four_hours_two_voice_apps_appear_and_disappear_scaled_rate`: 4 simulated
  hours, event-driven engine on the Windows 15.625 ms timer model. Voice app 1 runs at
  −300 ppm, 44.1 kHz. Voice app 2 runs at +200 ppm, 48 kHz, without device positions, and is
  absent for the first 24 min, quits for 24 min at 1 h 12 min, quits for 37 s at 2 h 48 min
  and restarts within 0.2 s at 3 h 36 min. Results:

  | Source | Markers (missing) | Max error | Final | Drift est. |
  |---|---|---|---|---|
  | Game | 3586 (0) | 517 µs | 78 µs | +299.8 ppm |
  | Voice app 1 | 3561 (0) | 1077 µs | 691 µs | −300.5 ppm |
  | Voice app 2 | 2871 (0) | 833 µs (just after the 0.2 s restart) | 63 µs | +199.7 ppm |
  | Mic | 3592 (0) | 48.5 µs | 27 µs | +149.2 ppm |

  * 3 anchors for app 2, 0 underruns, 0 overflow.
  * 27 816 of 28 124 blocks complete (> 90 % asserted).
  * Same A/V bounds as the single-app runs: max < 2 ms, final < 1 ms, rms < 0.5 ms, drift
    estimate within 25 ppm.
  * Game, Voice app 1 and Mic figures are identical to the T2.84 single-voice run, so the
    single-input path is unchanged.
* `sim::tests::three_minutes_two_voice_apps_full_rate_sinc`: the production 48 kHz sinc chain,
  same checks. App 2: max 317 µs, drift estimate +201.0 ppm.

### Verification
```
cargo fmt --all --check                                         -> clean
cargo clippy --workspace --all-targets -- -D warnings           -> clean
cargo clippy --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture --all-targets -- -D warnings -> clean
cargo check --target x86_64-pc-windows-msvc -p csl-audio -p csl-capture -> Finished
cargo doc -p csl-audio --no-deps (linux + windows target)       -> 0 warnings
cargo test -p csl-audio   -> test result: ok. 80 passed; 0 failed; 1 ignored
cargo test -p csl-capture -> ok. 77 passed; 2 ignored / 1 passed / 1 passed / 5 passed
(cd apps/desktop/src-tauri && cargo check) -> Finished (csl-audio API change is additive)
```
`cargo test -p csl-audio` in a loop, 5 times (shared box, other agents building):
5 × "ok. 80 passed; 0 failed; 1 ignored", wall times 178.8 / 119.1 / 117.1 / 109.9 / 120.7 s.

### Hardware checklist item (exact text, added as step 14 of the checklist in this file)
```
14. **Two voice apps at once; one quits mid-recording** (added T2.90, F-03d). Settings: voice
    on, `separate_tracks` on, `voice_process_names = ["Discord.exe", "ts3client_win64.exe"]`
    (or TeamSpeak 5 `TeamSpeak.exe` / Mumble `mumble.exe`). Rust running.
    1. Start Discord and TeamSpeak, each in a call with a different person talking (or play a
       distinct test tone into each), then start recording. ...
    2. Quit TeamSpeak mid-recording (tray > Quit). Within about 3 s ... Discord continues
       without a gap or click; ... Save a clip spanning the quit: the Voice track is
       continuous.
    3. Start TeamSpeak again: it is captured again within about 3 s ...
    4. Talk loudly in both at once: `track_limited_frames` rises, no audible clipping.
    5. Optional: add `steam.exe` while the game runs: warning logged, Steam not captured;
       confirms the Toolhelp creation-order assumption.
```
(The full text is step 14 of the "Hardware validation checklist" above.)

### Outstanding issues
* Windows code is type-checked only. These are unverified on hardware: whether process
  loopback of two trees at once works on every build, Toolhelp creation order (the PID-reuse
  guard), and how fast a quitting app is noticed (≤ 2 s watch + ≤ 1 s snapshot age).
* Until the slot thread notices an app quit (≤ about 3 s), that slot is still attached and
  blocks wait up to the 150 ms deadline. This is the same as the single-app behaviour today.
  The A/V offset is unaffected.
* A restart within the re-anchor threshold (< 250 ms) is bridged with silence that arrives
  after those blocks were emitted. It is counted as `late_frames` for that input (sim: about
  9 000 frames for a 0.2 s restart at 48 kHz). The stat is accurate but can look alarming;
  the audio is correct.
* The csl-audio debug suite now takes about 110–180 s wall time on the shared box (it was
  about 55 s). The new 4 h two-app simulation is about 50 s of CPU and runs in parallel.
* The slot count is per configured name (max 4). With a single name, a second root of the
  same app (rare: a stray instance during a Discord self-update) is not captured, which is
  the same as before.

### Dependencies on other agents
* **Lead / Agent 01:** ARCHITECTURE.md §5 "Audio pipeline" still says voice is process
  loopback of Discord. Proposed replacement text for the Game/Discord bullet's voice part:
  "Voice: process loopback of the root of every running app in
  `audio.voice_process_names` (one client per distinct process tree, trees containing the
  game excluded, at most 4), each drift-corrected separately and summed into the Voice track
  (−1 dBFS limiter); a voice app starting or quitting adds or removes its input without
  restarting the track."
* **Lead:** in `docs/release/release-checklist.md` §5, the Audio line says "13 steps". Change
  it to "14 steps" and add "two voice apps at once, one quitting mid-recording (step 14)".
* **Agent 07 (optional):** the settings help text for `voice_process_names` could list the
  executable names above, and say that at most 4 apps are captured at once and that a
  launcher of the game (e.g. `steam.exe`) is never captured.
* **Agent 02 (optional):** add `mix_limited_frames` and the Voice
  `inputs.len()`/`attached` count to the "audio feed stopped" log line in `CslAudioFeed::stop`.
* No contract change was needed (`AudioSourceStatus` stays one entry per role).

### Recommended next steps
1. Run hardware step 14 together with steps 3 and 13 on P-WIN.
2. If hardware shows a slow quit detection that matters, a slot could report `Detached` as
   soon as its stream's packets stop for longer than the deadline while the group no longer
   lists its process. Do not add this without a measurement.

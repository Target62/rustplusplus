# Benchmarks

Owner: Agent 10. Every number must include hardware, settings, method, and raw data location.
Linux micro-benchmarks below. In-game FPS impact requires Windows hardware (P4). Linux-measurable
micro-benchmarks (ring buffer, muxer throughput, uploader) are added in P2/P3.

| Date | Metric | Hardware | Settings | Method | Result |
|---|---|---|---|---|---|
| 2026-12-06 | Replay ring buffer push | Linux container, 4 vCPU shared | 144 fps packets | `cargo test -p csl-capture --release -- --ignored bench` (3 runs, AGENT-02 report) | 41–75 ns/packet |
| 2026-12-06 | Replay snapshot (30 s @ 144 fps) | same | — | same | 173–255 µs |
| 2026-12-06 | MP4 mux throughput | same | H.264 + audio | same | 0.73–1.2 GB/s to memory; 562–678 MB/s to file incl. fsync |
| 2026-12-06 | Audio DSP chain CPU | same | 3 sources → 4 tracks, 48 kHz, AAC excluded | `cargo run --release -p csl-audio --example dsp_bench` | 103.5 µs per 10 ms block (~1.0 % of one core) |
| 2026-12-06 | Audio A/V drift, 4 h simulated | same | ±300 ppm, jitter, dropouts, stalls | `cargo test --release -p csl-audio -- --include-ignored` (re-run by lead) | worst 619 µs; last 10 min < 80 µs |
| 2026-12-06 | Highlight ingest throughput | same, 1 thread, release | provisional updates on | `cargo test --release -p csl-highlights -- --ignored` | 1v1 543k, 2v2 442k, 5v5 300k, 8v8 206k events/s |

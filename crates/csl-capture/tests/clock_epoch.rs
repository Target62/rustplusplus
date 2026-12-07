//! Review m-22 regression: `csl_capture::clock` (video) and `csl_audio::clock` (audio) are one
//! clock with one epoch on every platform.
//!
//! Before m-22 each crate had its own lazily anchored `Instant` on non-Windows platforms, so
//! the first audio reading taken 20 ms after the first video reading also read ~1 s: the two
//! timelines were offset by the gap between their first calls. This file is its own test
//! binary with a single test, so the order of the very first calls is deterministic.

use std::time::Duration;

#[test]
fn video_and_audio_share_one_epoch() {
    let video = csl_capture::clock::now_us();
    std::thread::sleep(Duration::from_millis(20));
    let audio = csl_audio::clock::now_us();
    assert!(
        audio - video >= 20_000,
        "audio clock not on the video epoch: video {video}, audio {audio}"
    );
    let video_again = csl_capture::clock::now_us();
    assert!(video_again >= audio, "{audio} -> {video_again}");
    assert_eq!(
        csl_capture::clock::frequency(),
        csl_audio::clock::frequency()
    );
}

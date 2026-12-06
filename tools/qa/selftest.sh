#!/usr/bin/env bash
# Self-test of the QA harness: media-check must accept good fixtures and reject bad ones.
# Usage: selftest.sh   (exit 0 = harness behaves; otherwise prints which expectation broke)
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

FIX="$("$QA_DIR/gen-fixtures.sh" 2>/dev/null | tail -n1)"
MC="$QA_DIR/media-check.sh"
BAD=0

expect_pass() {
  local desc="$1"
  shift
  if "$MC" "$@" >/dev/null 2>&1; then log "ok   $desc"; else log "FAIL $desc (expected pass)"; BAD=$((BAD + 1)); fi
}
expect_fail() {
  local desc="$1"
  shift
  if "$MC" "$@" >/dev/null 2>&1; then log "FAIL $desc (expected failure)"; BAD=$((BAD + 1)); else log "ok   $desc"; fi
}

for fps in 60 144 240; do
  for bf in 0 2; do
    expect_pass "${fps}fps bf${bf}" "$FIX/h264_${fps}fps_bf${bf}.mp4" --fps "$fps" --min-duration 3.5 --faststart --expect-tracks 0
  done
done
expect_pass "2 tracks" "$FIX/h264_60fps_bf2_2tracks.mp4" --expect-tracks 2 --fps 60
expect_fail "wrong track count" "$FIX/h264_60fps_bf2_2tracks.mp4" --expect-tracks 1
expect_fail "wrong fps" "$FIX/h264_60fps_bf0.mp4" --fps 144
expect_fail "too short" "$FIX/h264_60fps_bf0.mp4" --min-duration 60
expect_fail "wrong codec" "$FIX/h264_60fps_bf0.mp4" --codec hevc
expect_fail "missing file" "$FIX/does-not-exist.mp4"
expect_fail "audio-only is not a clip" "$FIX/tone_440hz.aac"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# truncated file: moov atom lost / data cut -> must fail
head -c 40000 "$FIX/h264_60fps_bf0.mp4" >"$TMP/truncated.mp4"
expect_fail "truncated mp4" "$TMP/truncated.mp4"
# corrupted payload: decode errors must be caught even when ffprobe succeeds
cp "$FIX/h264_60fps_bf0.mp4" "$TMP/corrupt.mp4"
size="$(stat -c %s "$TMP/corrupt.mp4")"
# overwrite a stretch in the middle of mdat
printf '\xde\xad\xbe\xef%.0s' $(seq 1 2000) | dd of="$TMP/corrupt.mp4" bs=1 seek=$((size / 2)) conv=notrunc status=none
expect_fail "corrupted payload" "$TMP/corrupt.mp4" --fps 60
# non-faststart file fails --faststart
ffmpeg -nostdin -v error -y -i "$FIX/h264_60fps_bf0.mp4" -c copy "$TMP/slow.mp4"
expect_fail "moov at end fails --faststart" "$TMP/slow.mp4" --faststart

if [[ "$BAD" -ne 0 ]]; then
  die "$BAD self-test expectation(s) broken"
fi
log "selftest passed"

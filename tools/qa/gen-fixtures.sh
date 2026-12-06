#!/usr/bin/env bash
# Generate reference media fixtures (synthetic, deterministic) into a gitignored cache.
#
#   gen-fixtures.sh [--force] [--out DIR] [--seconds N]
#
# Output (default $CSL_QA_CACHE_DIR or tools/.cache/fixtures):
#   h264_{60,144,240}fps_{bf0,bf2}.mp4   H.264 video only, 1280x720, faststart
#   h264_60fps_bf2_2tracks.mp4           video + 2 AAC tracks (440 Hz / 880 Hz)
#   tone_440hz.aac / tone_880hz.aac      AAC-LC ADTS, 48 kHz stereo
#   tone_440hz.wav                       48 kHz stereo PCM reference
# These are reference inputs for muxer/encoder tests (not recorder output). Idempotent.
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

FORCE=0
SECONDS_LEN=4
OUT="$CACHE_DIR/fixtures"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --force) FORCE=1; shift ;;
    --out) OUT="${2:?}"; shift 2 ;;
    --seconds) SECONDS_LEN="${2:?}"; shift 2 ;;
    -h | --help) sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option $1" 2 ;;
  esac
done
have ffmpeg || die "ffmpeg not found" 2
mkdir -p "$OUT"

ff() { ffmpeg -nostdin -hide_banner -loglevel error -y "$@"; }

# gen <outfile> <ffmpeg args...>: build to a temp name then rename so partial files never linger.
gen() {
  local dest="$1"
  shift
  if [[ -s "$dest" && "$FORCE" -eq 0 ]]; then
    log "exists: $(basename "$dest")"
    return 0
  fi
  local tmp="$dest.tmp.${dest##*.}"
  ff "$@" "$tmp"
  mv -f "$tmp" "$dest"
  log "created: $(basename "$dest")"
}

for fps in 60 144 240; do
  for bf in 0 2; do
    gen "$OUT/h264_${fps}fps_bf${bf}.mp4" \
      -f lavfi -i "testsrc2=size=1280x720:rate=${fps}:duration=${SECONDS_LEN}" \
      -c:v libx264 -preset ultrafast -bf "$bf" -g "$fps" -pix_fmt yuv420p \
      -x264-params "scenecut=0" -movflags +faststart
  done
done

gen "$OUT/tone_440hz.aac" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=${SECONDS_LEN}" \
  -ac 2 -c:a aac -b:a 160k -f adts
gen "$OUT/tone_880hz.aac" -f lavfi -i "sine=frequency=880:sample_rate=48000:duration=${SECONDS_LEN}" \
  -ac 2 -c:a aac -b:a 160k -f adts
gen "$OUT/tone_440hz.wav" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=${SECONDS_LEN}" \
  -ac 2 -c:a pcm_s16le

gen "$OUT/h264_60fps_bf2_2tracks.mp4" \
  -f lavfi -i "testsrc2=size=1280x720:rate=60:duration=${SECONDS_LEN}" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=${SECONDS_LEN}" \
  -f lavfi -i "sine=frequency=880:sample_rate=48000:duration=${SECONDS_LEN}" \
  -map 0:v -map 1:a -map 2:a -c:v libx264 -preset ultrafast -bf 2 -g 60 -pix_fmt yuv420p \
  -c:a aac -b:a 160k -ac 2 -movflags +faststart

printf '%s\n' "$OUT"

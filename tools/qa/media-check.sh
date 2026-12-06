#!/usr/bin/env bash
# Validate an MP4 produced by the recorder/muxer using ffprobe + a full ffmpeg decode.
#
#   media-check.sh <file.mp4> [options]
#     --expect-tracks N      exact number of audio streams
#     --min-duration S       container duration must be >= S seconds
#     --max-duration S       container duration must be <= S seconds
#     --fps F                video frame rate must be within 1% of F (avg_frame_rate)
#     --codec NAME           video codec_name (default h264; use 'any' to skip)
#     --faststart            require the moov box before mdat (ADR-0007)
#     --no-decode            skip the full decode pass (ffprobe checks only)
#     --json                 print the ffprobe JSON on success
#
# Exit codes: 0 all checks passed, 1 a check failed, 2 usage / tooling error.
# Every failed check prints one `FAIL: ...` line; a pass prints `OK: ...` summary.
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage() {
  sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit "${1:-2}"
}

FILE=""
EXPECT_TRACKS=""
MIN_DURATION=""
MAX_DURATION=""
FPS=""
CODEC="h264"
FASTSTART=0
DECODE=1
PRINT_JSON=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --expect-tracks) EXPECT_TRACKS="${2:?}"; shift 2 ;;
    --min-duration) MIN_DURATION="${2:?}"; shift 2 ;;
    --max-duration) MAX_DURATION="${2:?}"; shift 2 ;;
    --fps) FPS="${2:?}"; shift 2 ;;
    --codec) CODEC="${2:?}"; shift 2 ;;
    --faststart) FASTSTART=1; shift ;;
    --no-decode) DECODE=0; shift ;;
    --json) PRINT_JSON=1; shift ;;
    -h | --help) usage 0 ;;
    -*) printf 'unknown option: %s\n' "$1" >&2; usage 2 ;;
    *)
      [[ -z "$FILE" ]] || { echo "only one file may be given" >&2; usage 2; }
      FILE="$1"; shift ;;
  esac
done
[[ -n "$FILE" ]] || usage 2
for tool in ffprobe ffmpeg jq; do
  have "$tool" || { echo "required tool missing: $tool" >&2; exit 2; }
done

FAILS=0
fail() { printf 'FAIL: %s\n' "$*"; FAILS=$((FAILS + 1)); }
# float comparison helper: cmp <a> <op> <b>  (op: lt le gt ge)
cmp() { awk -v a="$1" -v b="$3" -v op="$2" 'BEGIN{
  r = (op=="lt") ? (a<b) : (op=="le") ? (a<=b) : (op=="gt") ? (a>b) : (a>=b); exit r?0:1 }'; }

if [[ ! -s "$FILE" ]]; then
  fail "file missing or empty: $FILE"
  exit 1
fi

ERR_FILE="$(mktemp)"
trap 'rm -f "$ERR_FILE"' EXIT
if ! PROBE="$(ffprobe -v error -show_format -show_streams -of json "$FILE" 2>"$ERR_FILE")"; then
  fail "ffprobe cannot parse the file: $(head -c 400 "$ERR_FILE")"
  exit 1
fi
if [[ -s "$ERR_FILE" ]]; then
  fail "ffprobe reported container problems: $(head -c 400 "$ERR_FILE")"
fi
if ! jq -e '.format and .streams' >/dev/null 2>&1 <<<"$PROBE"; then
  fail "ffprobe produced no format/streams"
  exit 1
fi

VIDEO_COUNT="$(jq '[.streams[] | select(.codec_type=="video")] | length' <<<"$PROBE")"
AUDIO_COUNT="$(jq '[.streams[] | select(.codec_type=="audio")] | length' <<<"$PROBE")"
DURATION="$(jq -r '.format.duration // "0"' <<<"$PROBE")"
VCODEC="$(jq -r '[.streams[] | select(.codec_type=="video")][0].codec_name // "none"' <<<"$PROBE")"
AVG_FPS_RAW="$(jq -r '[.streams[] | select(.codec_type=="video")][0].avg_frame_rate // "0/0"' <<<"$PROBE")"
AVG_FPS="$(awk -F/ -v r="$AVG_FPS_RAW" 'BEGIN{ split(r, p, "/"); print (p[2]+0 > 0) ? p[1]/p[2] : 0 }')"

[[ "$VIDEO_COUNT" -eq 1 ]] || fail "expected exactly 1 video stream, found $VIDEO_COUNT"

if [[ -n "$EXPECT_TRACKS" && "$AUDIO_COUNT" -ne "$EXPECT_TRACKS" ]]; then
  fail "expected $EXPECT_TRACKS audio track(s), found $AUDIO_COUNT"
fi
if [[ "$CODEC" != "any" && "$VCODEC" != "$CODEC" ]]; then
  fail "expected video codec $CODEC, found $VCODEC"
fi
if [[ -n "$MIN_DURATION" ]] && ! cmp "$DURATION" ge "$MIN_DURATION"; then
  fail "duration ${DURATION}s is below minimum ${MIN_DURATION}s"
fi
if [[ -n "$MAX_DURATION" ]] && ! cmp "$DURATION" le "$MAX_DURATION"; then
  fail "duration ${DURATION}s exceeds maximum ${MAX_DURATION}s"
fi
if [[ -n "$FPS" ]]; then
  LO="$(awk -v f="$FPS" 'BEGIN{print f*0.99}')"
  HI="$(awk -v f="$FPS" 'BEGIN{print f*1.01}')"
  if ! cmp "$AVG_FPS" ge "$LO" || ! cmp "$AVG_FPS" le "$HI"; then
    fail "frame rate $AVG_FPS ($AVG_FPS_RAW) not within 1% of $FPS"
  fi
fi

# Every stream must have a positive duration/frame count, otherwise players show a black clip.
BAD_STREAMS="$(jq -r '.streams[] | select((.duration // "0" | tonumber) <= 0) | "#\(.index) \(.codec_type)"' <<<"$PROBE")"
[[ -z "$BAD_STREAMS" ]] || fail "stream(s) with zero duration: $(tr '\n' ' ' <<<"$BAD_STREAMS")"

if [[ "$FASTSTART" -eq 1 ]]; then
  ORDER="$(python3 -I - "$FILE" <<'PY'
import struct, sys
names = []
with open(sys.argv[1], "rb") as f:
    while True:
        hdr = f.read(8)
        if len(hdr) < 8:
            break
        size, kind = struct.unpack(">I4s", hdr)
        header_len = 8
        if size == 1:
            size = struct.unpack(">Q", f.read(8))[0]
            header_len = 16
        names.append(kind.decode("latin1"))
        if size == 0:
            break
        f.seek(size - header_len, 1)
print(" ".join(names))
PY
)"
  case " $ORDER " in
    *" moov "*" mdat "*) ;;
    *) fail "faststart requested but top-level boxes are: $ORDER" ;;
  esac
fi

if [[ "$DECODE" -eq 1 ]]; then
  # -xerror makes any decode error fatal; -v error prints only real problems.
  if ! DECODE_OUT="$(ffmpeg -nostdin -v error -xerror -i "$FILE" -map 0 -f null - 2>&1)"; then
    fail "full decode failed: $(head -c 400 <<<"$DECODE_OUT")"
  elif [[ -n "$DECODE_OUT" ]]; then
    fail "decode produced warnings/errors: $(head -c 400 <<<"$DECODE_OUT")"
  fi
fi

if [[ "$FAILS" -gt 0 ]]; then
  printf 'media-check: %d check(s) failed for %s\n' "$FAILS" "$FILE"
  exit 1
fi
[[ "$PRINT_JSON" -eq 0 ]] || printf '%s\n' "$PROBE"
printf 'OK: %s video=%s audio_tracks=%s duration=%.3fs fps=%.3f decode=%s\n' \
  "$FILE" "$VCODEC" "$AUDIO_COUNT" "$DURATION" "$AVG_FPS" "$([[ $DECODE -eq 1 ]] && echo full || echo skipped)"

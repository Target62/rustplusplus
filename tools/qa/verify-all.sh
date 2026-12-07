#!/usr/bin/env bash
# Run the full verification suite from CLAUDE.md and print a Markdown summary table
# (paste-ready for TESTING.md "Results log"). Absent components are SKIPPED, never failed.
#
#   verify-all.sh [options]
#     --no-services     do not start Postgres / the S3 emulator or export their env
#     --skip-pnpm       skip the TypeScript apps
#     --skip-windows    skip `cargo check --target x86_64-pc-windows-msvc`
#     --quick           fmt + clippy + tests only (no shellcheck/selftest/windows/pnpm)
#     --output FILE     also write the summary to FILE (default tools/.cache/verify/summary.md)
#     -h, --help
#
# Isolation: database csl_qa_verify_<pid>_<epoch>_<rnd> and a free moto port per run (override the
# port with CSL_QA_S3_PORT; an existing moto there is reused, not stopped). CSL_QA_KEEP_DB=1 keeps the DB.
# Exit status: 0 if no check FAILED (skips are fine), 1 otherwise.
# Logs: tools/.cache/verify/<step>.log
set -uo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

SERVICES=1
PNPM=1
WINDOWS=1
QUICK=0
OUT_DIR="$CACHE_DIR/verify"
OUTPUT=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-services) SERVICES=0; shift ;;
    --skip-pnpm) PNPM=0; shift ;;
    --skip-windows) WINDOWS=0; shift ;;
    --quick) QUICK=1; shift ;;
    --output) OUTPUT="${2:?}"; shift 2 ;;
    -h | --help) sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option $1" 2 ;;
  esac
done
OUTPUT="${OUTPUT:-$OUT_DIR/summary.md}"
mkdir -p "$OUT_DIR"
cd "$REPO_ROOT" || exit 2

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
ROWS=()
FAILED=0
STARTED_S3=0
VERIFY_DB=""
S3_PORT=""

add_row() { # id title result seconds notes
  ROWS+=("| $1 | $2 | $3 | $4 | $5 |")
  [[ "$3" != "FAIL" ]] || FAILED=$((FAILED + 1))
}

skip() { # id title reason
  add_row "$1" "$2" "SKIP" "-" "$3"
  log "SKIP $2: $3"
}

# Summarize `test result:` lines of a cargo test log, e.g. "112 passed, 0 failed, 14 ignored".
test_counts() {
  awk '/^test result:/ {
         for (i = 1; i <= NF; i++) {
           if ($i == "passed;") p += $(i-1)
           if ($i == "failed;") f += $(i-1)
           if ($i == "ignored;") g += $(i-1)
         } }
       END { if (p + f + g > 0) printf "%d passed, %d failed, %d ignored", p, f, g }' "$1"
}

run() { # id title notes-extractor(optional "tests") -- command...
  local id="$1" title="$2" kind="$3"
  shift 4
  local logf="$OUT_DIR/$id.log" start end rc notes=""
  log "RUN  $title"
  start=$(date +%s)
  "$@" >"$logf" 2>&1
  rc=$?
  end=$(date +%s)
  [[ "$kind" != "tests" ]] || notes="$(test_counts "$logf")"
  if [[ $rc -eq 0 ]]; then
    add_row "$id" "$title" "PASS" "$((end - start))s" "$notes"
  else
    add_row "$id" "$title" "FAIL" "$((end - start))s" "exit $rc; see \`tools/.cache/verify/$id.log\`${notes:+; $notes}"
    log "FAIL $title (exit $rc) - last lines:"
    tail -n 15 "$logf" >&2
  fi
}

cleanup() {
  if [[ "$STARTED_S3" -eq 1 ]]; then "$QA_DIR/s3-emulator.sh" stop "$S3_PORT" >/dev/null 2>&1 || true; fi
  [[ -z "$S3_PORT" || -n "${CSL_QA_S3_PORT:-}" ]] || qa_release_port "$S3_PORT"
  if [[ -n "$VERIFY_DB" && "${CSL_QA_KEEP_DB:-0}" != "1" ]]; then
    "$QA_DIR/pg.sh" drop "$VERIFY_DB" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

# ---------------------------------------------------------------- services
SERVICE_NOTE=""
if [[ "$SERVICES" -eq 1 ]]; then
  if have psql && "$QA_DIR/pg.sh" up >/dev/null 2>&1; then
    "$QA_DIR/pg.sh" prune verify 6 >/dev/null 2>&1 || true
    VERIFY_DB="$(qa_unique_db verify)"
    if url="$("$QA_DIR/pg.sh" reset "$VERIFY_DB" 2>/dev/null)"; then
      export CSL_QA_DATABASE_URL="$url" DATABASE_URL="$url" CSL_TEST_DATABASE_URL="$url"
      SERVICE_NOTE="postgres $VERIFY_DB"
    fi
  fi
  if [[ -x "$VENV_DIR/bin/moto_server" ]] || have python3; then
    S3_PORT="${CSL_QA_S3_PORT:-}"
    if [[ -z "$S3_PORT" ]]; then
      S3_PORT="$(qa_claim_port)" || S3_PORT=""
      [[ -z "$S3_PORT" ]] || STARTED_S3=1
    elif ! "$QA_DIR/s3-emulator.sh" status "$S3_PORT" >/dev/null 2>&1; then
      STARTED_S3=1
    fi
    if [[ -n "$S3_PORT" ]] && exports="$("$QA_DIR/s3-emulator.sh" start "$S3_PORT" 2>/dev/null)"; then
      eval "$(grep '^export ' <<<"$exports")"
      SERVICE_NOTE="${SERVICE_NOTE:+$SERVICE_NOTE, }s3 emulator :$S3_PORT"
    else
      STARTED_S3=0
    fi
  fi
  log "services: ${SERVICE_NOTE:-none available}"
fi

# ---------------------------------------------------------------- rust
run fmt "cargo fmt --check" plain -- cargo fmt --all --check
run clippy "cargo clippy --workspace --all-targets -D warnings" plain -- \
  cargo clippy --workspace --all-targets -- -D warnings
run test "cargo test --workspace" tests -- cargo test --workspace

if [[ "$QUICK" -eq 0 ]]; then
  if [[ "$WINDOWS" -eq 1 ]]; then
    if rustup target list --installed 2>/dev/null | grep -qx 'x86_64-pc-windows-msvc'; then
      pkgs=()
      for c in csl-capture csl-audio csl-uploader csl-localdb; do
        [[ -d "crates/$c" ]] && pkgs+=(-p "$c")
      done
      if [[ ${#pkgs[@]} -gt 0 ]]; then
        run win-check "cargo check --target x86_64-pc-windows-msvc (${pkgs[*]//-p /})" plain -- \
          cargo check --target x86_64-pc-windows-msvc "${pkgs[@]}"
      else
        skip win-check "windows target check" "no Windows-relevant crates present"
      fi
    else
      skip win-check "windows target check" "rustup target x86_64-pc-windows-msvc not installed"
    fi
  else
    skip win-check "windows target check" "--skip-windows"
  fi

  if have shellcheck; then
    run shellcheck "shellcheck tools/qa/*.sh" plain -- shellcheck -x tools/qa/*.sh
  else
    skip shellcheck "shellcheck tools/qa/*.sh" "shellcheck not installed (pip install shellcheck-py)"
  fi

  if have ffmpeg && have ffprobe && have jq; then
    run media-selftest "media-check self-test (ffprobe/ffmpeg)" plain -- "$QA_DIR/selftest.sh"
  else
    skip media-selftest "media-check self-test" "ffmpeg/ffprobe/jq missing"
  fi

  # ---------------------------------------------------------------- pnpm apps
  for app in desktop admin; do
    dir="apps/$app"
    if [[ "$PNPM" -eq 0 ]]; then
      skip "pnpm-$app" "$dir typecheck/test/build" "--skip-pnpm"
    elif [[ ! -f "$dir/package.json" ]]; then
      skip "pnpm-$app" "$dir typecheck/test/build" "component not present yet"
    elif ! have pnpm; then
      skip "pnpm-$app" "$dir typecheck/test/build" "pnpm not installed"
    else
      run "pnpm-$app" "$dir: install, typecheck, test, build" plain -- bash -c \
        "cd '$dir' && pnpm install --frozen-lockfile && pnpm typecheck && pnpm test && pnpm build"
    fi
  done
fi

# ---------------------------------------------------------------- summary
{
  printf '### Verification summary (%s, %s)\n\n' "$(date -u +%Y-%m-%d)" "$(git rev-parse --short HEAD 2>/dev/null || echo no-git)"
  printf '| Step | Check | Result | Time | Notes |\n|---|---|---|---|---|\n'
  printf '%s\n' "${ROWS[@]}"
  printf '\nServices: %s. Failed checks: %d.\n' "${SERVICE_NOTE:-none}" "$FAILED"
} | tee "$OUTPUT"

[[ "$FAILED" -eq 0 ]]

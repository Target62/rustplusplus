#!/usr/bin/env bash
# Shared helpers for tools/qa scripts. Source it; do not execute.
# shellcheck shell=bash

QA_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$QA_DIR/../.." && pwd)"
TOOLS_DIR="$REPO_ROOT/tools"
CACHE_DIR="${CSL_QA_CACHE_DIR:-$TOOLS_DIR/.cache}"
# Python venv with moto[server]; override to reuse an existing one (e.g. CSL_QA_VENV=~/.moto-venv).
VENV_DIR="${CSL_QA_VENV:-$TOOLS_DIR/.venv}"
export QA_DIR REPO_ROOT TOOLS_DIR CACHE_DIR VENV_DIR

log() { printf '[qa] %s\n' "$*" >&2; }
die() { printf '[qa] ERROR: %s\n' "$*" >&2; exit "${2:-1}"; }
have() { command -v "$1" >/dev/null 2>&1; }

# ---- run isolation (F-72) ---------------------------------------------------------------
# Concurrent runs (separate worktrees, same machine) must never share a database or a moto port.

# qa_unique_db <prefix>: print csl_qa_<prefix>_<pid>_<epoch>_<random>. The pid and creation time
# are encoded so a later run can tell whether the owner is gone and the database is stale.
qa_unique_db() {
  local rnd
  rnd="$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"
  printf 'csl_qa_%s_%s_%s_%s\n' "$1" "$$" "$(date +%s)" "$rnd"
}

# qa_port_in_use <port>: true if something accepts connections on 127.0.0.1:<port>.
qa_port_in_use() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

# Machine-wide (not per-worktree) so runs in different worktrees see each other's claims.
QA_PORT_CLAIM_DIR="${CSL_QA_PORT_CLAIM_DIR:-${TMPDIR:-/tmp}/csl-qa-ports-$(id -u)}"

# qa_claim_port: print a free TCP port in 5131..5330 and record a claim (<dir>/<port>/pid holding
# the owner pid) so two runs started at the same instant cannot pick the same one. Pair with
# qa_release_port. Stale claims (owner pid gone) are reclaimed.
qa_claim_port() {
  local dir="$QA_PORT_CLAIM_DIR" start p owner i
  mkdir -p "$dir"
  start=$((RANDOM % 200))
  for ((i = 0; i < 200; i++)); do
    p=$((5131 + (start + i) % 200))
    qa_port_in_use "$p" && continue
    if [[ -d "$dir/$p" ]]; then
      owner="$(cat "$dir/$p/pid" 2>/dev/null || true)"
      if [[ -n "$owner" ]] && kill -0 "$owner" 2>/dev/null; then continue; fi
      rm -rf "${dir:?}/$p"
    fi
    if mkdir "$dir/$p" 2>/dev/null; then
      echo "$$" >"$dir/$p/pid"
      printf '%s\n' "$p"
      return 0
    fi
  done
  return 1
}

qa_release_port() { rm -rf "${QA_PORT_CLAIM_DIR:?}/${1:?}"; }

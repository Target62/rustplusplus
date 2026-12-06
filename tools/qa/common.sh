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

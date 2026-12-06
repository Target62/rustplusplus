#!/bin/sh
# Type-check the desktop core for Windows from Linux:
#   apps/desktop/scripts/check-windows.sh [extra cargo args, e.g. --all-targets]
# C dependencies (aws-lc-sys, libsqlite3-sys) are "built" with win-check-cc.sh (empty objects);
# see that script. Nothing is linked, so this is a pure Rust type/borrow check of our code.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
chmod +x "$here/win-check-cc.sh"
CC_x86_64_pc_windows_msvc="$here/win-check-cc.sh" \
CXX_x86_64_pc_windows_msvc="$here/win-check-cc.sh" \
AR_x86_64_pc_windows_msvc="$here/win-check-cc.sh" \
  exec cargo check --manifest-path "$here/../src-tauri/Cargo.toml" \
  --target x86_64-pc-windows-msvc "$@"

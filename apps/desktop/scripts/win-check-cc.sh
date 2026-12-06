#!/bin/sh
# CHECK-ONLY stand-in for a Windows (MSVC) C compiler/archiver on Linux.
#
# `cargo check --target x86_64-pc-windows-msvc` still runs build scripts, and two of the desktop
# core's dependencies compile C code in theirs (aws-lc-sys via reqwest/rustls, libsqlite3-sys
# via csl-localdb). Linux has no MSVC toolchain or Windows SDK headers, so for a *type check*
# (nothing is linked) we let cc-rs "compile" into empty object files. Real Windows builds use
# MSVC and never see this script. Used by `scripts/check-windows.sh`.
prev=""
for a in "$@"; do
  case "$prev" in -o) : > "$a" ;; esac
  case "$a" in
    -out:*) : > "${a#-out:}" ;;
    -Fo*) : > "${a#-Fo}" ;;
  esac
  prev="$a"
done
exit 0

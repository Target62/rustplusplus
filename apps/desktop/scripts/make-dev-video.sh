#!/usr/bin/env bash
# Generates the synthetic DEV FIXTURE video used by the browser-only fixture adapter
# (src/dev/assets/dev-fixture-clip.webm). Abstract animated gradients, clearly labelled — it is
# not gameplay and is never part of a production build.
set -euo pipefail
cd "$(dirname "$0")/.."
out=src/dev/assets/dev-fixture-clip.webm
mkdir -p "$(dirname "$out")"

palettes=(
  "0x0d2b3a:0xc8692a:0x10151c:0x3b6f86"
  "0x1b1236:0x5a3aa8:0x0c0d14:0xd26b9a"
  "0x14261a:0x7f9a3a:0x0b0f0b:0x2f5d48"
  "0x2e0f12:0xb23a2c:0x0d0a0a:0xe0a04a"
  "0x0f1d33:0x2f6db5:0x090c12:0x9fd0e6"
  "0x262117:0xa88a52:0x0e0c09:0x5b6e7a"
)
inputs=()
filters=""
i=0
for p in "${palettes[@]}"; do
  IFS=: read -r c0 c1 c2 c3 <<<"$p"
  inputs+=(-f lavfi -t 4 -i "gradients=s=960x540:r=24:c0=${c0}:c1=${c1}:c2=${c2}:c3=${c3}:n=4:speed=0.025:seed=$((i * 7 + 3))")
  filters+="[$i:v]"
  i=$((i + 1))
done
filters+="concat=n=${#palettes[@]}:v=1:a=0,noise=alls=7:allf=t,vignette=PI/4.5,"
filters+="drawtext=text='DEV FIXTURE VIDEO · NOT GAMEPLAY':fontcolor=white@0.55:fontsize=18:x=24:y=h-40[v]"

ffmpeg -y -hide_banner -loglevel error "${inputs[@]}" -filter_complex "$filters" -map "[v]" \
  -c:v libvpx-vp9 -b:v 0 -crf 46 -row-mt 1 -deadline good -cpu-used 4 -pix_fmt yuv420p -an "$out"
ls -l "$out"

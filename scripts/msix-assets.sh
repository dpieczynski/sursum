#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Renders the MSIX package's logos (ADR 0033) from the program's icon, sursum.svg, with
# ImageMagick and librsvg. The PNGs are committed; run this again (`just msix-assets`) after
# changing the icon. Names follow Windows' resource qualifiers: `scale-*` for the tiles and the
# Store logo, `targetsize-*` (plated and `altform-unplated`) for the taskbar, Start and
# Explorer; `makepri` indexes them when the package is built (scripts/msix.ps1).
set -euo pipefail
cd "$(dirname "$0")/.."
svg=crates/sursum-desktop/assets/sursum.svg
out=crates/sursum-desktop/msix/Assets
rm -rf "$out"
mkdir -p "$out"

# render <size in px> <file>: the icon, square, transparent around its rounded corners.
render() {
  local size=$1 file=$2
  # Rasterize at the target size (96 dpi draws the 256-unit view box at 256 px) instead of
  # scaling a bitmap; no time chunks, so the same icon gives the same bytes. PNG32: 8-bit RGBA
  # always, never a palette, which ImageMagick would pick for an icon with few colours.
  local density
  density=$(printf '%d.%03d' $((96 * size / 256)) $((96 * size % 256 * 1000 / 256)))
  magick -background none -density "$density" "$svg" \
    -resize "${size}x${size}" -define png:exclude-chunks=date,time,tIME "PNG32:$out/$file"
}

# base name, size at 100 % → scale-100/125/150/200/400.
for logo in "StoreLogo 50" "Square44x44Logo 44" "Square150x150Logo 150"; do
  read -r name base <<<"$logo"
  for scale in 100 125 150 200 400; do
    render "$(((base * scale + 50) / 100))" "$name.scale-$scale.png"
  done
done

# The app list icon at the sizes the shell asks for; the icon has its own dark plate, so the
# unplated variant is the same picture.
for size in 16 20 24 30 32 36 40 48 60 64 72 80 96 256; do
  render "$size" "Square44x44Logo.targetsize-$size.png"
  cp "$out/Square44x44Logo.targetsize-$size.png" "$out/Square44x44Logo.targetsize-${size}_altform-unplated.png"
done
echo "wrote $(find "$out" -name '*.png' | wc -l) logos to $out"

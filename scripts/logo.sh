#!/usr/bin/env bash
# Render the racs-explorer app icon from its SVG at the sizes used by Linux
# launchers, the window icon and the Windows .exe. Requires rsvg-convert and
# ImageMagick 7 (`magick`).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
svg="$root/assets/logo/racs-explorer-icon.svg"
out="$root/assets/logo"

sizes=(16 32 48 64 128 256 512)
for size in "${sizes[@]}"; do
    rsvg-convert --width "$size" --height "$size" --output "$out/racs-explorer-icon-$size.png" "$svg"
done

# ICO supports at most 256 px per image; ImageMagick packs the PNGs into one file.
magick \
    "$out/racs-explorer-icon-16.png" \
    "$out/racs-explorer-icon-32.png" \
    "$out/racs-explorer-icon-48.png" \
    "$out/racs-explorer-icon-64.png" \
    "$out/racs-explorer-icon-128.png" \
    "$out/racs-explorer-icon-256.png" \
    "$out/racs-explorer-icon.ico"

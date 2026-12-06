#!/usr/bin/env bash
# Build the release packages from the CI build artifacts (see docs/releasing.md).
#
#   release-package.sh VERSION [OUT_DIR]
#
# VERSION is the tag without "v" (e.g. 1.0.0 or 1.0.0-rc.1), OUT_DIR defaults to release/. Creates
#   OUT_DIR/racs-explorer-VERSION-linux-x86_64.tar.gz   folder racs-explorer-VERSION-linux-x86_64/
#   OUT_DIR/racs-explorer-VERSION-windows-x86_64.zip    folder racs-explorer-VERSION-windows-x86_64/
#   OUT_DIR/SHA256SUMS
# Each folder holds the program, plugins/ (the signed example plugins), README.md, the LICENSE files,
# THIRD-PARTY-NOTICES.md and examples/kiosk.lua.
#
# Inputs (paths relative to the repository root, overridable by environment):
#   RX_LINUX_BIN     target/release/racs-explorer               (build:linux)
#   RX_PLUGINS_DIR   dist/plugins                                (build:linux)
#   RX_WINDOWS_ZIP   racs-explorer-windows-x86_64.zip            (build:windows: exe, DLLs, plugins/)
#   RX_NOTICES       THIRD-PARTY-NOTICES.md or dist/THIRD-PARTY-NOTICES.md; generated with scripts/third-party.sh when missing and
#                    the script exists
# Every plugin must be signed (contain signature.toml) unless RX_RELEASE_ALLOW_UNSIGNED=1.
set -euo pipefail

version="${1:-${RELEASE_VERSION:-}}"
out_dir="${2:-release}"
linux_bin="${RX_LINUX_BIN:-target/release/racs-explorer}"
plugins_dir="${RX_PLUGINS_DIR:-dist/plugins}"
windows_zip="${RX_WINDOWS_ZIP:-racs-explorer-windows-x86_64.zip}"
notices="${RX_NOTICES:-THIRD-PARTY-NOTICES.md}"
if [ -z "${RX_NOTICES:-}" ] && [ ! -f "$notices" ] && [ -f dist/THIRD-PARTY-NOTICES.md ]; then
  notices=dist/THIRD-PARTY-NOTICES.md
fi

fail() {
  echo "release package failed: $*" >&2
  exit 1
}

[ -n "$version" ] || fail "usage: $0 VERSION [OUT_DIR]"
for tool in tar gzip zip unzip sha256sum; do
  command -v "$tool" >/dev/null || fail "$tool is not installed"
done
[ -x "$linux_bin" ] || fail "Linux binary $linux_bin not found"
[ -d "$plugins_dir" ] || fail "plugin folder $plugins_dir not found"
[ -f "$windows_zip" ] || fail "Windows build $windows_zip not found"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Third-party notices: from the build or generated now (scripts/third-party.sh, issue #41).
if [ ! -f "$notices" ] && [ -f scripts/third-party.sh ]; then
  bash scripts/third-party.sh "$work/THIRD-PARTY-NOTICES.md"
  notices="$work/THIRD-PARTY-NOTICES.md"
fi
if [ ! -f "$notices" ]; then
  echo "warning: no THIRD-PARTY-NOTICES.md and no scripts/third-party.sh; packages without notices" >&2
  notices=""
fi

check_plugins() { # folder
  local n=0 zip
  for zip in "$1"/*.zip; do
    [ -f "$zip" ] || continue
    n=$((n + 1))
    if [ "${RX_RELEASE_ALLOW_UNSIGNED:-}" != 1 ] && ! unzip -Z1 "$zip" | grep -qx 'signature.toml'; then
      fail "plugin $(basename "$zip") is not signed (no signature.toml); is the tag protected?"
    fi
  done
  [ "$n" -gt 0 ] || fail "no plugins in $1"
}

add_common() { # folder
  local dir="$1" f
  cp README.md "$dir/"
  for f in LICENSE LICENSE-MIT LICENSE-APACHE; do
    if [ -f "$f" ]; then cp "$f" "$dir/"; fi
  done
  if [ -n "$notices" ]; then cp "$notices" "$dir/THIRD-PARTY-NOTICES.md"; fi
  mkdir -p "$dir/examples"
  cp docs/scripting/examples/kiosk.lua "$dir/examples/"
}

mkdir -p "$out_dir"
out_abs="$(cd "$out_dir" && pwd)"

# Linux: binary + plugins + common files.
linux_name="racs-explorer-$version-linux-x86_64"
linux_dir="$work/$linux_name"
mkdir -p "$linux_dir/plugins"
cp "$linux_bin" "$linux_dir/racs-explorer"
chmod 755 "$linux_dir/racs-explorer"
cp "$plugins_dir"/*.zip "$linux_dir/plugins/"
check_plugins "$linux_dir/plugins"
add_common "$linux_dir"
rm -f "$out_abs/$linux_name.tar.gz"
tar -C "$work" --owner=0 --group=0 --numeric-owner -czf "$out_abs/$linux_name.tar.gz" "$linux_name"

# Windows: the build zip (exe, MinGW DLLs, plugins/) + common files, in a versioned folder.
windows_name="racs-explorer-$version-windows-x86_64"
windows_dir="$work/$windows_name"
mkdir -p "$windows_dir"
unzip -q "$windows_zip" -d "$windows_dir"
[ -f "$windows_dir/racs-explorer.exe" ] || fail "racs-explorer.exe missing in $windows_zip"
check_plugins "$windows_dir/plugins"
add_common "$windows_dir"
rm -f "$out_abs/$windows_name.zip"
(cd "$work" && zip -qr -X "$out_abs/$windows_name.zip" "$windows_name")

(cd "$out_abs" && sha256sum "$linux_name.tar.gz" "$windows_name.zip" >SHA256SUMS)

echo "release packages in $out_dir:"
(cd "$out_abs" && ls -l "$linux_name.tar.gz" "$windows_name.zip" SHA256SUMS && cat SHA256SUMS)

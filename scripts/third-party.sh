#!/usr/bin/env bash
# Generate the third-party license notices from the workspace dependency tree.
#
#   scripts/third-party.sh [output-file]
#
# The default output is dist/THIRD-PARTY-NOTICES.md (dist/ is git-ignored). The pinned
# cargo-about release is installed into $CARGO_HOME/bin (default ~/.cargo/bin) when it is missing
# or has a different version. The license policy lives in about.toml; `--fail` makes this script
# exit non-zero for a dependency with an unaccepted or unknown license, so packaging fails.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo_about_version="0.9.3"
out="${1:-dist/THIRD-PARTY-NOTICES.md}"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"

case "$(uname -s)" in
  Linux) os="unknown-linux-musl" ;;
  Darwin) os="apple-darwin" ;;
  MINGW* | MSYS* | CYGWIN*) os="pc-windows-msvc" ;;
  *)
    echo "unsupported operating system for cargo-about: $(uname -s)" >&2
    exit 1
    ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *)
    echo "unsupported architecture for cargo-about: $(uname -m)" >&2
    exit 1
    ;;
esac

exe=""
if [ "$os" = "pc-windows-msvc" ]; then
  exe=".exe"
fi
asset="cargo-about-${cargo_about_version}-${arch}-${os}"
bin="$cargo_home/bin/cargo-about$exe"

installed_version=""
if [ -x "$bin" ]; then
  installed_version="$("$bin" --version 2>/dev/null | awk '{print $2}')" || true
fi

if [ "$installed_version" != "$cargo_about_version" ]; then
  echo "installing cargo-about $cargo_about_version into $cargo_home/bin" >&2
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  archive="$asset.tar.gz"
  url="https://github.com/EmbarkStudios/cargo-about/releases/download/$cargo_about_version/$archive"
  if ! curl -LsSf "$url" -o "$tmp/$archive"; then
    echo "failed to download cargo-about from $url" >&2
    exit 1
  fi
  curl -LsSf "$url.sha256" -o "$tmp/$archive.sha256"
  (cd "$tmp" && sha256sum -c "$archive.sha256")
  tar xzf "$tmp/$archive" -C "$tmp"
  mkdir -p "$cargo_home/bin"
  install -m 755 "$tmp/$asset/cargo-about$exe" "$bin"
fi

mkdir -p "$(dirname "$out")"
"$bin" generate --config about.toml about.hbs --workspace --fail --locked -o "$out"
echo "wrote $out" >&2

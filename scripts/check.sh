#!/usr/bin/env bash
# Full local gate: clean-room names, fmt, clippy (-D warnings), tests (workspace and tools/progress-site), Windows
# target type-check (if the target is installed).
set -euo pipefail
cd "$(dirname "$0")/.."
bash scripts/check-clean-room.sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# tools/progress-site is its own workspace (#48).
site=tools/progress-site/Cargo.toml
if [ -f "$site" ]; then
  cargo fmt --manifest-path "$site" --check
  cargo clippy --manifest-path "$site" --all-targets -- -D warnings
  cargo test --manifest-path "$site"
fi
if rustup target list --installed | grep -q x86_64-pc-windows-gnu; then
  cargo check --workspace --target x86_64-pc-windows-gnu
else
  echo "skip Windows check: rustup target add x86_64-pc-windows-gnu"
fi

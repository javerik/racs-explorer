#!/usr/bin/env bash
# Check a release tag and extract its release notes (GitLab release pipeline, see docs/releasing.md).
#
#   release-check.sh [TAG] [OUT_DIR]
#
# TAG defaults to $CI_COMMIT_TAG, OUT_DIR to the current directory. The tag must be vX.Y.Z (release)
# or vX.Y.Z-PRE such as v1.0.0-rc.1 (pre-release). Checks, each one fails the script:
#   - the tag commit is contained in master (skipped with RX_RELEASE_SKIP_MASTER_CHECK=1)
#   - the tag version equals the workspace version in Cargo.toml (pre-release: X.Y.Z or the full version)
#   - CHANGELOG.md has a non-empty `## [X.Y.Z]` section (pre-release: `## [X.Y.Z-PRE]`, `## [X.Y.Z]`
#     or `## [Unreleased]`, first match wins)
#   - in CI: the factory signing key is available (GitLab: protected tags; GitHub: environment
#     "release"), else the plugins would be unsigned; RX_RELEASE_ALLOW_UNSIGNED=1 skips this (dry runs)
#
# Writes OUT_DIR/release-notes.md (the release description) and OUT_DIR/release.env (dotenv for the
# later jobs): RELEASE_TAG, RELEASE_VERSION (tag without "v"), RELEASE_BASE_VERSION (X.Y.Z),
# RELEASE_PRERELEASE (true/false), RELEASE_NAME.
#
# Environment: CI_COMMIT_SHA (default HEAD), RX_RELEASE_MASTER_REF (default origin/master; GitHub uses
# origin/main; in CI a ref origin/<branch> is fetched first), RX_RELEASE_SKIP_MASTER_CHECK,
# RX_RELEASE_ALLOW_UNSIGNED, CI.
set -euo pipefail

tag="${1:-${CI_COMMIT_TAG:-}}"
out_dir="${2:-.}"
commit="${CI_COMMIT_SHA:-HEAD}"
master_ref="${RX_RELEASE_MASTER_REF:-origin/master}"

fail() {
  echo "release check failed: $*" >&2
  exit 1
}

[ -n "$tag" ] || fail "no tag given (argument or CI_COMMIT_TAG)"

# vX.Y.Z or vX.Y.Z-PRE (PRE: dot-separated alphanumerics, e.g. rc.1). No build metadata.
if [[ ! "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-([0-9A-Za-z]+(\.[0-9A-Za-z]+)*))?$ ]]; then
  fail "tag '$tag' is not vX.Y.Z or vX.Y.Z-PRE (e.g. v1.0.0, v1.0.0-rc.1)"
fi
version="${tag#v}"
base_version="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
pre="${BASH_REMATCH[5]}"
prerelease=false
[ -z "$pre" ] || prerelease=true

# 1. The tag commit must be on master. GitLab tag pipelines have no branch, so ask git.
if [ "${RX_RELEASE_SKIP_MASTER_CHECK:-}" = 1 ]; then
  echo "warning: master check skipped (RX_RELEASE_SKIP_MASTER_CHECK=1)" >&2
else
  if [ -n "${CI:-}" ] && [[ "$master_ref" == origin/* ]]; then
    unshallow=()
    if [ "$(git rev-parse --is-shallow-repository)" = true ]; then unshallow=(--unshallow); fi
    branch="${master_ref#origin/}"
    git fetch --quiet "${unshallow[@]}" origin "+refs/heads/$branch:refs/remotes/origin/$branch"
  fi
  git rev-parse --verify --quiet "$master_ref^{commit}" >/dev/null ||
    fail "master ref '$master_ref' not found"
  git merge-base --is-ancestor "$commit" "$master_ref" ||
    fail "tag commit $(git rev-parse --short "$commit") is not contained in $master_ref; releases are tagged on ${master_ref#origin/}"
fi

# 2. Workspace version ([workspace.package] version in Cargo.toml).
cargo_version="$(awk '
  /^\[/ { in_ws = ($0 == "[workspace.package]") }
  in_ws && /^version *= *"/ { sub(/^version *= *"/, ""); sub(/".*/, ""); print; exit }
' Cargo.toml)"
[ -n "$cargo_version" ] || fail "no version in [workspace.package] of Cargo.toml"
if [ "$cargo_version" != "$version" ] && { [ "$prerelease" = false ] || [ "$cargo_version" != "$base_version" ]; }; then
  if [ "$prerelease" = true ]; then
    fail "tag $tag does not match the workspace version $cargo_version (expected $base_version or $version)"
  fi
  fail "tag $tag does not match the workspace version $cargo_version in Cargo.toml"
fi

# 3. CHANGELOG section. Notes = the lines up to the next "## " heading, without link definitions
# ("[1.0.0]: https://...") and without leading/trailing blank lines.
section_notes() {
  awk -v want="$1" '
    /^## / {
      if (found) exit
      heading = $0
      sub(/^## +/, "", heading)
      if (index(heading, "[" want "]") == 1) { found = 1; next }
    }
    found && !/^\[[^]]+\]: / { print }
  ' CHANGELOG.md | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}'
}
has_section() {
  grep -q "^## *\[$(printf '%s' "$1" | sed 's/[.[\*^$]/\\&/g')\]" CHANGELOG.md
}

[ -f CHANGELOG.md ] || fail "CHANGELOG.md not found"
candidates=("$base_version")
if [ "$prerelease" = true ]; then
  candidates=("$version" "$base_version" "Unreleased")
fi
section=""
for c in "${candidates[@]}"; do
  if has_section "$c"; then
    section="$c"
    break
  fi
done
if [ -z "$section" ]; then
  fail "CHANGELOG.md has no '## [$base_version]' section$([ "$prerelease" = true ] && echo " (nor [$version] or [Unreleased])")"
fi
notes="$(section_notes "$section")"
[ -n "$(printf '%s' "$notes" | tr -d '[:space:]')" ] || fail "CHANGELOG.md section [$section] is empty"

# 4. In CI the plugins are signed with the protected factory key; it is only there on protected refs.
if [ -n "${CI:-}" ] && [ -z "${RX_FACTORY_SIGNING_KEY:-}" ] && [ "${RX_RELEASE_ALLOW_UNSIGNED:-}" != 1 ]; then
  fail "RX_FACTORY_SIGNING_KEY is not available in this pipeline: GitLab: protect the tags v* (Settings > Repository > Protected tags); GitHub: run on a tag v* with the environment \"release\" and its secret"
fi

name="racs-explorer $version"
mkdir -p "$out_dir"
{
  if [ "$prerelease" = true ]; then
    name="$name (Pre-release)"
    echo "**Pre-release** of racs-explorer $base_version for testing, not a final release."
    echo
  fi
  printf '%s\n' "$notes"
} >"$out_dir/release-notes.md"

cat >"$out_dir/release.env" <<EOF
RELEASE_TAG=$tag
RELEASE_VERSION=$version
RELEASE_BASE_VERSION=$base_version
RELEASE_PRERELEASE=$prerelease
RELEASE_NAME=$name
EOF

echo "release check ok: $name (tag $tag, workspace $cargo_version, notes from CHANGELOG [$section])"

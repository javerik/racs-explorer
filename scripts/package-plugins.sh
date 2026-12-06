#!/usr/bin/env bash
# Pack the example plugins in plugins/*/ into dist/plugins/<id>-<version>.zip.
#
#   package-plugins.sh pack   always unsigned (CI on normal branches)
#   package-plugins.sh sign   require RX_FACTORY_SIGNING_KEY, sign and verify (tags/protected)
#   package-plugins.sh auto   sign on tags and protected branches (GitLab) or tags (GitHub) when the
#                             key is available, otherwise pack unsigned (release build jobs)
#
# RX_FACTORY_SIGNING_KEY is a masked, protected CI variable holding the base64 line of the secret
# key (GitLab masks only one-line values). A file variable or the full key text also work.
# Key material is never printed.
set -euo pipefail

mode="${1:-auto}"
rx_plugin="${RX_PLUGIN_BIN:-target/release/rx-plugin}"
out_dir="${RX_PLUGIN_OUT:-dist/plugins}"
factory_pub="${RX_PLUGIN_FACTORY_PUB:-keys/factory.pub}"

case "$mode" in
  pack | sign | auto) ;;
  *)
    echo "usage: $0 [pack|sign|auto]" >&2
    exit 2
    ;;
esac

mkdir -p "$out_dir"

sign=0
if [ "$mode" = "sign" ]; then
  sign=1
elif [ "$mode" = "auto" ]; then
  if [ -n "${RX_FACTORY_SIGNING_KEY:-}" ]; then
    if [ -n "${CI_COMMIT_TAG:-}" ] ||
      [ "${CI_COMMIT_BRANCH:-}" = "master" ] ||
      [ "${CI_COMMIT_BRANCH:-}" = "dev" ] ||
      [ "${GITHUB_REF_TYPE:-}" = "tag" ]; then
      sign=1
    fi
  fi
fi

key_file=""
if [ "$sign" = 1 ]; then
  if [ -z "${RX_FACTORY_SIGNING_KEY:-}" ]; then
    echo "RX_FACTORY_SIGNING_KEY is not set; cannot sign plugins" >&2
    exit 1
  fi
  # The variable is a path (file variable) or the key itself. GitLab only masks one-line values,
  # so the bare base64 line (without the "rx-plugin secret key" header) is accepted as well.
  if [ -f "$RX_FACTORY_SIGNING_KEY" ]; then
    key_text="$(cat "$RX_FACTORY_SIGNING_KEY")"
  else
    key_text="$RX_FACTORY_SIGNING_KEY"
  fi
  key_file="$(mktemp)"
  trap 'rm -f "$key_file"' EXIT
  chmod 600 "$key_file"
  if printf '%s\n' "$key_text" | grep -q '^rx-plugin secret key'; then
    printf '%s\n' "$key_text" >"$key_file"
  else
    printf 'rx-plugin secret key\n%s\n' "$key_text" >"$key_file"
  fi
  unset key_text
fi

for dir in plugins/*/; do
  [ -f "$dir/manifest.toml" ] || continue
  id="$(sed -n 's/^id *= *"\([^"]*\)".*/\1/p' "$dir/manifest.toml" | head -n1)"
  version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$dir/manifest.toml" | head -n1)"
  if [ -z "$id" ] || [ -z "$version" ]; then
    echo "cannot read id/version from $dir/manifest.toml" >&2
    exit 1
  fi
  zip="$out_dir/${id}-${version}.zip"
  if [ "$sign" = 1 ]; then
    "$rx_plugin" sign "$dir" --key "$key_file" --out "$zip"
    "$rx_plugin" verify "$zip" --pub "$factory_pub"
  else
    "$rx_plugin" pack "$dir" "$zip"
  fi
done

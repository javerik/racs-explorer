#!/usr/bin/env bash
# Render the README feature tour into docs/images/ with the in-process fake camera.
#
#   scripts/screenshots.sh                 all screenshots
#   scripts/screenshots.sh kiosk ai-chat   only these; names: main-window analysis-views kiosk
#                                          ai-chat plugin-manager
#
# Needs a desktop session (Wayland or X11): the app opens a window, saves a PNG of it and exits.
#
# - Every screenshot runs with its own throwaway data folder (XDG_DATA_HOME, XDG_CONFIG_HOME), so
#   your saved window layout, preferences, plugins and keys are neither read nor changed, and
#   every run starts from the same defaults.
# - The app runs in its own network namespace (`unshare -rn`, only loopback), so cameras on your
#   network do not show up in the camera list. Without unshare it runs normally and says so.
# - Images wider than MAX_WIDTH pixels are scaled down with ImageMagick (`magick`).
# - The AI chat shows an example conversation from a file; no AI provider is contacted.
# - Keep the mouse pointer away from where the window opens: a pointer over a button shows its tooltip.
#
# Environment: SCREENSHOT_THEME (dark), SCREENSHOT_DELAY (seconds, 6), WINDOW_SIZE (1600x1000,
# logical pixels), MAX_WIDTH (1600), CARGO_PROFILE (release; `dev` for a debug build).
set -euo pipefail
cd "$(dirname "$0")/.."

theme="${SCREENSHOT_THEME:-dark}"
delay="${SCREENSHOT_DELAY:-6}"
window="${WINDOW_SIZE:-1600x1000}"
max_width="${MAX_WIDTH:-1600}"
profile="${CARGO_PROFILE:-release}"
out_dir=docs/images
all=(main-window analysis-views kiosk ai-chat plugin-manager)
if [ $# -gt 0 ]; then wanted=("$@"); else wanted=("${all[@]}"); fi

command -v magick >/dev/null || {
  echo "screenshots.sh: ImageMagick (magick) is needed to scale the images" >&2
  exit 1
}

cargo build --profile "$profile" -p racs-explorer -p rx-plugin
target_dir="target/$profile"
[ "$profile" = dev ] && target_dir=target/debug
app="$PWD/$target_dir/racs-explorer"
rx_plugin="$PWD/$target_dir/rx-plugin"

isolate=(unshare -rn sh -c 'ip link set lo up && exec "$0" "$@"')
if ! unshare -rn true 2>/dev/null; then
  echo "screenshots.sh: unshare -rn is not available; cameras on your network may be listed" >&2
  isolate=()
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$out_dir"

# The camera image: 640 x 480 instead of the fake camera's 64 x 64, with a colour palette.
cat >"$work/setup.lua" <<'EOF'
rx.camera.set("Width", 640)
rx.camera.set("Height", 480)
rx.image.set_palette("thermal")
EOF
{
  cat "$work/setup.lua"
  echo 'rx.camera.start()'
} >"$work/live.lua"

# What the AI chat example ran: a box in the centre with its mean on every frame.
cat >"$work/overlay.lua" <<'EOF'
-- Green box in the centre, with its mean value on every frame.
local box = {x0 = 220, y0 = 140, x1 = 420, y1 = 340}
rx.image.overlay{kind = "rect", x0 = box.x0, y0 = box.y0, x1 = box.x1, y1 = box.y1,
  color = "#40ff80", width = 2}
local label = rx.image.overlay{kind = "text", x = box.x0, y = box.y1 + 6, text = "",
  size = 16, color = "#ffffff", fill = "#000000b0"}
rx.on("frame_shown", function()
  local s = rx.frame.current():stats(1, box)
  label:set{text = string.format("centre mean %.1f", s.mean)}
end)
EOF

# The example conversation (the chat's own file format, as "Save the chat" writes it). The code of
# the run_lua call is overlay.lua above: keep both the same.
cat >"$work/chat.json" <<'EOF'
[
  {"role": "user", "content": "How bright is the live image, and is the exposure time a good fit?"},
  {"role": "assistant", "content": "", "tool_calls": [
    {"id": "call_1", "type": "function", "function": {"name": "get_features", "arguments": "{\"filter\": \"exposure\"}"}},
    {"id": "call_2", "type": "function", "function": {"name": "get_frame_stats", "arguments": "{\"part\": 1}"}}
  ]},
  {"role": "tool", "tool_call_id": "call_1", "content": "[\n  {\n    \"access\": \"RW\",\n    \"available\": true,\n    \"category\": \"Root\",\n    \"display_name\": \"ExposureTime\",\n    \"locked\": false,\n    \"name\": \"ExposureTime\",\n    \"type\": \"float\",\n    \"value\": 10000.0,\n    \"visibility\": \"Beginner\"\n  }\n]"},
  {"role": "tool", "tool_call_id": "call_2", "content": "{\n  \"frame\": 212,\n  \"count\": 307200,\n  \"min\": 0.0,\n  \"max\": 254.0,\n  \"mean\": 127.69287109375,\n  \"std\": 73.57452027580005,\n  \"range\": 254.0\n}"},
  {"role": "assistant", "content": "The image is **640 × 480 Mono8** at an exposure time of **10 ms**.\n\n| Statistic | Value |\n|---|---|\n| Mean | 127.7 |\n| Minimum / maximum | 0 / 254 |\n\nIt uses almost the whole 8-bit range without clipping, so the exposure fits. Shall I show the mean of the centre on the live image?"},
  {"role": "user", "content": "Yes, please."},
  {"role": "assistant", "content": "", "tool_calls": [
    {"id": "call_3", "type": "function", "function": {"name": "run_lua", "arguments": "{\"code\": \"-- Green box in the centre, with its mean value on every frame.\\nlocal box = {x0 = 220, y0 = 140, x1 = 420, y1 = 340}\\nrx.image.overlay{kind = \\\"rect\\\", x0 = box.x0, y0 = box.y0, x1 = box.x1, y1 = box.y1,\\n  color = \\\"#40ff80\\\", width = 2}\\nlocal label = rx.image.overlay{kind = \\\"text\\\", x = box.x0, y = box.y1 + 6, text = \\\"\\\",\\n  size = 16, color = \\\"#ffffff\\\", fill = \\\"#000000b0\\\"}\\nrx.on(\\\"frame_shown\\\", function()\\n  local s = rx.frame.current():stats(1, box)\\n  label:set{text = string.format(\\\"centre mean %.1f\\\", s.mean)}\\nend)\\n\"}"}}
  ]},
  {"role": "tool", "tool_call_id": "call_3", "content": "The script runs on in the background as script 2: its windows or hooks keep it alive. It ends when its windows are closed and its hooks removed, or with stop_script {\"script\": 2}."},
  {"role": "assistant", "content": "Done: the green box shows the mean of the centre on every frame."}
]
EOF
# fresh_data NAME [PREFERENCES]: a new data folder for one screenshot. Local scripts may write
# camera features (the setup scripts) without asking. PREFERENCES: RON of the app's Prefs.
fresh_data() {
  local base="$work/$1"
  data="$base/data/racs-explorer"
  rm -rf "$base"
  mkdir -p "$data" "$base/config"
  local w="${window%x*}" h="${window#*x}"
  local window_ron="(normal_geometry:(outer_position_pixels:None,scale_factor:1.0,inner_size_points:(x:$w.0,y:$h.0)),fullscreen:false,maximized:false)"
  {
    echo "{"
    echo "  \"window\": \"$window_ron\","
    [ -n "${2:-}" ] && echo "  \"preferences\": \"${2//\"/\\\"}\","
    echo "}"
  } >"$data/app.ron"
  cat >"$data/script-grants.json" <<'EOF'
{"grantees": {"local-scripts": [
  {"capability": {"kind": "camera-write"}, "decision": "allow", "decided": "2026-01-01"}
]}}
EOF
  export XDG_DATA_HOME="$base/data" XDG_CONFIG_HOME="$base/config"
}

# shot NAME ARGS...: run the app with the fake camera and save docs/images/NAME.png.
shot() {
  local name="$1"
  shift
  echo "== $name"
  "${isolate[@]}" "$app" --fake --theme "$theme" --screenshot-delay "$delay" \
    --screenshot "$work/$name.png" "$@"
  magick "$work/$name.png" -resize "${max_width}x>" -strip "$out_dir/$name.png"
  magick identify -format "   %f: %wx%h\n" "$out_dir/$name.png"
}

# Install the example plugins of plugins/ into the data folder, signed with a throwaway key that
# the trust store there trusts: the same files the app writes when it installs a plugin.
install_example_plugins() {
  local key_id header b64
  key_id="$("$rx_plugin" keygen "$work/example" | sed -n 's/^key id //p')"
  # The .pub file is two lines: a header and the base64 key.
  header="$(sed -n 1p "$work/example.pub")"
  b64="$(sed -n 2p "$work/example.pub")"
  printf '{"keys":[{"id":"%s","name":"Example key","public_key":"%s\\n%s\\n","added":"2026-01-01","source":"user","enabled":true}]}\n' \
    "$key_id" "$header" "$b64" >"$data/trusted-keys.json"
  local records="{" sep="" dir id digest
  for dir in plugins/*/; do
    [ -f "$dir/manifest.toml" ] || continue
    id="$(sed -n 's/^id *= *"\(.*\)"/\1/p' "$dir/manifest.toml")"
    "$rx_plugin" sign "$dir" --key "$work/example.key" --out "$work/$id.zip" >/dev/null
    mkdir -p "$data/plugins/$id"
    (cd "$data/plugins/$id" && unzip -q "$work/$id.zip")
    # Digest of the installed files, as rx_plugin::package_digest computes it.
    digest="$(
      cd "$data/plugins/$id"
      find . -type f ! -name signature.toml -printf '%P\n' | LC_ALL=C sort | while read -r file; do
        printf '%s\0%s\n' "$file" "$(sha256sum "$file" | cut -d' ' -f1)"
      done | sha256sum | cut -d' ' -f1
    )"
    records+="$sep\"$id\":{\"enabled\":true,\"autostart\":false,\"signer\":\"$key_id\",\"digest\":\"$digest\"}"
    sep=","
  done
  echo "$records}" >"$data/plugins.json"
}

for name in "${wanted[@]}"; do
  case "$name" in
    main-window)
      fresh_data "$name"
      shot "$name" --allow-unsigned --script "$work/live.lua" --feature-open ExposureTime
      ;;
    analysis-views)
      fresh_data "$name"
      shot "$name" --allow-unsigned --script "$work/live.lua" --demo-views
      ;;
    kiosk)
      fresh_data "$name"
      cat "$work/setup.lua" docs/scripting/examples/kiosk.lua >"$work/kiosk.lua"
      shot "$name" --allow-unsigned --script "$work/kiosk.lua" -- auto
      ;;
    ai-chat)
      # AI on, with a local Ollama provider (only shown, never contacted).
      fresh_data "$name" '(ai:(enabled:true,active:Some(0),providers:[(name:"Ollama",base_url:"http://localhost:11434/v1",default_model:Some("qwen3:8b"))]))'
      cat "$work/live.lua" "$work/overlay.lua" >"$work/chat.lua"
      printf 'rx.app.show("features", false)\n' >>"$work/chat.lua"
      shot "$name" --allow-unsigned --script "$work/chat.lua" --chat-file "$work/chat.json"
      ;;
    plugin-manager)
      fresh_data "$name"
      install_example_plugins
      shot "$name" --open-plugin-manager=dev.javerik.racs.snapshot-stats
      ;;
    *)
      echo "screenshots.sh: unknown screenshot '$name' (known: ${all[*]})" >&2
      exit 2
      ;;
  esac
done

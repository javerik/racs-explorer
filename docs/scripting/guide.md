# Scripting guide

racs-explorer runs **Lua 5.5** scripts through the `rx.*` API. Scripts can inspect the camera,
analyse frames, save and export data, drive the GUI, build their own windows and panels, call HTTP
endpoints and react to application events. The same API is used by the console, the editor, script
files and plugins.

- [Generated API reference](api.md) — every function with its signature, permissions and example.
- [Generated hook reference](hooks.md) — every event and its payload.
- [Examples](examples/) — runnable scripts for the common workflows.

## Getting started

A script is a plain `.lua` file. The smallest one prints the version:

```lua
print("racs-explorer " .. rx.version)
```

Scripts reach the application only through `rx.*`. The core functions are `rx.version`, `rx.args`,
`rx.log`, `rx.sleep`, `rx.on`, `rx.once`, `rx.off` and `rx.hooks`; everything else lives in a
namespace such as `rx.camera`, `rx.frame`, `rx.io`, `rx.image`, `rx.view`, `rx.app`, `rx.ui`,
`rx.http` and `rx.json`.

Typical first steps:

```lua
-- Use the camera that is open in the GUI (or open the fake one for experiments).
if not rx.camera.is_open() then
  rx.camera.open("fake")
end

if rx.camera.snapshot{timeout_ms = 5000} then
  local frame = assert(rx.frame.current())
  local stats = frame:stats(1)          -- part 1, the first part
  print(stats.min, stats.max, stats.mean)
end
```

Part indices are **1-based**; pixel coordinates passed to `frame:get`, `frame:profile`,
`rx.image.readout` and the `rect` arguments are **0-based**. `rx.camera.snapshot()` returns a
boolean; the image itself comes from `rx.frame.current()` (or `rx.frame.wait()` for the next frame).

### Console and editor

- **Console** (Windows menu or Ctrl+L): a bottom panel that runs Lua line by line in one session;
  globals survive between lines until you press Stop. The history keeps the last 200 lines.
- **Editor** (Ctrl+E): opens, edits and saves `.lua` files with syntax colours, runs the file and
  marks the line of an error.
- Both run unsigned code, so they are locked until **Allow unsigned scripts** is switched on in
  **Settings → Trusted keys** (default off). Switching it off stops what they run. Scripts cannot change this
  setting.
- Their scripts ask for permissions like any loose script (see
  [Capabilities and permissions](#capabilities-and-permissions)).

### Starting with a script: `--script` and `--headless`

```sh
racs-explorer --script focus.lua --allow-unsigned 192.168.1.10 -- arg1 arg2   # GUI; runs once the camera is open
racs-explorer --headless --script grab.lua --allow-unsigned --grant fs-write=/data,camera-write 192.168.1.10
echo 'print(rx.version)' | racs-explorer --headless --allow-unsigned --script -
racs-explorer --headless --plugin dev.example.logger --grant net-http=example.com
```

- Arguments after `--` arrive in `rx.args`. `--script -` reads the script from stdin.
- A `.lua` file is unsigned code: it needs `--allow-unsigned` (with a window, "Allow unsigned
  scripts" in Settings → Trusted keys works too).
- `--headless` runs the real application without a window and exits with **0** on success, **1** on
  a script error, **2** on a usage error, or the code passed to `os.exit(n)` / `rx.exit(n)`.
  `print` goes to stdout, errors to stderr.
- Headless scripts cannot be asked for permissions: grant them with
  `--grant net-http=HOST,fs-read=PATH,fs-write=PATH,camera-write,camera-files,app-control,process`
  (dotted names like `net.http` work too); everything else is denied.
- `rx.ui`, `rx.view`, `rx.image`, `rx.app.screenshot` and `rx.app.show` fail headless with
  "not available in headless mode".
- Installed plugins start with `--plugin <id>` (repeatable); headless without `--script` the
  process ends when the plugins end.

## Threading model

Every script runs on **its own thread** with its own Lua state (ADR 0006). Consequences:

- Host functions such as `rx.camera.snapshot()` or `rx.io.open_image()` **block the script thread**
  until the GUI answered. They never block the GUI.
- The GUI drains script requests once per frame. A long camera command keeps the script waiting but
  the window stays responsive.
- `print`, errors and `rx.log` go to the script output, which the console and the log show.
- `rx.frame`, `rx.http` and the plain-file functions of `rx.io` may do their work on the script
  thread; `rx.camera`, `rx.image`, `rx.view`, `rx.app` and the image functions of `rx.io` always ask
  the GUI.
- A script ends when its main chunk returned **and** nothing keeps it alive. `rx.on`, an open
  `rx.ui` window or a running `rx.ui` panel hold it alive; `rx.off` and closing the window release
  it.
- Events arrive **one at a time**, while the script sleeps (`rx.sleep`) and after its main chunk
  returned. A handler that runs long delays later events and requests; keep handlers short and let
  the main script do slow work.
- The runtime enforces a memory limit per script (256 MiB by default) and can stop a script even
  while it is inside a binding.

## Hooks and events

`rx.on(name, fn)` subscribes to a hook and returns a subscription id; `rx.once` does it for the next
event only; `rx.off(id)` ends a subscription. `rx.hooks()` lists the available hooks and their
payloads. The complete list is in [hooks.md](hooks.md).

```lua
local id = rx.on("frame_shown", function(event)
  local frame = rx.frame.current()
  if frame then print("frame", event.frame_id) end
end)
```

Some hooks are **coalesced**: `frame_shown` is delivered at a limited rate and always as the latest
event, so a slow script does not fall behind.

### Veto hooks

Hooks whose names start with `before_` run **before** an action. Return `false, "reason"` to cancel
it; returning anything else (or nothing) allows it. The action is parked while the scripts decide,
but the GUI never waits: after `script_veto_ms` (a preference, default 200 ms) the action runs anyway
if no answer arrived.

```lua
rx.on("before_feature_write", function(event)
  if event.params.name == "PixelFormat" then
    return false, "the pixel format is managed by this script"
  end
end)
```

Available veto hooks: `before_feature_write`, `before_stream_start`, `before_file_save` and
`before_action` (every action). See [hooks.md](hooks.md) for payloads. A script that misses the
deadline three times in a row is reported in the log.

## The UI tree

`rx.ui` builds windows and panels from a declarative tree. Create a root with `rx.ui.window{...}` or
`rx.ui.panel{...}`; put widgets into `children`. Every widget can have an `id` (also used by
`window:update`, `window:set_children` and `window:value`), `enabled`, `visible` and `tooltip`.
Handlers are named after the event: `on_click`, `on_change`, `on_submit`, `on_close`.

```lua
local window
window = rx.ui.window{
  id = "demo", title = "Demo", width = 320,
  children = {
    rx.ui.label{id = "label", text = "Hello"},
    rx.ui.button{text = "Change", on_click = function()
      window:update("label", {text = "Changed"})
    end},
  },
}
```

Containers are `vertical`, `horizontal`, `grid`, `group`, `collapsing`, `scroll` and `tabs`.
Widgets are `label`, `button`, `checkbox`, `slider`, `drag_value`, `text_edit`, `combo`, `radio`,
`progress`, `separator`, `image`, `plot` and `table`. Window methods are `update`, `set_children`,
`value` and `close`. The full property and event list is in the [API reference](api.md) and the
`ui_demo.lua` example draws every widget.

Events are delivered as the hook `ui_event`, and the handler stored for the widget runs on the
script thread. Updates are diffed, so only changes reach the GUI.

## Plugin package layout

A plugin is a **folder or `.zip`** with this layout:

```text
my-plugin/
├── manifest.toml      required, at the root
├── main.lua           the entry file named by `entry`
├── assets/            optional icons, data, other Lua files
└── signature.toml     added by `rx-plugin sign` (not written by hand)
```

`rx-plugin pack` turns a folder into a deterministic `.zip`. Limits: at most 1000 files, 16 MiB per
file and 64 MiB uncompressed in total. Paths must be relative and must not contain `.`, `..` or
backslashes. `rx-plugin sign` adds `signature.toml`; `rx-plugin verify` checks it.

### `manifest.toml` reference

```toml
# Reverse-DNS id: lowercase letters, digits, dots and dashes; at least two segments.
id = "dev.example.focus-stack"
# Human-readable name and short description (both must not be empty).
name = "Focus Stack"
version = "1.2.3"
author = "Example"
description = "Stacks camera images and exports the result."
# Relative path to the Lua entry file; must end in `.lua`.
entry = "main.lua"
# Semver requirement on the `rx` API version.
api_version = "^1.0"
# Start the plugin when the application starts (default false).
autostart = false
# Optional relative path to an icon inside the package.
icon = "assets/icon.png"

# One table per capability; `kind` is the capability id without its scope.
[[capabilities]]
kind = "net-http"
hosts = ["api.example.com", "*.example.org"]

[[capabilities]]
kind = "fs-read"
scope = "data"

[[capabilities]]
kind = "fs-write"
scope = "data"

[[capabilities]]
kind = "camera-write"

[[capabilities]]
kind = "camera-files"

[[capabilities]]
kind = "app-control"

[[capabilities]]
kind = "process"

[[capabilities]]
kind = "unsigned-code"
```

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | Reverse-DNS plugin id; also the grantee name. |
| `name` | string | Name shown in the UI. |
| `version` | semver string | Plugin version. |
| `author` | string | Author or vendor. |
| `description` | string | What the plugin does. |
| `entry` | string | Relative `.lua` file inside the package. |
| `api_version` | semver requirement | API versions the plugin supports. |
| `capabilities` | list of tables | Permissions the plugin may ask for. |
| `autostart` | bool (default `false`) | Start with the application. |
| `icon` | string (optional) | Relative path to an icon. |

A plugin may only use capabilities its manifest declares. Relative file scopes are resolved against
the plugin's data folder (the same folder `rx.io.data_dir()` returns). A capability that is not
declared fails with `not declared in the plugin's manifest` without asking the user.

### Installing and running plugins

- **Plugins → Install Plugin…** installs a `.zip` (developer mode also accepts a folder) into the
  application's data folder, one subfolder per plugin id.
- A package signed by a trusted key installs directly; for an unknown key the dialog shows the key
  id and fingerprint and asks whether to trust it; unsigned packages are refused unless "Allow
  unsigned scripts" is on. Declared capabilities can be approved at install.
- Before every run the installed folder is verified again (signature, and a digest recorded at
  install), so changes on disk are detected.
- Updating keeps the grants, except for newly declared capabilities; if the signing key changed,
  all grants are revoked.
- Plugins with `autostart = true` start after the main window is up, sorted by id. A plugin that
  fails is marked failed; the application keeps running. Hooks: `plugin_installed`,
  `plugin_started`, `plugin_stopped`.
- Factory-signed packages in a `plugins/` folder next to the executable are installed on start.

### Plugins in the settings

**Settings → Plugins** (also **Plugins → Manage Plugins…**) lists the installed plugins (name, version, author, signer and trust
state, enabled, autostart, running or failed) with their details: description, capabilities with
their grant state and **Revoke** buttons, the output of the last run, and the windows, panels, menu
entries and other GUI elements a running plugin added.

- Actions: Install from file…, Update (same plugin id only), Remove (asks first; bundled plugins
  stay removed), Enable/Disable, Run/Stop, Autostart, Open plugin folder.
- **Settings → Trusted keys**: the factory key (can be disabled, with a warning, but not removed) and your
  own keys with their fingerprints; Add key from file, Export (saves the public key), Remove.
- **Allow unsigned scripts** (default off) also unlocks the console and editor. Switching it off,
  or removing or disabling a key, stops the plugins and scripts that are no longer allowed.

## Capabilities and permissions

Every binding that can change something is documented with a **capability**. The current ids and
what they cover:

| Id | Allows |
| --- | --- |
| `net-http` | HTTP(S) requests to the hosts in the scope (`example.com`, `*.example.com`). |
| `fs-read` | Reading a file or everything below a directory. |
| `fs-write` | Writing a file or everything below a directory. |
| `camera-write` | Writing camera features, executing commands, AOI changes, snapshots, loading a config. |
| `camera-files` | Uploading and downloading files on the camera. |
| `app-control` | Preferences, theme and exiting the application. |
| `process` | Starting processes (reserved; no binding uses it yet). |
| `unsigned-code` | Running a plugin whose signature is missing, unknown or invalid. Disabled by default. |

Paths in a script are resolved **before** the permission check: they are made absolute, `.` and
`..` are collapsed and the result is compared with the granted scope. The same checked path is then
used by the host. `rx.io.data_dir()` is the script's own writable folder and needs no permission;
`rx.io` functions that write elsewhere ask for `fs-write`.

The permission gate runs on the script thread:

- Scripts from the console, the editor or a file (`local-scripts`) may ask for anything the user
  approves.
- A plugin may only ask for capabilities declared in its manifest.
- The user answers **Allow once**, **Allow always** or **Deny**. "Always" decisions are saved in
  `script-grants.json` in the application's storage directory; "once" decisions last until the
  script run ends.
- Denying one script does not deny other scripts. Prompts close when their script is stopped.
- Headless hosts can preselect grants; in a window the prompts are normal dialogs.

- Headless runs never prompt: `--grant` and grants a plugin already has are allowed, everything
  else is denied.

## Saving code as a plugin

Code from the AI chat or the script editor can be kept as a plugin and run again later:

- **Save as plugin…** on a Lua code block in the AI chat (also on the code of a `run_lua` call) or in the script
  editor's toolbar opens the **Save as Plugin** form.
- In the chat you can also ask the AI to "make this a plugin": it calls the `create_plugin` tool, which opens the same
  form filled in with its name, description and permissions. Nothing is installed until you click **Install**.
- The form has the name, the id (`local.<name>`, editable), version, author, description, the permissions the plugin
  may ask for and "Start with the application". Permissions the code seems to use are ticked; file permissions need
  the folders or files (comma-separated), internet access the hosts. You are still asked before the plugin uses one.
- **Install** signs the package with the key of this computer and installs it; the settings open at it.
  Installing again with the same id updates the plugin.
- **Export…** saves a signed `.zip` for other computers.

### The local key

The first plugin made in the app creates an Ed25519 key pair for this computer. The private key is kept in the OS
keyring (entry `plugin-signing-key` of the service `racs-explorer`; the keyring may ask to be unlocked), the public
key is added to **Trusted keys** as "Local plugins". So these plugins run without "Allow unsigned scripts".

- To run an exported plugin on another computer, export the public key there with **Trusted keys → Export...** on
  this computer and add it with **Add key from file** on the other one.
- If you disable the key, plugins made with it stop and no new ones are installed until you enable it again.
- If the keyring entry is deleted, a new key is made next time; plugins made with the old key keep working while it
  stays trusted, but updating them with the new key resets their permissions.

## Signing a plugin with your own key

`rx-plugin` creates and checks Ed25519 signatures. Use your own key when you distribute a plugin
outside the bundled, factory-signed ones.

```sh
# 1. Build the CLI.
cargo build --release -p rx-plugin

# 2. Create a key pair. Keep the `.key` private; share only the `.pub` file.
./target/release/rx-plugin keygen author
# wrote author.pub
# wrote author.key
# key id 0123456789abcdef

# 3. Pack and sign the folder in one step (a zip can be signed too).
./target/release/rx-plugin sign plugins/my-plugin \
    --key author.key --out /tmp/my-plugin.zip

# 4. Verify the signature against your public key.
./target/release/rx-plugin verify /tmp/my-plugin.zip --pub author.pub
# trusted: author (0123456789abcdef)
```

`sign` recomputes the package digest over every file except `signature.toml` and writes a
`signature.toml` with the algorithm, the key id and the base64 signature. The same key id is what
users see when a plugin needs trust.

## Trusting keys

Verification is always “is this package signed by a key in the trust store?”. A local build starts
with exactly the **factory key** compiled into the application (`keys/factory.pub`), so bundled
plugins verify out of the box. See [factory-key.md](factory-key.md) for the factory key's role and
rotation.

For a key of your own:

- `rx-plugin verify package.zip --pub author.pub` checks one package against that public key without
  changing any application state. Repeat `--pub` to accept several keys.
- The application's trust store (`rx_plugin::TrustStore`) can add a user key
  (`TrustStore::trust`), disable a key (`set_enabled`, also for the factory key) or remove a user key
  (`untrust`; the factory key can only be disabled). It is saved as TOML or JSON.
- A package signed by an unknown or disabled key is **not** trusted. Installing it asks the user to
  trust the key first; unsigned plugins are refused unless “Allow unsigned scripts” is enabled
  (default off).

## Examples

All examples live in [`docs/scripting/examples/`](examples/) and are executed by the workspace tests
(with the fake camera; the HTTP one against a local mock server):

| File | What it shows | Capabilities |
| --- | --- | --- |
| [`snapshot_stats.lua`](examples/snapshot_stats.lua) | Snapshot, then statistics of every part. | none |
| [`live_profile.lua`](examples/live_profile.lua) | `frame_shown` hook, profile of the middle row, CSV export. | none (writes to `data_dir()`); otherwise `fs-write` |
| [`feature_sweep.lua`](examples/feature_sweep.lua) | Write a feature through several values and compare statistics. | `camera-write` |
| [`custom_panel.lua`](examples/custom_panel.lua) | Docked panel with buttons, labels and handlers. | none |
| [`http_upload.lua`](examples/http_upload.lua) | JSON statistics uploaded over HTTP. | `net-http` |
| [`ui_demo.lua`](examples/ui_demo.lua) | Every `rx.ui` widget in a window and a panel. | none |
| [`kiosk.lua`](examples/kiosk.lua) | Wizard in the central area, then a full-screen image stream with a live overlay. | `camera-write` (exposure) |

The examples assume a camera is already open. The tests open the fake camera first
(`ScriptRig::open_fake`); the tests run them through the app's `ScriptRig`, which has the real
script host and GUI but no window. To run one yourself without a window:
`racs-explorer --headless --fake --allow-unsigned --grant camera-write --script docs/scripting/examples/feature_sweep.lua`.

## Extending the GUI and layouts

Scripts can add to the existing GUI; they cannot replace built-in entries, but they can hide
them (see [Customizing the GUI](#customizing-the-gui)). Every
contribution shows the script or plugin name in its tooltip and disappears when the script stops;
each call returns a handle with `:remove()`.

```lua
rx.ui.menu{path = "Tools/Snapshot", shortcut = "Ctrl+Shift+S",
  on_click = function() rx.camera.snapshot() end}
rx.ui.toolbar_button{icon = "📷", tooltip = "Snapshot", on_click = function() rx.camera.snapshot() end}
rx.ui.context_menu{target = "image", label = "Print value", on_click = function(c)
  print(rx.frame.current():get(c.part, c.x, c.y))   -- c = {x, y, part}; view: {view}; feature: {feature}
end}
rx.ui.feature_panel_section{title = "Mine", children = {rx.ui.label{text = "Hello"}}}
rx.ui.details_tab{title = "Mine", children = {rx.ui.label{text = "Hello"}}}
```

- Menu paths use `/`; a new first segment (e.g. `Tools`) creates a top-level menu. Shortcuts that
  belong to the application (Space, Ctrl+Q/G/H/O) are refused.
- Sections and tabs use the same widget tree and event handlers as `rx.ui` windows.
- Layouts: `rx.ui.layout.get()` returns panels, panel widths, the plot-area split and view
  placement, script panels and the hidden stock parts (`hidden`); `apply(layout)` restores one (missing views or plugins are skipped
  with a log line); `save(name)` / `load(name)` / `list()` keep named layouts in the application's
  storage folder. Applying and saving need the `app-control` permission. Saved layouts are also in
  **View → Layouts**.
- Example: [`ui_ext_demo.lua`](examples/ui_ext_demo.lua).

## Customizing the GUI

Scripts and plugins can tailor the main window while they run: hide stock parts, put their own
widgets into stock bars, draw over the image stream, and replace the central area, for example
first a setup wizard and then a full-screen image stream. Everything a script changes is undone
when it stops, and **Ctrl+Shift+F12** always brings the standard GUI back. The example
[`kiosk.lua`](examples/kiosk.lua) uses all of it.

### Hiding stock parts

Every stock part of the main window has an id. `rx.ui.stock.hide` and `rx.ui.stock.show` take one
id or a list; an unknown id is an error naming it. Ids are dotted: hiding a part hides the parts
below it (`header` hides `header.menu.file`). No permission is needed.

```lua
rx.ui.stock.hide{"header.menu", "stream_bar.snapshot", "image.toolbar.palette"}
for _, part in ipairs(rx.ui.stock.list()) do print(part.id, part.shown) end
rx.ui.stock.show("header.menu")
```

- What a script hides comes back when the script stops. Several scripts combine: a part is hidden
  while any of them hides it, and `show` only undoes the calling script's `hide`.
- Hidden panels stay hidden even when their toggle or `rx.app.show` turns them on; they appear as
  they were once shown again. Shortcuts of hidden menus do not fire (Space, Ctrl+G and Ctrl+H
  stop when both the Device menu and their stream-bar button are hidden).
- Layouts store the hidden parts in `hidden`. An applied layout hides them until another layout is
  applied, also after a restart.
- **Ctrl+Shift+F12** always restores the standard GUI: it clears all hiding (scripts keep
  running) and writes a line to the log. Scripts cannot take this shortcut. `--reset-gui` starts
  with the standard GUI and ignores the hidden parts of layouts during that session.
| Id | Part |
|---|---|
| `header` | Menu row at the top |
| `header.logo` | Logo and name |
| `header.menu` | All menus, including scripts' menus |
| `header.menu.file`, `.device`, `.view`, `.wizards`, `.windows`, `.plugins`, `.tools`, `.help` | One menu |
| `header.toggles` | Panel toggles; `header.toggles.chat`, `.details`, `.features`, `.cameras` one of them |
| `header.settings` | Settings button |
| `header.camera` | Camera chip |
| `stream_bar` | Stream bar |
| `stream_bar.start`, `.snapshot`, `.status`, `.metrics` | Start/Stop, Snapshot, Live/Idle state, metric cards |
| `status_bar` | Status bar at the bottom |
| `cameras`, `features`, `details`, `chat` | Side panels |
| `image.toolbar` | Image view toolbar and the range bar |
| `image.toolbar.palette`, `.tools`, `.aoi`, `.data_view`, `.scale`, `.new_views`, `.side`, `.range` | One group of the toolbar |
| `image.readout` | Pixel value under the pointer |
| `views.headers` | Headers of the analysis views |
| `views.close`, `views.pop_out`, `views.settings` | Close, pop-out and settings buttons of the analysis views |

### Widgets in stock bars

`rx.ui.stock.insert{at = <slot>, children = {...}}` puts an `rx.ui` widget tree (the widgets of
[the UI tree](#the-ui-tree), with the same handlers as in windows) into a stock bar:

| Slot | Where |
|---|---|
| `header` | Menu row, after the menus |
| `stream_bar` | Stream bar, after Snapshot |
| `status_bar` | Right part of the status bar |
| `image.toolbar` | End of the image view toolbar |

```lua
local clicks = 0
local bar
bar = rx.ui.stock.insert{at = "stream_bar", children = {
  rx.ui.button{text = "Count", on_click = function()
    clicks = clicks + 1
    bar:update("count", {text = clicks .. " clicks"})
  end},
  rx.ui.label{id = "count", text = "0 clicks"},
}}
```

- The handle has `update(id, props)`, `set_children(id, children)`, `value(id)` and `remove()`.
- Several inserts in one slot keep their order. They are hidden with their bar, stay on
  Ctrl+Shift+F12 and are removed when the script stops. An unknown slot is an error naming it.

### Image overlays

Scripts draw text, markers, lines, rectangles and circles over the image stream with
`rx.image.overlay{...}`, which returns a handle with `:set{...}` (changes some fields) and
`:remove()`. `rx.image.clear_overlays()` removes all of the script's overlays.

```lua
local box = {x0 = 280, y0 = 200, x1 = 400, y1 = 280}
rx.image.overlay{kind = "rect", x0 = box.x0, y0 = box.y0, x1 = box.x1, y1 = box.y1,
  color = "#ff4040", width = 2, fill = {255, 64, 64, 40}}
rx.image.overlay{kind = "circle", x = 340, y = 240, r = 30, color = "#40a0ff"}
local label = rx.image.overlay{kind = "text", x = box.x0, y = box.y1 + 4, text = "",
  fill = "#000000b0", color = "#ffffff"}
rx.on("frame_shown", function()
  local stats = rx.frame.current():stats(1, box)
  label:set{text = string.format("mean %.1f", stats.mean)}
  local markers = {}
  for i = 1, 200 do markers[i] = {kind = "marker", x = i * 3, y = 100} end
  rx.image.overlays(markers)        -- one request for the whole list
end)
```

- Coordinates are image pixels: `(x, y)` is the centre of pixel `(x, y)`, the same numbers as
  `rx.image.readout` and `frame:get`; fractions are allowed. `text` and `marker` use `x, y` (the
  text's top-left corner), `circle` `x, y` and the radius `r` in pixels, `line` and `rect`
  `x0, y0, x1, y1`.
- `color` and `fill` are `'#rrggbb'`, `'#rrggbbaa'` or `{r, g, b [, a]}` (0–255); the default is
  yellow without fill. `fill` fills rectangles and circles and is the background of a text;
  `fill = false` in `set` removes it. `width` (default 1.5) and `size` (text height 14, marker
  size 12) are screen points, so lines and texts keep their size at every zoom.
- Overlays follow zoom and pan, are drawn above the image and the user's shapes, cannot be
  selected and are not part of exports. They disappear when the script stops, and while a script
  has overlays it keeps running (like its windows).
- Many overlays that change every frame: use `rx.image.overlays(list)`. It replaces the list of
  the previous `overlays` call in one request, drawn below the overlays made with `overlay`
  (which stay). Every call waits for the GUI's next frame, so updating 200 handles one by one
  takes 200 frames; one list per frame does not, and the GUI swaps it at once without flicker.

### Central area and full screen

`rx.ui.stock.central{mode = …}` chooses what the central area shows:

- `views`: the stock image and analysis views (the default),
- `image`: only the image stream, without tabs, view headers, image toolbar, range bar or legend.
  Zoom, pan, the drawing tools and the context menu keep working; the pixel under the pointer is
  shown in the bottom right corner (hide it with `image.readout`),
- `script`: the script's own widget tree (`children`, the widgets of [the UI tree](#the-ui-tree)).
  It returns a `Window` handle with `update`, `set_children` and `value`, and handlers such as
  `on_click` run as in a window. The next `central` call replaces the tree.

`rx.app.fullscreen(true)` puts the main window into full-screen mode, `false` ends it. The user can
always leave it with **F11** (or View → Full screen), and the app never starts in full screen, also
when it was closed in it.

```lua
local wizard
wizard = rx.ui.stock.central{mode = 'script', children = {
  rx.ui.label{id = 'step', text = 'Step 1: point the camera at the target'},
  rx.ui.button{text = 'Start', on_click = function()
    rx.camera.start()
    rx.ui.stock.central{mode = 'image'}
    rx.app.fullscreen(true)
  end},
}}
rx.ui.stock.hide{"header", "stream_bar", "status_bar", "cameras", "features", "details"}
```

- Switching modes keeps the views and their settings, and the live image keeps running.
- The last script that sets a mode wins. When that script stops, the area shows the views again;
  the window leaves full screen when the script that turned it on stops.
- A script in `image` or `views` mode has nothing that keeps it running: keep it alive (a hook,
  a window or `rx.sleep`) for as long as the mode should last. A `script` tree keeps it running
  like a window.
- **Ctrl+Shift+F12** also brings the views back and leaves full screen; the script keeps running
  and its tree stays open (but not shown) until the next `central` call.

### Example: a kiosk

[`kiosk.lua`](examples/kiosk.lua) hides the menu row, stream bar, status bar and side panels, shows a
two-step wizard (exposure, palette) in the central area, and on **Start** writes the settings,
starts the live image, switches to `image` mode and full screen, and draws a crosshair, a circle
and a label with the mean of the centre and the frame rate on every frame. Try it with the fake
camera; `auto` skips the wizard and keeps the camera's exposure:

```sh
racs-explorer --fake --allow-unsigned --script docs/scripting/examples/kiosk.lua
racs-explorer --fake --allow-unsigned --script docs/scripting/examples/kiosk.lua --screenshot /tmp/kiosk.png -- auto
```

What happens to each change, in short:

| Change | When the script stops | Ctrl+Shift+F12 | Saved in layouts |
|---|---|---|---|
| `rx.ui.stock.hide` | shown again | shown again | yes (`hidden`) |
| `rx.ui.stock.insert` | removed | stays | no |
| `rx.image.overlay(s)` | removed | stays | no |
| `rx.ui.stock.central` | views again | views again | no |
| `rx.app.fullscreen` | left | left | no |

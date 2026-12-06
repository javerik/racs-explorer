# Script API reference

Generated from the binding registry by
`cargo run -p rx-script --example gen-api-docs`. Do not edit it by hand.

The [scripting guide](guide.md) explains how to use these functions. The `Frame` userdata
methods are listed after the namespaces, and every [hook](hooks.md) has its own page.

Parameters and return values are in each signature. A function raises a Lua error for
invalid arguments, a host failure (no camera, an I/O or HTTP error) or a denied
capability; `pcall` catches it. Function-specific conditions are in the description.

## `rx`

### `rx.args: table`

Arguments the script was started with.

Example:

```lua
print(rx.args[1])
```

### `rx.exit(code: integer|boolean|nil)`

Ends the script, not the application. With `--headless`, `code` becomes the exit code of the process. Also available as `os.exit`.

Example:

```lua
if not rx.camera.snapshot() then rx.exit(3) end
```

### `rx.hooks(): {{name: string, payload: string}}`

All hooks and what their events contain.

Example:

```lua
for _, hook in ipairs(rx.hooks()) do print(hook.name) end
```

### `rx.log(msg: string)`

Writes a message to the script log.

Example:

```lua
rx.log("camera opened")
```

### `rx.off(subscription: integer): boolean`

Ends a subscription of `rx.on` or `rx.once`. False if it had ended already.

Example:

```lua
rx.off(id)
```

### `rx.on(name: string, fn: function(event: table)): integer`

Calls `fn` whenever the hook `name` happens; the script keeps running until `rx.off`. A function for a `before_*` hook can cancel the action with `return false, "reason"`, if it answers in time.

Example:

```lua
local id = rx.on("frame_shown", function(event) print(event.frame_id) end)
```

### `rx.once(name: string, fn: function(event: table)): integer`

Like `rx.on`, for the next event only.

Example:

```lua
rx.once("device_opened", function(event) print(event.model) end)
```

### `rx.sleep(ms: number)`

Waits and handles events meanwhile. `rx.sleep(0)` only handles waiting events.

Example:

```lua
rx.sleep(500)
```

### `rx.version: string`

Version of racs-explorer.

Example:

```lua
print(rx.version)
```

## `rx.app`

### `rx.app.action(name: string [, params: table]): any`

Run any `AppAction` by name; `rx.app.actions()` lists them. Camera writes need `camera-write`, camera file transfers `camera-files`, preferences, theme and exit `app-control`, and a `path` needs `fs-read` or `fs-write` for it (relative paths are inside the script's data folder). Without `path` the user picks the file.

Example:

```lua
rx.app.action("write_feature", {name = "Gain", value = 7})
```

Needs permission: `camera-write`

### `rx.app.actions(): {{name: string, doc: string, params: {{name: string, type: string}}}}`

Every action `rx.app.action` accepts.

Example:

```lua
for _, action in ipairs(rx.app.actions()) do print(action.name) end
```

### `rx.app.fullscreen(on: boolean)`

Turns the window's full-screen mode on or off. The window leaves full screen when the script that turned it on stops, and on Ctrl+Shift+F12.

Example:

```lua
rx.app.fullscreen(true)
```

### `rx.app.screenshot(path: string)`

Save a PNG of the window to `path`. Needs the `fs-write` permission for it.

Example:

```lua
rx.app.screenshot("/data/window.png")
```

Needs permission: `fs-write`

### `rx.app.show(panel: string, show: boolean)`

Show or hide a panel: `cameras`, `features`, `info` or `log`.

Example:

```lua
rx.app.show("log", true)
```

## `rx.camera`

### `rx.camera.close()`

Closes the camera. Not while live.

Example:

```lua
rx.camera.close()
```

### `rx.camera.discover{timeout_ms: number?, loopback: boolean?}: table[]`

Searches the network. Every device has `id`, `vendor`, `model`, `serial`, `version`, `ip`, `mac` and `nic` (the network interface it was found on).

Example:

```lua
for _, device in ipairs(rx.camera.discover{timeout_ms = 1000, loopback = true}) do print(device.ip) end
```

### `rx.camera.download(file: string, path: string)`

Saves one of `rx.camera.files()` as a local file. Not while live. Also needs `fs-write` for the local file.

Example:

```lua
rx.camera.download("UserSetCurrent", "/data/camera.bin")
```

Needs permission: `camera-files`

### `rx.camera.execute(feature: string)`

Executes a command feature.

Example:

```lua
rx.camera.execute("TriggerSoftware")
```

Needs permission: `camera-write`

### `rx.camera.files(): string[]`

Names of the files the camera gives access to.

Example:

```lua
local names = rx.camera.files()
```

### `rx.camera.get(feature: string): any`

Reads a feature from the camera; nil if it has no value now.

Example:

```lua
local gain = rx.camera.get("Gain")
```

### `rx.camera.info(feature: string?): table`

Without a name: the open camera (`vendor`, `model`, `serial`, `version`, `mac`, `ip`, `key`, `live`). With the name of a feature: `name`, `display_name`, `type`, `category`, `visibility`, `access` (`RO`, `WO` or `RW`), `description`, `unit`, `min`, `max`, `inc`, `entries` (each with `name`, `display_name`, `value`, `available`), `available`, `locked` and the current `value`.

Example:

```lua
local width = rx.camera.info("Width")
print(width.value, width.min, width.max)
```

### `rx.camera.is_live(): boolean`

Whether the live image runs.

Example:

```lua
print(rx.camera.is_live())
```

### `rx.camera.is_open(): boolean`

Whether a camera is open.

Example:

```lua
if not rx.camera.is_open() then rx.camera.open("fake") end
```

### `rx.camera.list{category: string?, visibility: string?}: table[]`

The features, or those below a category. `visibility`: `Beginner`, `Expert` or `Guru` (default, all of them). Every feature has `name`, `display_name`, `type`, `category`, `visibility` and `access`.

Example:

```lua
local features = rx.camera.list{category = "Scan3dControl", visibility = "guru"}
```

### `rx.camera.load_config(path: string): string[]`

Loads a camera configuration (.cfg) and returns warnings. Not while live. Also needs `fs-read` for the file.

Example:

```lua
rx.camera.load_config("/data/camera.cfg")
```

Needs permission: `camera-write`

### `rx.camera.open(device: string): table`

Opens a camera by IP address, or by id, MAC or serial number if it was discovered; `"fake"` is the built-in fake camera. Closes the camera that was open. Returns the same as `rx.camera.info()`.

Example:

```lua
local cam = rx.camera.open("192.168.10.101")
```

### `rx.camera.save_config(path: string): string[]`

Saves the camera configuration (.cfg) and returns messages. Not while live.

Example:

```lua
rx.camera.save_config("/data/camera.cfg")
```

Needs permission: `fs-write`

### `rx.camera.search(text: string): table[]`

The features with `text` in their name, like `rx.camera.list`.

Example:

```lua
local found = rx.camera.search("exposure")
```

### `rx.camera.set(feature: string, value: number|boolean|string)`

Writes a feature; enumerations take the name of the entry. Restarts the live image if the camera needs it.

Example:

```lua
rx.camera.set("ExposureTime", 5000)
```

Needs permission: `camera-write`

### `rx.camera.snapshot{timeout_ms: number?}: boolean`

Grabs a single image and waits for it; false if none arrived in time. Without `timeout_ms` the preferences decide.

Example:

```lua
if rx.camera.snapshot{timeout_ms = 5000} then
  local frame = rx.frame.current()
end
```

### `rx.camera.start{packet_size: number?}`

Starts the live image. Without `packet_size` the preferences decide.

Example:

```lua
rx.camera.start{packet_size = 1500}
```

### `rx.camera.stats(): table`

The last live image or snapshot: `running`, `frames`, `corrupt` (frames), `frame_rate` (Hz) and `bandwidth` (MiB/s).

Example:

```lua
local stats = rx.camera.stats()
print(stats.frame_rate, stats.bandwidth)
```

### `rx.camera.stop()`

Stops the live image.

Example:

```lua
rx.camera.stop()
```

### `rx.camera.upload(file: string, path: string)`

Sends a local file to the camera as one of `rx.camera.files()`. Not while live. Also needs `camera-write`, and `fs-read` for the local file.

Example:

```lua
rx.camera.upload("UserSetCurrent", "/data/camera.bin")
```

Needs permission: `camera-files`

## `rx.console`

### `rx.console.run()`

Runs the lines typed into the Lua console. Only for the console itself.

Example:

```lua
-- Internal: the console session calls rx.console.run() itself.
```

## `rx.frame`

### `rx.frame.current(): Frame|nil`

The frame currently shown in the image view, or nil.

Example:

```lua
local frame = rx.frame.current()
```

### `rx.frame.wait(opts?: {timeout_ms?: number}): Frame|nil`

Waits for the next new frame; nil after `timeout_ms` (default 5000).

Example:

```lua
local frame = rx.frame.wait{timeout_ms = 10000}
```

## `rx.http`

### `rx.http.get(url: string [, opts: table]): table`

`rx.http.request` with method `GET`.

Example:

```lua
local r = rx.http.get("https://example.com/")
print(r.body)
```

Needs permission: `net-http`

### `rx.http.post(url: string, body: string [, opts: table]): table`

`rx.http.request` with method `POST` and the given body.

Example:

```lua
rx.http.post("https://example.com/api", "{\"value\":1}", {headers = {["content-type"] = "application/json"}})
```

Needs permission: `net-http`

### `rx.http.request(opts: table): table`

Makes an HTTP(S) request. `opts` has `method` (default `GET`), `url`, `headers` (string to string), `body` (string), `timeout_ms` and `insecure` (allow plain `http://` to non-local hosts for this request and its redirects). Returns `{status = number, headers = table, body = string}`. Every host, including redirect targets, needs the `net-http` permission.

Example:

```lua
local r = rx.http.request{method = "GET", url = "https://example.com/"}
print(r.status)
```

Needs permission: `net-http`

## `rx.image`

### `rx.image.add_area(x: integer, y: integer, w: integer, h: integer): integer`

Add a rectangle at `x`, `y` with width `w` and height `h`; returns the shape id.

Example:

```lua
local area = rx.image.add_area(0, 0, 100, 100)
```

### `rx.image.add_line(x0: integer, y0: integer, x1: integer, y1: integer): integer`

Add a line from `(x0, y0)` to `(x1, y1)`; returns the shape id.

Example:

```lua
local line = rx.image.add_line(10, 20, 300, 20)
```

### `rx.image.auto_range()`

Let the colour range follow the image values.

Example:

```lua
rx.image.auto_range()
```

### `rx.image.clear_overlays()`

Removes every overlay of this script (handles and the `overlays` list).

Example:

```lua
rx.image.clear_overlays()
```

### `rx.image.fit()`

Fit the image into the view.

Example:

```lua
rx.image.fit()
```

### `rx.image.move(id: integer, x0: integer, y0: integer, x1: integer, y1: integer)`

Move a shape to the corners `(x0, y0)` and `(x1, y1)`. A table with `{dx=, dy=}` translates it; `{x=, y=, w=, h=}` sets its bounds.

Example:

```lua
rx.image.move(line, {dx = 5, dy = 0})
```

### `rx.image.overlay(fields: {kind: 'text'|'marker'|'line'|'rect'|'circle', x?, y?, x0?, y0?, x1?, y1?, r?, text?, color?, fill?, width?, size?}): Overlay`

Draws an overlay over the image stream until it is removed or the script stops (it keeps the script running). Coordinates are image pixels, `(x, y)` is the centre of pixel `(x, y)`, fractions are allowed: `text` and `marker` use `x, y` (the text's top-left corner), `circle` `x, y` and the radius `r` in pixels, `line` and `rect` `x0, y0, x1, y1`. `color` and `fill` are `'#rrggbb'`, `'#rrggbbaa'` or `{r, g, b [, a]}` (default yellow, no fill; `fill` is the background of a text). `width` (line width, default 1.5) and `size` (text height, default 14, or marker size, default 12) are screen points, so they stay the same at every zoom. Overlays follow zoom and pan, are drawn above the user's shapes and are neither selectable nor exported. Returns a handle with `set{...}` and `remove()`.

Example:

```lua
local cross = rx.image.overlay{kind = "marker", x = 320, y = 240, color = "#00ff00"}
local label = rx.image.overlay{kind = "text", x = 330, y = 250, text = "peak", fill = "#00000099"}
```

### `rx.image.overlays(list: table[])`

Replaces the overlays of the previous `overlays` call with this list, in one request (each entry like the fields of `overlay`). Use it for many overlays that change every frame, e.g. markers from a `frame_shown` hook; an empty list removes them. They are drawn below the overlays made with `overlay`, which stay. At most 10000 entries.

Example:

```lua
rx.on("frame_shown", function()
  local list = {}
  for i = 0, 199 do
    list[#list + 1] = {kind = "marker", x = (i * 37) % 640, y = (i * 53) % 480}
  end
  rx.image.overlays(list)
end)
```

### `rx.image.palettes(): {string}`

Names of the bundled palettes, in menu order, starting with the default `grey`. `grey`: linear grey scale, black to white, the default; `grey-inverted`: grey scale, white to black; `thermal`: black, violet, red, orange, yellow, white, like a thermal camera; `hot`: black, red, yellow, white; `rainbow`: saturated hues from blue to red; `spectrum`: black, violet, blue, cyan, green, yellow, red, white; `turbo`: smooth rainbow from dark blue to dark red, Google's turbo; `viridis`: perceptually uniform, dark blue to yellow; `magma`: perceptually uniform, black to light yellow through purple and pink; `inferno`: perceptually uniform, black to light yellow through purple and orange; `plasma`: perceptually uniform, blue to yellow through magenta; `bands-4`: 4 colour bands for contours; `bands-6`: 6 colour bands for contours; `bands-12`: 12 colour bands for contours; `bands-16`: 16 colour bands for contours; `red`: black, red, pale red; `green`: black, green, pale green; `blue`: black, blue, pale blue; `yellow`: black, yellow, pale yellow; `purple`: black, purple, pale purple; `ice`: black, dark blue, light blue, white; `bronze`: black, brown, orange, pale yellow; `diverging`: blue, white, red, for deviations around the middle of the range.

Example:

```lua
for _, name in ipairs(rx.image.palettes()) do print(name) end
```

### `rx.image.readout(x: integer, y: integer): {x: integer, y: integer, value: integer, z: number}`

Raw value and normed `z` of the pixel at `x`, `y` of the shown part.

Example:

```lua
local pixel = rx.image.readout(100, 20)
print(pixel.value, pixel.z)
```

### `rx.image.remove(id: integer): boolean`

Remove a script shape. Lines are also removed from every line plot.

Example:

```lua
rx.image.remove(line)
```

### `rx.image.set_data_view(part: integer|string)`

Show part `part` of the image (0 = first) or the part with this label.

Example:

```lua
rx.image.set_data_view(0)
```

### `rx.image.set_palette(name_or_path: string)`

Use a bundled palette by name (see `rx.image.palettes`, case-insensitive) or load a `.pal` file. Former palette names (e.g. `"IRON"`, `"greyscal"`, `"cntour12"`) still work and select the closest bundled palette. Loading a file needs the `fs-read` permission for it.

Example:

```lua
rx.image.set_palette("thermal")
```

Needs permission: `fs-read`

### `rx.image.set_range(lo: integer, hi: integer)`

Use the manual colour range `lo` to `hi` (inclusive).

Example:

```lua
rx.image.set_range(0, 4095)
```

### `rx.image.set_scale(mode: string)`

Scale the image: `"S"` (fit), `"F"` (fill) or `"O"` (original size).

Example:

```lua
rx.image.set_scale("S")
```

### `rx.image.shapes(): {{id: integer, kind: string, start: {integer}, end: {integer}}}`

All shapes made by scripts.

Example:

```lua
for _, shape in ipairs(rx.image.shapes()) do print(shape.id, shape.kind) end
```

### `rx.image.zoom(factor: number)`

Show the image at this zoom (1 = original size). Switches to original size.

Example:

```lua
rx.image.zoom(2)
```

## `rx.image.Overlay`

### `rx.image.Overlay.remove(self)`

Removes the overlay from the image. Removing it twice does nothing.

Example:

```lua
marker:remove()
```

### `rx.image.Overlay.set(self, fields: table)`

Changes some fields of the overlay; the others keep their value (also `kind`). `fill = false` removes the fill.

Example:

```lua
label:set{text = string.format("%.1f", value), color = "#ff4040"}
```

## `rx.io`

### `rx.io.append_text(path: string, text: string)`

Appends UTF-8 text to a file, creating it if needed.

Example:

```lua
rx.io.append_text("/data/log.csv", "1,2,3\n")
```

Needs permission: `fs-write`

### `rx.io.data_dir: string`

The script's writable folder below the user data directory. Needs no permission.

Example:

```lua
local dir = rx.io.data_dir()
```

### `rx.io.exists(path: string): boolean`

Whether a file or directory exists.

Example:

```lua
if rx.io.exists("/data/result.txt") then print("there") end
```

Needs permission: `fs-read`

### `rx.io.export(path: string, format: string [, frame: Frame])`

Exports `frame` (default: the shown image) as `bin`, `xyz` or `stl`, like File → Export Image.

Example:

```lua
rx.io.export("/data/cloud.xyz", "xyz")
```

Needs permission: `fs-write`

### `rx.io.list_dir(path: string): string[]`

The names in a directory, sorted.

Example:

```lua
for _, name in ipairs(rx.io.list_dir("/data")) do print(name) end
```

Needs permission: `fs-read`

### `rx.io.mkdir(path: string)`

Creates a directory and its missing parents.

Example:

```lua
rx.io.mkdir("/data/exports")
```

Needs permission: `fs-write`

### `rx.io.open_gendc(path: string): Frame`

Opens a GenDC container like File → Open GenDC Container, shows it and returns it.

Example:

```lua
local frame = rx.io.open_gendc("/data/image.gendc")
```

Needs permission: `fs-read`

### `rx.io.open_image(path: string): Frame`

Opens a TIFF like File → Open Graphics File, shows it and returns it.

Example:

```lua
local frame = rx.io.open_image("/data/image.tif")
```

Needs permission: `fs-read`

### `rx.io.read_text(path: string): string`

Reads a UTF-8 text file.

Example:

```lua
local text = rx.io.read_text("/data/config.json")
```

Needs permission: `fs-read`

### `rx.io.save_gendc(path: string [, frame: Frame])`

Saves `frame` (default: the shown image) as a GenDC container.

Example:

```lua
rx.io.save_gendc("/data/image.gendc")
```

Needs permission: `fs-write`

### `rx.io.save_profile(profile: table, path: string, format: string)`

Exports a line profile as `csv` or `json` with the same schema as the GUI. The profile is a table `{name, color, points}` or `{series = {…}, plotOptions = …, rects = …}`.

Example:

```lua
rx.io.save_profile({name = "row", points = {{0, 1}, {1, 2}}}, "/data/profile.csv", "csv")
```

Needs permission: `fs-write`

### `rx.io.save_tiff(path: string [, frame: Frame])`

Saves every part of `frame` (default: the shown image) as TIFF, like File → Save Image As Tiff.

Example:

```lua
rx.io.save_tiff("/data/image.tif", rx.frame.current())
```

Needs permission: `fs-write`

### `rx.io.show(frame: Frame)`

Shows `frame` in the image view until the camera delivers a newer one.

Example:

```lua
rx.io.show(rx.frame.current())
```

### `rx.io.write_text(path: string, text: string)`

Writes a UTF-8 text file, replacing it.

Example:

```lua
rx.io.write_text("/data/result.txt", "done")
```

Needs permission: `fs-write`

## `rx.json`

### `rx.json.decode(text: string): any`

Decodes JSON text. `null` becomes `rx.json.null`, not Lua `nil`.

Example:

```lua
local value = rx.json.decode("{\"gain\": 7}")
print(value.gain)
```

### `rx.json.encode(value: any [, opts: table]): string`

Encodes a value as JSON. Arrays are tables with the keys 1..n; the empty table is `[]`. `null` is `rx.json.null`. Pretty by default; pass `{pretty = false}` for compact text.

Example:

```lua
local text = rx.json.encode({name = "camera", frames = 3}, {pretty = false})
```

### `rx.json.null: userdata`

The JSON `null` value. It is not Lua `nil`, so it survives in arrays and objects.

Example:

```lua
local value = rx.json.decode("[1, null, 2]")
```

## `rx.ui`

### `rx.ui.button(props: table): table`

Button. Handler: `on_click`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.button{text = 'Go', on_click = function() print('clicked') end}
```

### `rx.ui.checkbox(props: table): table`

Check box. Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.checkbox{text = 'Enabled', value = true, on_change = function(on) print(on) end}
```

### `rx.ui.collapsing(props: table): table`

Children below a header that folds them. `open` is the first state. `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.collapsing{title = 'Details', open = true, children = {rx.ui.label{text = 'Hi'}}}
```

### `rx.ui.combo(props: table): table`

Drop-down list of `options`. Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.combo{value = 'A', options = {'A', 'B'}, on_change = function(v) print(v) end}
```

### `rx.ui.context_menu(opts: {target: 'image'|'view'|'feature', label: string, on_click: function}): Extension`

Adds an entry to a context menu. `on_click(ctx)` gets `{x, y, part}` for the image, `{view = id}` for a view and `{feature = name}` for a feature.

Example:

```lua
rx.ui.context_menu{target = "image", label = "Print value", on_click = function(c)
  print(rx.frame.current():get(c.part, c.x, c.y))
end}
```

### `rx.ui.details_tab(opts: {title?: string, children: table}): Extension`

Adds a tab to the Details drawer. `title` and `children` are taken from the table.

Example:

```lua
rx.ui.details_tab{title = "Mine", children = {rx.ui.label{text = "Hello"}}}
```

### `rx.ui.drag_value(props: table): table`

Number to drag or type. Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.drag_value{value = 1, min = 0, max = 100, integer = true}
```

### `rx.ui.feature_panel_section(opts: {title?: string, children: table}): Extension`

Adds a section below the feature rows. `title` and `children` are taken from the table.

Example:

```lua
rx.ui.feature_panel_section{title = "Mine", children = {rx.ui.label{text = "Hello"}}}
```

### `rx.ui.get(id: string): Window?`

The open window or panel with this id.

Example:

```lua
local w = rx.ui.get('tools')
```

### `rx.ui.grid(props: table): table`

Children in rows of `columns` (default 2). `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.grid{columns = 2, children = {rx.ui.label{text = 'A'}, rx.ui.label{text = 'B'}}}
```

### `rx.ui.group(props: table): table`

Children in a frame. `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.group{title = 'Settings', children = {rx.ui.label{text = 'Hi'}}}
```

### `rx.ui.horizontal(props: table): table`

Children next to each other. `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.horizontal{children = {rx.ui.button{text = 'A'}, rx.ui.button{text = 'B'}}}
```

### `rx.ui.image(props: table): table`

Image from the bytes of a PNG file. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.image{png = png_bytes, width = 96, height = 96}
```

### `rx.ui.label(props: table): table`

Text. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.label{text = 'Hello'}
```

### `rx.ui.menu(opts: {path: string, shortcut?: string, on_click: function}): Extension`

Adds a menu entry. `path` uses '/' for submenus, e.g. "Tools/My entry". `shortcut` is e.g. "Ctrl+Shift+L". Built-in shortcuts cannot be replaced.

Example:

```lua
rx.ui.menu{path = "Tools/Snapshot", shortcut = "Ctrl+Shift+S",
  on_click = function() rx.camera.snapshot() end}
```

### `rx.ui.panel(props: table): Window`

Opens a panel at `side` `left`, `right` (default) or `bottom` of the main window, or `float`. `children` is a list of widgets. Handler: `on_close`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
local p = rx.ui.panel{id = 'tools', title = 'Tools', side = 'right', children = {rx.ui.label{text = 'Hi'}}}
```

### `rx.ui.plot(props: table): table`

Line plot of `series = {{name=, x={…}, y={…}}, …}`; without `x` the points are numbered. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.plot{height = 120, series = {{name = 'line', y = {1, 2, 3}}}}
```

### `rx.ui.progress(props: table): table`

Progress bar; `value` from 0 to 1. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.progress{value = 0.4, text = 'Working'}
```

### `rx.ui.radio(props: table): table`

One radio button per option. Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.radio{value = 'A', options = {'A', 'B'}, on_change = function(v) print(v) end}
```

### `rx.ui.scroll(props: table): table`

Scrolls its children if they are higher than `height` (default 200). `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.scroll{height = 100, children = {rx.ui.label{text = 'Hi'}}}
```

### `rx.ui.separator(props: table): table`

Line. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.separator{}
```

### `rx.ui.slider(props: table): table`

Slider from `min` (default 0) to `max` (default 1; 100 with `integer`). Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.slider{value = 5, min = 0, max = 10, on_change = function(v) print(v) end}
```

### `rx.ui.table(props: table): table`

Table with the titles `columns` and `rows = {{cell, …}, …}`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.table{columns = {'Name', 'Value'}, rows = {{'Width', 2048}}, height = 80}
```

### `rx.ui.tabs(props: table): table`

One child per tab; `options` are the tab titles, `value` is the selected one. `children` is a list of widgets. Handler: `on_change`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.tabs{options = {'A', 'B'}, children = {rx.ui.label{text = 'one'}, rx.ui.label{text = 'two'}}}
```

### `rx.ui.text_edit(props: table): table`

Text input. Enter submits a single-line one. Handler: `on_change`. Handler: `on_submit`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.text_edit{hint = 'Name', on_submit = function(text) print(text) end}
```

### `rx.ui.toolbar_button(opts: {icon?: string, tooltip?: string, on_click: function}): Extension`

Adds a button to the main toolbar.

Example:

```lua
rx.ui.toolbar_button{icon = "📷", tooltip = "Snapshot",
  on_click = function() rx.camera.snapshot() end}
```

### `rx.ui.vertical(props: table): table`

Children below each other. `children` is a list of widgets. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
rx.ui.vertical{children = {rx.ui.label{text = 'one'}, rx.ui.label{text = 'two'}}}
```

### `rx.ui.window(props: table): Window`

Opens a floating window. `width` and `height` are its first size. `children` is a list of widgets. Handler: `on_close`. Also `id`, `enabled`, `visible`, `tooltip`.

Example:

```lua
local w = rx.ui.window{id = 'main', title = 'Hello', children = {rx.ui.label{text = 'Hi'}}}
```

## `rx.ui.Extension`

### `rx.ui.Extension.remove(self)`

Removes the contributed element from the GUI.

Example:

```lua
local entry = rx.ui.menu{path = "Tools/Hello", on_click = function() end}
entry:remove()
```

## `rx.ui.Window`

### `rx.ui.Window.close(self)`

Closes the window, without calling `on_close`.

Example:

```lua
w:close()
```

### `rx.ui.Window.set_children(self, id: string, children: table): boolean`

Replaces the children of a container. Only differences reach the window: widgets with the same id (or, without ids, the same position) and kind stay, and inputs keep their value unless a new one is given. `false` if the window is closed.

Example:

```lua
w:set_children('list', {rx.ui.label{text = 'first'}, rx.ui.label{text = 'second'}})
```

### `rx.ui.Window.update(self, id: string, props: table): boolean`

Changes properties and handlers of a widget. `false` if the window is closed.

Example:

```lua
w:update('label1', {text = 'Changed'})
```

### `rx.ui.Window.value(self, id: string): any`

The current value of an input widget. `nil` if the window is closed.

Example:

```lua
local value = w:value('slider')
```

## `rx.ui.layout`

### `rx.ui.layout.apply(layout: table)`

Applies a layout from `get()` / `load()`. Missing views and plugins are skipped. Its `hidden` parts replace those of the previous layout.

Example:

```lua
rx.ui.layout.apply(rx.ui.layout.load("inspection"))
```

Needs permission: `app-control`

### `rx.ui.layout.get(): table`

The current layout: panels, panel widths, plot-area split, views, script panels and the hidden stock parts (`hidden`, see `rx.ui.stock`).

Example:

```lua
local layout = rx.ui.layout.get()
print(rx.json.encode(layout))
```

### `rx.ui.layout.list(): string[]`

Names of the saved layouts.

Example:

```lua
for _, name in ipairs(rx.ui.layout.list()) do print(name) end
```

### `rx.ui.layout.load(name: string): table`

Loads a saved layout; it is returned, not applied (see `apply`).

Example:

```lua
local layout = rx.ui.layout.load("inspection")
```

### `rx.ui.layout.save(name: string): string`

Saves the current layout below the app's storage folder; returns the sanitized name.

Example:

```lua
rx.ui.layout.save("inspection")
```

Needs permission: `app-control`

## `rx.ui.stock`

### `rx.ui.stock.central(opts: {mode: 'views' | 'image' | 'script', children?: table}): Window?`

Chooses what the central area shows: `views` the stock image and analysis views, `image` only the image stream (no tabs, view headers or image toolbar; zoom, pan, tools and the pixel readout keep working), `script` the widget tree `children` with its events. For `script` it returns a `Window` handle (`update`, `set_children`, `value`); the next call replaces the tree. The views keep their settings and the stream keeps running meanwhile. The last script that sets a mode wins; when it stops, and on Ctrl+Shift+F12, the area shows the views again.

Example:

```lua
local wizard = rx.ui.stock.central{mode = 'script', children = {
  rx.ui.label{id = 'step', text = 'Step 1: connect the camera'},
  rx.ui.button{text = 'Next', on_click = function()
    rx.ui.stock.central{mode = 'image'}
  end},
}}
```

### `rx.ui.stock.hide(ids: string | string[])`

Hides stock parts while the script runs. An unknown id is an error naming it. Ctrl+Shift+F12 always brings the standard GUI back.

Example:

```lua
rx.ui.stock.hide{"header.menu", "stream_bar.snapshot", "image.toolbar.palette"}
```

### `rx.ui.stock.insert(opts: {at: 'header' | 'stream_bar' | 'status_bar' | 'image.toolbar', children: table}): Insert`

Puts script widgets (the `rx.ui` widget tree, with the same handlers as in windows) into a stock bar: `header` (menu row, after the menus), `stream_bar` (after Snapshot), `status_bar` (right part) or `image.toolbar` (end of the image view toolbar). Several inserts in one slot keep their order. They are hidden with their bar (`rx.ui.stock.hide`) and removed when the script stops. An unknown slot is an error naming it.

Example:

```lua
local bar = rx.ui.stock.insert{at = "stream_bar", children = {
  rx.ui.button{text = "Grab 10", on_click = function() print("grab") end},
  rx.ui.label{id = "count", text = "0 frames"},
}}
bar:update("count", {text = "10 frames"})
```

### `rx.ui.stock.list(): {id: string, description: string, shown: boolean}[]`

Every stock part of the main window: its id, what it is and whether it is shown now. Ids are dotted; hiding a part hides the parts below it (`header` hides `header.menu.file`).

Example:

```lua
for _, part in ipairs(rx.ui.stock.list()) do
  print(part.id, part.shown, part.description)
end
```

### `rx.ui.stock.show(ids: string | string[])`

Shows stock parts this script hid. A part another script or the applied layout hides stays hidden.

Example:

```lua
rx.ui.stock.show("header.menu")
```

## `rx.ui.stock.Insert`

### `rx.ui.stock.Insert.remove(self)`

Removes the inserted widgets from their bar.

Example:

```lua
bar:remove()
```

### `rx.ui.stock.Insert.set_children(self, id: string, children: table): boolean`

Replaces the children of a container, like `Window:set_children`. The insert's own top level has the id `stock<n>` (`n` is the handle's `id`). `false` if it is removed.

Example:

```lua
bar:set_children("stock" .. bar.id, {rx.ui.label{text = "Done"}})
```

### `rx.ui.stock.Insert.update(self, id: string, props: table): boolean`

Changes properties and handlers of an inserted widget. `false` if it is removed.

Example:

```lua
bar:update("count", {text = "10 frames"})
```

### `rx.ui.stock.Insert.value(self, id: string): any`

The current value of an inserted input widget. `nil` if it is removed.

Example:

```lua
local level = bar:value("level")
```

## `rx.view`

### `rx.view.close(id: integer)`

Close an analysis view.

Example:

```lua
rx.view.close(view)
```

### `rx.view.export(id: integer, path: string, format: string)`

Export a line plot as `csv` or `json` to `path`. Needs the `fs-write` permission for the file.

Example:

```lua
rx.view.export(view, "/data/plot.csv", "csv")
```

Needs permission: `fs-write`

### `rx.view.list(): {{id: integer, kind: string, title: string, shapes: table}}`

All open analysis views.

Example:

```lua
for _, view in ipairs(rx.view.list()) do print(view.id, view.kind) end
```

### `rx.view.open(kind: string [, settings: table]): integer`

Open `lineplot`, `statistics` or `3d`; returns the view id. `settings.shape` is a shape id from `rx.image`; the other keys are the same as `rx.view.set`.

Example:

```lua
local view = rx.view.open("lineplot", {auto_update = false})
```

### `rx.view.reset_aoi()`

Reset the camera AOI to the full sensor. Needs `camera-write`.

Example:

```lua
rx.view.reset_aoi()
```

Needs permission: `camera-write`

### `rx.view.set(id: integer, settings: table)`

Change some settings of a view; the keys not given keep their value.

Example:

```lua
rx.view.set(view, {auto_update = true})
```

### `rx.view.set_aoi(shape: integer)`

Set the camera AOI to the bounds of a script shape. Needs `camera-write`.

Example:

```lua
rx.view.set_aoi(area)
```

Needs permission: `camera-write`

### `rx.view.settings(id: integer): table`

The settings of a view (auto update, mode, ranges, 3D mode, …).

Example:

```lua
local settings = rx.view.settings(view)
```

### `rx.view.wizard(kind: string)`

Open the `image` or `3d` wizard.

Example:

```lua
rx.view.wizard("image")
```

## `Frame` userdata methods

Methods of the value returned by `rx.frame.current()` and `rx.frame.wait()`, called with `:` (for example `frame:stats(1)`). Part indices are 1-based; pixel coordinates are 0-based.

### `frame:id(): integer`

Number of the frame in the camera's stream.

Example:

```lua
local id = frame:id()
```

### `frame:timestamp(): integer`

Capture timestamp in nanoseconds.

Example:

```lua
local ns = frame:timestamp()
```

### `frame:parts(): table[]`

Every part with `index` (1-based), `purpose`, `region_id`, `region`, `width`, `height`, `pixel_format`, `offset` and `stride`.

Example:

```lua
for _, part in ipairs(frame:parts()) do print(part.index, part.width, part.height) end
```

### `frame:get(part: integer, x: integer, y: integer): integer|nil`

Raw value of the pixel at the 0-based `x`, `y` in part `part` (1-based); nil outside the part.

Example:

```lua
local value = frame:get(1, 100, 20)
```

### `frame:get_normed(part: integer, x: integer, y: integer): number|nil`

Value of the pixel at `x`, `y` after the part's PixelNorming, in its physical unit (often sub-pixels).

Example:

```lua
local z = frame:get_normed(1, 100, 20)
```

### `frame:row(part: integer, y: integer): integer[]`

The raw values of one 0-based row of a part.

Example:

```lua
local row = frame:row(1, 20)
```

### `frame:column(part: integer, x: integer): integer[]`

The raw values of one 0-based column of a part.

Example:

```lua
local column = frame:column(1, 100)
```

### `frame:to_table(part: integer): integer[][]`

All values of a part as rows of raw numbers. Large parts may exceed the table limit.

Example:

```lua
local pixels = frame:to_table(1)
```

### `frame:stats(part: integer [, rect: table]): table`

Statistics of a part or of `rect = {x0, y0, x1, y1}` (0-based, inclusive): `count`, `min`, `max`, `mean`, `std` and `range`.

Example:

```lua
local stats = frame:stats(1, {x0 = 0, y0 = 0, x1 = 99, y1 = 99})
```

### `frame:profile(part: integer, x0: integer, y0: integer, x1: integer, y1: integer): table[]`

Samples a line through the part. Every point has `x`, `z` (normed), `raw`, `px` and `py`.

Example:

```lua
local points = frame:profile(1, 0, 20, 999, 20)
```

### `frame:linefit(values: number[]): table|nil`

Robust line fit of a list of numbers. Returns `slope`, `intercept`, `residual_std`, `iterations`, `outlier_percent` and `inliers`; nil if there are too few points.

Example:

```lua
local fit = frame:linefit({1, 2.1, 3.2, 4.1})
```

### `frame:detrend(values: number[]): number[]`

Removes the robust line from a list of numbers and returns the residuals around the fitted line's mean.

Example:

```lua
local residuals = frame:detrend({1, 2.1, 3.2, 4.1})
```

### `frame:histogram(part: integer, bins: integer [, rect: table]): table`

Histogram of a part or rectangle: `counts`, `lo`, `hi`, `min`, `max` and `total`.

Example:

```lua
local histogram = frame:histogram(1, 256)
```

### `frame:threshold_count(part: integer, lo: integer, hi: integer [, rect: table]): integer`

Number of pixels whose raw value is between `lo` and `hi` (inclusive).

Example:

```lua
local bright = frame:threshold_count(1, 1000, 65535)
```

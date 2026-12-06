-- Kiosk (example): a setup wizard, then a full-screen image stream with a live overlay.
--
-- 1. The wizard replaces the central area (rx.ui.stock.central{mode = 'script'}) while the menu
--    row, stream bar, status bar and side panels are hidden (rx.ui.stock.hide).
-- 2. "Start" writes the exposure, sets the palette, starts the live image, switches the central
--    area to the image stream only and the window to full screen.
-- 3. A crosshair, a circle and a label with the mean of the centre area follow every frame.
--
-- Everything comes back when the script stops. Ctrl+Shift+F12 restores the standard GUI at any
-- time (the script keeps running; stop it in Settings > Plugins).
--
-- Try it with the fake camera (`auto` skips the wizard and keeps the camera's exposure):
--   racs-explorer --fake --allow-unsigned --script docs/scripting/examples/kiosk.lua
--   racs-explorer --fake --allow-unsigned --script docs/scripting/examples/kiosk.lua \
--     --screenshot /tmp/kiosk.png -- auto
-- Writing the exposure asks for the camera-write permission.

local auto = rx.args[1] == "auto"

if not rx.camera.is_open() then
  print("kiosk: open a camera first")
  return
end

-- Exposure range of the camera in milliseconds, clamped to something a slider can handle.
local info = rx.camera.info("ExposureTime")
local min_ms = math.max(info.min / 1000, 0.01)
local max_ms = math.min(info.max / 1000, 200)
local exposure_ms = math.min(math.max(rx.camera.get("ExposureTime") / 1000, min_ms), max_ms)

local palettes = rx.image.palettes()
local palette = palettes[1]
for _, name in ipairs(palettes) do
  if name == "thermal" then
    palette = name
  end
end

-- Only the central area stays.
rx.ui.stock.hide{"header", "stream_bar", "status_bar", "cameras", "features", "details", "chat"}

local overlays = {}

-- Crosshair, circle and a label in image pixel coordinates; the label shows the mean of the box.
local function show_overlay()
  local frame = rx.frame.current()
  local part = frame and frame:parts()[1]
  if part == nil or part.width == 0 then
    return false
  end
  local cx, cy = part.width / 2, part.height / 2
  local r = math.min(part.width, part.height) / 6
  local box = {
    x0 = math.floor(cx - r), y0 = math.floor(cy - r),
    x1 = math.floor(cx + r), y1 = math.floor(cy + r),
  }
  rx.image.overlay{kind = "line", x0 = cx - 2 * r, y0 = cy, x1 = cx + 2 * r, y1 = cy, color = "#40ff80"}
  rx.image.overlay{kind = "line", x0 = cx, y0 = cy - 2 * r, x1 = cx, y1 = cy + 2 * r, color = "#40ff80"}
  rx.image.overlay{kind = "circle", x = cx, y = cy, r = r, color = "#40ff80", width = 2}
  overlays.label = rx.image.overlay{kind = "text", x = box.x0, y = box.y1 + 6, text = "",
    size = 18, color = "#ffffff", fill = "#000000b0"}
  overlays.box = box
  overlays.part = part.index
  return true
end

local function on_frame()
  if overlays.label == nil and not show_overlay() then
    return
  end
  local stats = rx.frame.current():stats(overlays.part, overlays.box)
  local camera = rx.camera.stats()
  overlays.label:set{text = string.format("mean %.1f   %.1f fps", stats.mean, camera.frame_rate or 0)}
end

local function start_stream(keep_settings)
  if not keep_settings then
    rx.camera.set("ExposureTime", exposure_ms * 1000) -- asks for camera-write
  end
  rx.image.set_palette(palette)
  if not rx.camera.is_live() then
    rx.camera.start()
  end
  rx.ui.stock.central{mode = "image"} -- closes the wizard's tree
  rx.app.fullscreen(true)
  -- The hook keeps the script (and with it the kiosk) running.
  rx.on("frame_shown", on_frame)
end

if auto then
  start_stream(true)
  return
end

local wizard
local function step_two()
  wizard:set_children("steps", {
    rx.ui.label{text = "Kiosk setup — step 2 of 2"},
    rx.ui.separator{},
    rx.ui.label{text = "Choose the palette of the image stream."},
    rx.ui.combo{id = "palette", value = palette, options = palettes,
      on_change = function(v) palette = v end},
    rx.ui.label{text = string.format("Exposure: %.2f ms", exposure_ms)},
    rx.ui.separator{},
    rx.ui.label{text = "The kiosk hides all controls. Ctrl+Shift+F12 brings them back."},
    rx.ui.button{text = "Start", on_click = function() start_stream(false) end},
  })
end

wizard = rx.ui.stock.central{mode = "script", children = {
  rx.ui.vertical{id = "steps", children = {
    rx.ui.label{text = "Kiosk setup — step 1 of 2"},
    rx.ui.separator{},
    rx.ui.label{text = "Choose the exposure time in milliseconds."},
    rx.ui.slider{id = "exposure", value = exposure_ms, min = min_ms, max = max_ms,
      on_change = function(v) exposure_ms = v end},
    rx.ui.button{text = "Next", on_click = step_two},
  }},
}}

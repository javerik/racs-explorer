-- Snapshot statistics (example plugin).
--
-- Grabs one frame, computes the statistics of its first part in Rust and displays them in a
-- window. `rx.camera.snapshot()` needs the `camera-write` capability declared in manifest.toml.

local ID = "dev.javerik.racs.snapshot-stats"

local function fmt(value)
  return string.format("%.3f", value or 0)
end

local rows
-- snapshot() returns true once the frame arrived; rx.frame.current() is then that frame.
local frame = rx.camera.snapshot{timeout_ms = 5000} and rx.frame.current() or nil
if frame == nil then
  rows = { rx.ui.label{ text = "No frame received." } }
else
  -- Parts are numbered from 1; part 1 is the first (usually the only) part.
  local stats = frame:stats(1)
  rows = {
    rx.ui.label{ text = string.format("valid pixels: %d", stats.count or 0) },
    rx.ui.label{ text = "min: " .. fmt(stats.min) },
    rx.ui.label{ text = "max: " .. fmt(stats.max) },
    rx.ui.label{ text = "mean: " .. fmt(stats.mean) },
    rx.ui.label{ text = "std: " .. fmt(stats.std) },
    rx.ui.label{ text = "range: " .. fmt(stats.range) },
  }
end

local window
rows[#rows + 1] = rx.ui.button{
  text = "Close",
  on_click = function()
    window:close()
  end,
}
window = rx.ui.window{ id = ID, title = "Snapshot statistics", children = rows }

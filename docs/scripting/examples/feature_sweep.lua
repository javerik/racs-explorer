-- Feature sweep (example).
--
-- Writes one feature through a list of values and prints the statistics of a snapshot after each
-- step, so the effect of the setting is visible. Change FEATURE and VALUES for your camera.

local FEATURE = "Gain"
local VALUES = {0, 4, 8, 12}

if not rx.camera.is_open() then
  print("feature_sweep: open a camera first")
  return
end

for _, value in ipairs(VALUES) do
  rx.camera.set(FEATURE, value)
  if rx.camera.snapshot{timeout_ms = 5000} then
    local frame = assert(rx.frame.current())
    local stats = frame:stats(1)
    print(string.format("%s=%s mean=%.2f std=%.2f", FEATURE, tostring(value), stats.mean, stats.std))
  else
    print(string.format("%s=%s: no image", FEATURE, tostring(value)))
  end
end

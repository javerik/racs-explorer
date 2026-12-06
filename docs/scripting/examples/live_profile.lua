-- Live profile export (example).
--
-- While frames arrive, samples the middle row of the first part and exports each profile as CSV
-- into the script's data folder. Stops after three frames.
--
-- The script keeps running because rx.on holds it alive; rx.off releases it when it is done.

local frames = 0
local parts = 0
local subscription

subscription = rx.on("frame_shown", function()
  local frame = rx.frame.current()
  if frame == nil then
    return
  end
  local part = frame:parts()[1]
  if part == nil or part.width == 0 or part.height == 0 then
    return
  end

  local row = math.floor((part.height - 1) / 2)
  local samples = frame:profile(part.index, 0, row, part.width - 1, row)
  local points = {}
  for i, point in ipairs(samples) do
    points[i] = {point.x, point.z}
  end

  frames = frames + 1
  local path = string.format("%s/profile-%d.csv", rx.io.data_dir(), frames)
  rx.io.save_profile({name = "row " .. row, points = points}, path, "csv")
  print(path)

  if frames >= 3 then
    rx.off(subscription)
  end
end)

parts = #(rx.frame.current() and rx.frame.current():parts() or {})
print("live_profile: waiting for 3 frames, parts in the current image:", parts)

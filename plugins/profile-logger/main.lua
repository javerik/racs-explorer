-- Profile logger (example plugin).
--
-- Every time a frame is shown, samples a profile along the middle row of its first part and
-- appends one CSV line to `<data_dir>/profile.csv`.
--
-- Columns: frame id, row, then the z value of every profile point.
-- `rx.io.data_dir()` is the plugin's own writable folder; it needs no capability.

local csv_path = rx.io.data_dir() .. "/profile.csv"

rx.on("frame_shown", function()
  local frame = rx.frame.current()
  if frame == nil then
    return
  end

  -- Parts are numbered from 1; pixel coordinates from 0.
  local part = frame:parts()[1]
  if part == nil or part.width == 0 or part.height == 0 then
    return
  end

  local row = math.floor((part.height - 1) / 2)
  local profile = frame:profile(part.index, 0, row, part.width - 1, row)

  -- A profile point is {x, z, raw, px, py}.
  local values = {}
  for i, point in ipairs(profile) do
    values[i] = tostring(point.z)
  end

  local line = string.format("%d,%d,%s", frame:id(), row, table.concat(values, ","))
  rx.io.append_text(csv_path, line .. "\n")
end)

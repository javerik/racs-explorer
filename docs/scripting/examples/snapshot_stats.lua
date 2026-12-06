-- Snapshot statistics (example).
--
-- Grabs one image and prints the statistics of every part. Parts are numbered from 1.
-- snapshot() returns false when no image arrived, so always check it before reading the frame.

if not rx.camera.is_open() then
  print("snapshot_stats: open a camera first")
  return
end

if not rx.camera.snapshot{timeout_ms = 5000} then
  print("snapshot_stats: no image within 5 s")
  return
end

local frame = assert(rx.frame.current(), "no shown frame")
print(string.format("frame %d at %d ns", frame:id(), frame:timestamp()))

for _, part in ipairs(frame:parts()) do
  local stats = frame:stats(part.index)
  print(string.format(
    "part %d (%s): %dx%d count=%d min=%.0f max=%.0f mean=%.2f std=%.2f",
    part.index, part.purpose, part.width, part.height,
    stats.count, stats.min, stats.max, stats.mean, stats.std))
end

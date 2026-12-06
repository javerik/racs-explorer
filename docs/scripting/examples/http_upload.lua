-- HTTP upload of statistics (example).
--
-- Takes a snapshot, turns its first-part statistics into JSON and POSTs them to an HTTP endpoint.
-- The URL is the first script argument (rx.args[1]); the default only accepts loopback HTTP.
--
-- Needs the net-http capability for the host, camera-write for the snapshot and fs-read only if you
-- also pass a file. All are declared/approved at run time (see the scripting guide).

local url = rx.args[1] or "http://127.0.0.1:8080/stats"

if not rx.camera.is_open() then
  print("http_upload: open a camera first")
  return
end
if not rx.camera.snapshot{timeout_ms = 5000} then
  print("http_upload: no image within 5 s")
  return
end

local frame = assert(rx.frame.current())
local part = frame:parts()[1]
local stats = frame:stats(part.index)

local body = rx.json.encode({
  frame = frame:id(),
  timestamp = frame:timestamp(),
  part = part.index,
  purpose = part.purpose,
  count = stats.count,
  min = stats.min,
  max = stats.max,
  mean = stats.mean,
  std = stats.std,
}, {pretty = false})

local response = rx.http.post(url, body, {
  headers = {["content-type"] = "application/json"},
  timeout_ms = 10000,
})

print(string.format("POST %s -> %d", url, response.status))
print(response.body)

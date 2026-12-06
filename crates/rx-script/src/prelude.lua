-- Runs before every script. Rust functions called by rust-lua cannot use the Lua state, so a binding
-- yields to the Rust driver (ScriptCtx::call_function), which owns the state, and is resumed with
-- the result. The scripts' own coroutines pass such yields on to the driver.

-- rearm(): after stop(), interrupts again, so that a protected call cannot swallow the interrupt.
local rearm = ...

local create, resume, yield = coroutine.create, coroutine.resume, coroutine.yield
local status, close = coroutine.status, coroutine.close
local raw_pcall, raw_xpcall = pcall, xpcall
local error, rawequal, select, tostring = error, rawequal, select, tostring
local traceback = debug.traceback

local CALL = {} -- marks the yield of a binding

-- No file access and no way around the prelude's locals.
dofile, loadfile = nil, nil
debug = { traceback = traceback }

local function checked(...)
  rearm()
  return ...
end

function pcall(...)
  return checked(raw_pcall(...))
end

function xpcall(f, handler, ...)
  local function checked_handler(...)
    rearm()
    return handler(...)
  end
  return checked(raw_xpcall(f, checked_handler, ...))
end

local function forward(co, ...)
  local ok, tag = ...
  if ok and rawequal(tag, CALL) then
    return forward(co, resume(co, yield(select(2, ...))))
  end
  return checked(...)
end

function coroutine.resume(co, ...)
  return forward(co, resume(co, ...))
end

function coroutine.close(...)
  return checked(close(...))
end

local function unwrap(co, ok, ...)
  if ok then
    return ...
  end
  if status(co) == "dead" then
    close(co)
  end
  error((...), 0)
end

function coroutine.wrap(f)
  local co = create(f)
  return function(...)
    return unwrap(co, forward(co, resume(co, ...)))
  end
end

local function finish(ok, ...)
  if ok then
    return ...
  end
  error((...), 2) -- the tail call below makes level 2 the script's line
end

local function bind(id)
  return function(...)
    return finish(yield(CALL, id, ...))
  end
end

local function report(co, ...)
  local ok, value = ...
  if not ok then
    return "error", tostring(value), traceback(co)
  elseif status(co) == "dead" then
    return "done", select(2, ...)
  elseif rawequal(value, CALL) then
    return "call", select(3, ...)
  end
  return "yield"
end

local function start(f)
  local co = create(f)
  return function(...)
    return report(co, resume(co, ...))
  end
end

return bind, start

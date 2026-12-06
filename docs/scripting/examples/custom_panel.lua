-- Custom panel with buttons (example).
--
-- A docked panel with a counter and two buttons. The handlers run on the script thread and may call
-- any rx.* function; they should return quickly so that events and requests are not delayed.

local count = 0
local panel

local function show_count()
  panel:update("count", {text = "Count: " .. count})
end

panel = rx.ui.panel{
  id = "counter",
  title = "Counter",
  side = "right",
  width = 260,
  children = {
    rx.ui.label{id = "count", text = "Count: 0"},
    rx.ui.horizontal{children = {
      rx.ui.button{id = "increment", text = "+1", on_click = function()
        count = count + 1
        show_count()
      end},
      rx.ui.button{id = "reset", text = "Reset", on_click = function()
        count = 0
        show_count()
      end},
      rx.ui.button{id = "close", text = "Close", on_click = function()
        panel:close()
      end},
    }},
  },
}

-- Every widget of rx.ui in one panel, and a small window that reacts to it.
local ui = rx.ui

-- A PNG file as hex digits; scripts with file access can read one instead.
local png = ([[
  89504e470d0a1a0a0000000d494844520000001000000010080200000090916836000000464944415478da6364605820
  c8c0403c62641024558312a91a8c49d5e042aa86505235a491aaa19c540d1da46a9849aa8655a46ad84daa8633a46ab8
  4baa8677a46af84f9a06003b3721f9a4d2c0770000000049454e44ae426082
]]):gsub("%s", ""):gsub("%x%x", function(hex) return string.char(tonumber(hex, 16)) end)

local sine = {}
for i = 1, 100 do
  sine[i] = math.sin(i / 10)
end

local status = ui.window{
  id = "status", title = "Status", width = 320, height = 120,
  children = {
    ui.label{id = "last", text = "Nothing happened yet"},
    ui.progress{id = "level", value = 0.4, text = "Level"},
  },
}

local function show(text)
  status:update("last", {text = text})
end

local demo
demo = ui.panel{
  id = "demo", title = "Widgets", side = "right", width = 360,
  on_close = function() status:close() end,
  children = {
    ui.label{text = "Text with a tooltip", tooltip = "This is the tooltip"},
    ui.horizontal{children = {
      ui.button{text = "Count", id = "count", on_click = function()
        local n = demo:value("number") + 1
        demo:update("number", {value = n})
        show("Counted to " .. n)
      end},
      ui.button{text = "Disabled", enabled = false},
      ui.checkbox{id = "more", text = "More", value = true, on_change = function(on)
        demo:update("extra", {visible = on})
      end},
    }},
    ui.separator{},
    ui.grid{columns = 2, children = {
      ui.label{text = "Level"},
      ui.slider{id = "slider", value = 0.4, on_change = function(v)
        status:update("level", {value = v})
      end},
      ui.label{text = "Integer"},
      ui.slider{value = 30, min = 0, max = 255, integer = true},
      ui.label{text = "Number"},
      ui.drag_value{id = "number", value = 1, min = 0, max = 1000, integer = true},
      ui.label{text = "Name"},
      ui.text_edit{hint = "Enter submits", on_submit = function(text) show("Hello " .. text) end},
      ui.label{text = "Palette"},
      ui.combo{value = "Gray", options = {"Gray", "Rainbow", "Heat"}, on_change = show},
    }},
    ui.radio{value = "Range", options = {"Range", "Intensity"}, on_change = show},
    ui.group{id = "extra", title = "Group", children = {
      ui.tabs{options = {"Plot", "Table", "Image"}, value = "Plot", children = {
        ui.plot{height = 120, series = {{name = "sine", y = sine}, {name = "line", x = {1, 100}, y = {-1, 1}}}},
        ui.table{columns = {"Name", "Value"}, rows = {{"Width", 2048}, {"Height", 1088}}, height = 80},
        ui.image{png = png, width = 96, height = 96},
      }},
    }},
    ui.collapsing{title = "Notes", open = true, children = {
      ui.vertical{children = {ui.text_edit{value = "Several\nlines", multiline = true}}},
    }},
    ui.scroll{height = 50, children = {
      ui.label{text = "Scroll 1"}, ui.label{text = "Scroll 2"},
      ui.label{text = "Scroll 3"}, ui.label{text = "Scroll 4"},
    }},
  },
}

-- Extends the existing GUI (#20): menu, toolbar, context menus, a feature-panel section
-- and a Details tab. Run with:
--   cargo run -p racs-explorer -- --fake --script docs/scripting/examples/ui_ext_demo.lua

local clicked = rx.ui.menu{
  path = "Tools/Script demo",
  shortcut = "Ctrl+Shift+L",
  on_click = function()
    print("script demo menu clicked")
  end,
}

rx.ui.toolbar_button{
  icon = "★",
  tooltip = "Script demo button",
  on_click = function()
    print("script demo toolbar clicked")
  end,
}

for _, target in ipairs({ "image", "view", "feature" }) do
  rx.ui.context_menu{
    target = target,
    label = "Script demo: " .. target,
    on_click = function(ctx)
      local what = ctx.feature or ctx.view or (ctx.x .. "," .. ctx.y .. " part " .. ctx.part)
      print("script demo " .. target .. ": " .. tostring(what))
    end,
  }
end

rx.ui.feature_panel_section{
  title = "Script demo",
  children = {
    rx.ui.label{ text = "This section comes from ui_ext_demo.lua" },
    rx.ui.button{
      text = "Say hello",
      on_click = function() print("hello from the feature panel") end,
    },
  },
}

rx.ui.details_tab{
  title = "Demo",
  children = {
    rx.ui.label{ text = "Details tab contributed by a script." },
  },
}

-- Show the Details drawer with the script tab in the screenshot / when run.
local layout = rx.ui.layout.get()
layout.details = "info"
rx.ui.layout.apply(layout)

print("ui_ext_demo ready")

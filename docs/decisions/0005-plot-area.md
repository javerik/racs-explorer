# ADR 0005 — Fixed image, one shared plot area instead of free docking

Status: accepted (2026-12-03, design approved by the user)

With `egui_dock` every panel could cover every other one: a new line plot opened as a tab in the last focused panel,
often on top of the live image. Now the image has its own place, Cameras / Features / Details are side panels, and all
analysis views share one area below or beside the image: side by side while each keeps a readable size, then as tabs.
Tabs can be dragged to rearrange them, or dropped anywhere else to get their own window inside the app.

`egui_dock` is replaced by `rx_data::plot_area` (pure layout and drop logic) and `app/src/workspace.rs` (drawing and
mouse): it could not show a single described drop target or give the space back to the image when no view is docked.
This supersedes the docking part of ADR 0001.

# ADR 0001 — GUI stack is eframe/egui + wgpu

Status: accepted (2026-12-02, confirmed by the user)

egui_dock gives dockable panels; egui_plot covers the profile plots; custom wgpu callbacks render the 16-bit image with a GPU LUT and the 3D surface. Rejected: iced (weak docking), Slint (DSL, not pure Rust code).

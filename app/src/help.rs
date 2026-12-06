//! Help menu: Network Interfaces, About, the README and the scripting guide.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpDialog {
    Network,
    About,
}

/// Plain-text report of the interfaces used for discovery and the open device.
pub fn network_report(device: Option<&rx_camera::worker::Session>) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "racs-explorer {} — transport: aravis-port v0.3.0 (GigE Vision, pure Rust)\n\n",
        env!("CARGO_PKG_VERSION")
    ));
    match rx_camera::nic::list_nics(true) {
        Ok(nics) if !nics.is_empty() => {
            out.push_str("Network interfaces:\n");
            for n in nics {
                out.push_str(&format!(
                    "  {:<16} {:<15} mask {:<15} broadcast {}\n",
                    n.name,
                    n.ip.to_string(),
                    n.netmask.to_string(),
                    n.broadcast.map_or("-".into(), |b| b.to_string())
                ));
            }
        }
        Ok(_) => out.push_str("No IPv4 network interfaces found.\n"),
        Err(e) => out.push_str(&format!("Listing network interfaces failed: {e}\n")),
    }
    if let Some(s) = device {
        let i = &s.info;
        out.push_str(&format!(
            "\nOpen device:\n  {} {}\n  serial {}  version {}\n  MAC {}  IP {}\n  id {}\n  legacy register access: {}\n",
            i.vendor, i.model, i.serial, i.version, i.mac, i.ip, i.key, s.legacy_register_access
        ));
    }
    out
}

/// GitHub copy of the documents, used when there is no local one.
const DOCUMENTS_URL: &str = "https://github.com/javerik/racs-explorer/blob/main/";

/// A document of the repository: on disk (development builds, next to the executable) or its
/// GitHub URL.
pub fn document(rel: &str) -> String {
    let next_to_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(rel)));
    let candidates = [
        Some(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../")
                .join(rel),
        ),
        next_to_exe,
        Some(PathBuf::from(rel)),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .map_or_else(
            || format!("{DOCUMENTS_URL}{rel}"),
            |path| format!("file://{}", path.display()),
        )
}

/// The app icon for the About dialog, decoded once and kept in egui's memory.
fn logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique("about_logo");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let image = crate::wizard::diagrams::decode_png(include_bytes!(
        "../../assets/logo/racs-explorer-icon-128.png"
    ))?;
    let t = ctx.load_texture("about_logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

/// Shows the open help dialog; returns false when it was closed.
pub fn show(
    ctx: &egui::Context,
    which: HelpDialog,
    session: Option<&rx_camera::worker::Session>,
) -> bool {
    let mut open = true;
    match which {
        HelpDialog::Network => {
            egui::Window::new("Network Interfaces")
                .open(&mut open)
                .default_width(560.0)
                .show(ctx, |ui| {
                    let report = network_report(session);
                    ui.label(
                        "Cameras are reached over GigE Vision on these IPv4 interfaces \
                         (discovery broadcasts on each one).",
                    );
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            ui.monospace(&report);
                        });
                    ui.separator();
                    if ui.button("Copy Details").clicked() {
                        ui.ctx().copy_text(report);
                    }
                });
        }
        HelpDialog::About => {
            egui::Window::new("About racs-explorer")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(icon) = logo(ui.ctx()) {
                            ui.add(
                                egui::Image::new(&icon).fit_to_exact_size(egui::vec2(64.0, 64.0)),
                            );
                        }
                        ui.vertical(|ui| {
                            ui.heading(format!("racs-explorer {}", env!("CARGO_PKG_VERSION")));
                            ui.label(env!("CARGO_PKG_DESCRIPTION"));
                        });
                    });
                    ui.add_space(6.0);
                    ui.label("Camera access: aravis-port v0.3.0 (GigE Vision).");
                    ui.label("GUI: egui / eframe with wgpu.");
                    ui.label(format!("License: {}", env!("CARGO_PKG_LICENSE")));
                });
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_about_logo_decodes_once() {
        let ctx = egui::Context::default();
        let first = logo(&ctx).expect("embedded logo decodes");
        assert_eq!(first.resolution(), [128, 128]);
        assert_eq!(logo(&ctx).expect("cached").id(), first.id());
    }

    #[test]
    fn the_linked_documents_exist() {
        for rel in ["README.md", "docs/scripting/guide.md"] {
            assert!(document(rel).starts_with("file://"), "{rel}");
        }
        assert!(document("no.md").starts_with("https://"));
    }
}

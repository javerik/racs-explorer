//! Questions to the user while a plugin is installed.

use std::path::Path;

use super::permissions::InstallGrants;
use super::plugins::{Install, Untrusted};
use crate::app::ExplorerApp;

enum Dialog {
    Trust(Box<Untrusted>),
    /// Plugin name and what it may do.
    Permissions(String, InstallGrants),
}

#[derive(Default)]
pub struct State {
    open: Option<Dialog>,
}

impl ExplorerApp {
    pub(crate) fn install_plugin(&mut self, path: &Path) {
        let allow_unsigned = self.state.prefs.scripting_allow_unsigned;
        let host = &mut self.scripting;
        let outcome = match host.plugins.registry() {
            Ok(registry) => registry.install(path, allow_unsigned, &host.permissions.grants),
            Err(e) => Install::Invalid(e),
        };
        self.install_outcome(outcome);
    }

    pub(crate) fn install_outcome(&mut self, outcome: Install) {
        match outcome {
            Install::Installed(plugin) => {
                let manifest = plugin.manifest;
                // An older version may be running.
                self.stop_plugin(&manifest.id);
                self.plugin_installed(&manifest);
                if !manifest.capabilities.is_empty() {
                    let grants = InstallGrants::new(&manifest);
                    self.scripting.plugin_dialogs.open =
                        Some(Dialog::Permissions(manifest.name, grants));
                }
            }
            Install::NeedsTrust(untrusted) => {
                self.scripting.plugin_dialogs.open = Some(Dialog::Trust(untrusted));
            }
            Install::Unsigned => self.fail(
                "The plugin is not signed.\nUnsigned scripts can be allowed in Settings → Trusted keys."
                    .into(),
            ),
            Install::Invalid(e) => self.fail(format!("The plugin was not installed:\n{e}")),
        }
    }
}

/// Once per frame: shows the open question.
pub fn show(app: &mut ExplorerApp, ctx: &egui::Context) {
    let Some(dialog) = &mut app.scripting.plugin_dialogs.open else {
        return;
    };
    let mut answer = None;
    egui::Modal::new(egui::Id::unique("plugin_install")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        let buttons: &[(&str, bool)] = match dialog {
            Dialog::Trust(untrusted) => {
                let plugin = untrusted.manifest();
                ui.heading("Unknown Plugin Author");
                ui.label(format!(
                    "“{}” is signed with a key you have not trusted yet. It says it is from {}.",
                    plugin.name, plugin.author
                ));
                ui.label("Trust the key only if its fingerprint is the one the author published.");
                ui.add_space(4.0);
                egui::Grid::new("plugin_key").num_columns(2).show(ui, |ui| {
                    for (label, text) in [
                        ("Key", &untrusted.key_id),
                        ("Fingerprint", &untrusted.fingerprint),
                    ] {
                        ui.weak(label);
                        ui.add(egui::Label::new(egui::RichText::new(text).monospace()).wrap());
                        ui.end_row();
                    }
                });
                &[("Trust and Install", true), ("Cancel", false)]
            }
            Dialog::Permissions(name, grants) => {
                ui.heading(name.as_str());
                grants.ui(ui);
                ui.weak("You are asked about the rest when the plugin needs it.");
                &[("OK", true)]
            }
        };
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (text, value) in buttons {
                if ui.button(*text).clicked() {
                    answer = Some(*value);
                }
            }
        });
    });
    let Some(yes) = answer else { return };
    let host = &mut app.scripting;
    match host.plugin_dialogs.open.take() {
        Some(Dialog::Trust(untrusted)) if yes => {
            let outcome = match host.plugins.registry() {
                Ok(registry) => registry.trust_and_install(*untrusted, &host.permissions.grants),
                Err(e) => Install::Invalid(e),
            };
            app.install_outcome(outcome);
        }
        Some(Dialog::Permissions(_, grants)) => grants.apply(&host.permissions.grants),
        _ => {}
    }
}

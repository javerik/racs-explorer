//! Plugins and trusted keys in the settings (#23). Drawing only returns an [`Action`]; [`run`] carries it out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use egui::{Align, Color32, ColorImage, Layout, RichText, TextureHandle, Ui};
use rx_plugin::{
    covers, fingerprint, parse_public_key, Decision, GrantStore, KeySource, Package, TrustedKey,
    Verification,
};
use rx_script::Capability;

use super::console;
use super::plugins::{Plugin, PluginRegistry, RunState};
use crate::app::ExplorerApp;
use crate::settings::widgets::{self, tall};
use crate::settings::Page;
use crate::{icons, theme};

const ICON_SIZE: f32 = 28.0;
/// Larger icons are not shown.
const MAX_ICON_PIXELS: u32 = 512;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Install(PathBuf),
    /// Like `Install`, but only for a package of this plugin.
    Update(String, PathBuf),
    Remove(String),
    Enable(String, bool),
    Autostart(String, bool),
    Start(String),
    Stop(String),
    /// Forget what the user decided, so the plugin has to ask.
    Revoke(String, Capability),
    OpenFolder(PathBuf),
    AllowUnsigned(bool),
    AddKey(PathBuf),
    RemoveKey(String),
    EnableKey(String, bool),
    /// Saves the public key, for other computers to trust.
    ExportKey(String),
}

impl Action {
    /// What to ask the user before, and the label of the button that confirms it.
    fn question(&self) -> Option<(String, &'static str)> {
        match self {
            Self::Remove(id) => Some((
                format!(
                    "Remove the plugin {id}?\nIts permissions are forgotten. Files it saved in its \
                     data folder stay."
                ),
                "Remove",
            )),
            Self::RemoveKey(id) => Some((
                format!("Remove the key {id}?\nPlugins signed with it will not run anymore."),
                "Remove",
            )),
            Self::EnableKey(id, false) => Some((
                format!(
                    "Disable the key {id}?\nPlugins signed with it, like those that come with \
                     racs-explorer, will not run anymore."
                ),
                "Disable",
            )),
            _ => None,
        }
    }
}

/// Carries out an action the user chose (and confirmed).
pub fn run(app: &mut ExplorerApp, action: Action) -> Result<(), String> {
    match action {
        // Shows its own errors.
        Action::Install(path) => app.install_plugin(&path),
        Action::Update(id, path) => {
            let package = Package::load(&path).map_err(|e| e.to_string())?;
            let found = &package.manifest().id;
            if *found != id {
                return Err(format!("This is another plugin: {found}"));
            }
            app.install_plugin(&path);
        }
        Action::Remove(id) => app.remove_plugin(&id)?,
        Action::Enable(id, on) => app.scripting.plugins.registry()?.set_enabled(&id, on)?,
        Action::Autostart(id, on) => app.scripting.plugins.registry()?.set_autostart(&id, on)?,
        Action::Start(id) => app.start_plugin(&id)?,
        Action::Stop(id) => app.stop_plugin(&id),
        Action::Revoke(id, capability) => {
            let grants = &app.scripting.permissions.grants;
            grants.store().revoke(&id, &capability);
            grants.save();
        }
        Action::OpenFolder(path) => open_folder(&path)?,
        Action::AllowUnsigned(allow) => app.set_allow_unsigned(allow),
        Action::AddKey(path) => app.scripting.plugins.registry()?.add_key(&path)?,
        Action::RemoveKey(id) => {
            app.scripting.plugins.registry()?.remove_key(&id)?;
            app.stop_untrusted_plugins();
        }
        Action::EnableKey(id, on) => {
            app.scripting.plugins.registry()?.set_key_enabled(&id, on)?;
            app.stop_untrusted_plugins();
        }
        Action::ExportKey(id) => {
            let registry = app.scripting.plugins.registry()?;
            let key = registry.keys().iter().find(|key| key.id == id);
            let key = key.ok_or_else(|| format!("no key {id}"))?.clone();
            let folder = &mut app.state.prefs.folders.script;
            if let Some(path) = crate::file_ops::pick_save_key(folder, &key.name) {
                *folder = crate::file_ops::dir_of(&path);
                std::fs::write(&path, &key.public_key)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn open_folder(path: &Path) -> Result<(), String> {
    let program = match std::env::consts::OS {
        "windows" => "explorer",
        "macos" => "open",
        _ => "xdg-open",
    };
    let child = Command::new(program).arg(path).spawn();
    let mut child = child.map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A permission of a plugin and what the user decided about it.
#[derive(Debug, PartialEq)]
struct Permission {
    capability: Capability,
    /// `None`: the plugin has to ask.
    decision: Option<Decision>,
    /// Only for the current run.
    once: bool,
    /// There is a decision about exactly this capability.
    revocable: bool,
}

/// What the plugin declares, then decisions about other things (of older versions).
fn permissions(declared: Vec<Capability>, store: &GrantStore, id: &str) -> Vec<Permission> {
    let grants = store.grants(id);
    let mut all = declared;
    for grant in grants {
        if !all.contains(&grant.capability) {
            all.push(grant.capability.clone());
        }
    }
    let state = |capability: Capability| {
        let newest = grants.iter().rev();
        let grant = newest
            .filter(|g| covers(&g.capability, &capability))
            .map(|g| (g.decision, g.run.is_some()))
            .next();
        Permission {
            decision: grant.map(|(decision, _)| decision),
            once: grant.is_some_and(|(_, once)| once),
            revocable: grants.iter().any(|g| g.capability == capability),
            capability,
        }
    };
    all.into_iter().map(state).collect()
}

/// State of the pages, kept in [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    /// Id of the plugin whose details are shown.
    pub(crate) selected: Option<String>,
    /// Waits for the user's confirmation.
    confirm: Option<Action>,
    /// By file and plugin version; `None` if it cannot be shown.
    icons: HashMap<(PathBuf, String), Option<TextureHandle>>,
}

pub fn plugins_page(app: &mut ExplorerApp, ui: &mut Ui) {
    let install = format!("{}  Install from file…", icons::UPLOAD_SIMPLE);
    let mut action = None;
    if widgets::head(ui, "Plugins", "Changes apply right away.", Some(install)) {
        action = pick_package().map(Action::Install);
    }
    if app.developer() && ui.button("Install folder…").clicked() {
        let folder = rfd::FileDialog::new().pick_folder();
        action = folder.map(Action::Install).or(action);
    }
    let mut state = std::mem::take(&mut app.scripting.plugin_manager);
    action = state.list_ui(app, ui).or(action);
    app.scripting.plugin_manager = state;
    confirm(app, ui.ctx(), action);
}

pub fn keys_page(app: &mut ExplorerApp, ui: &mut Ui) {
    let add = format!("{}  Add key from file…", icons::PLUS);
    let mut action = None;
    let text = "Plugins signed with these keys may be installed and run. Changes apply right away.";
    if widgets::head(ui, "Trusted keys", text, Some(add)) {
        action = pick_key().map(Action::AddKey);
    }
    match &app.scripting.plugins.registry {
        Some(registry) => action = keys_ui(registry.keys(), ui).or(action),
        None => {
            ui.label("There is no folder for plugins.");
        }
    }
    widgets::section(ui, "Unsigned code", "", |ui| {
        let mut allow = app.state.prefs.scripting_allow_unsigned;
        let text = "Also enables the Lua console and the script editor";
        if widgets::switch_row(ui, &mut allow, "Allow unsigned scripts", text) {
            action = Some(Action::AllowUnsigned(allow));
        }
        let text = format!(
            "{}  Code that nobody signed can control the app and, with your permission, the \
             camera and your files. Only run code you trust.",
            icons::WARNING
        );
        let color = if allow {
            theme::of(ui).warn
        } else {
            theme::of(ui).muted
        };
        ui.label(RichText::new(text).color(color));
    });
    confirm(app, ui.ctx(), action);
}

/// Runs the action, after a question if it needs one.
fn confirm(app: &mut ExplorerApp, ctx: &egui::Context, mut action: Option<Action>) {
    let state = &mut app.scripting.plugin_manager;
    if let Some(asked) = action.take_if(|action| action.question().is_some()) {
        state.confirm = Some(asked);
    }
    let question = state.confirm.as_ref().and_then(Action::question);
    if let Some((text, yes)) = question {
        egui::Modal::new(egui::Id::unique("plugin_manager_confirm")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(yes).clicked() {
                    action = state.confirm.take();
                }
                if ui.button("Cancel").clicked() {
                    state.confirm = None;
                }
            });
        });
    }
    if let Some(Err(e)) = action.map(|action| run(app, action)) {
        app.fail(e);
    }
}

impl ExplorerApp {
    /// Opens the settings at this plugin, or the first one if it is not installed.
    pub(crate) fn show_plugin(&mut self, id: Option<String>) {
        self.open_settings(Page::Plugins);
        let registry = self.scripting.plugins.registry.as_ref();
        let known = |id: &String| registry.is_some_and(|r| r.plugin(id).is_some());
        let first = || Some(registry?.plugins().next()?.manifest.id.clone());
        self.scripting.plugin_manager.selected = id.filter(known).or_else(first);
    }
}

impl State {
    fn list_ui(&mut self, app: &ExplorerApp, ui: &mut Ui) -> Option<Action> {
        let Some(registry) = &app.scripting.plugins.registry else {
            ui.label("There is no folder for plugins.");
            return None;
        };
        if registry.plugins().next().is_none() {
            widgets::line(ui);
            ui.add_space(12.0);
            ui.weak("No plugins are installed.");
        }
        let mut action = None;
        for plugin in registry.plugins() {
            let id = &plugin.manifest.id;
            let open = self.selected.as_ref() == Some(id);
            let icon = self.icon(registry, plugin, ui.ctx());
            widgets::line(ui);
            ui.add_space(12.0);
            ui.push_id(id, |ui| {
                ui.horizontal_top(|ui| {
                    icon_ui(icon.as_ref(), ui);
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        let text = if open { "Close" } else { "Configure" };
                        if ui.add(egui::Button::new(text).min_size(tall())).clicked() {
                            self.selected = (!open).then(|| id.clone());
                        }
                        action = run_button(plugin, ui).or(action.take());
                        ui.with_layout(Layout::top_down(Align::Min), |ui| card_ui(plugin, ui));
                    });
                });
                if open {
                    ui.add_space(10.0);
                    ui.indent("details", |ui| {
                        action = details_ui(app, registry, plugin, ui).or(action.take());
                    });
                }
            });
            ui.add_space(12.0);
        }
        action
    }

    fn icon(
        &mut self,
        registry: &PluginRegistry,
        plugin: &Plugin,
        ctx: &egui::Context,
    ) -> Option<TextureHandle> {
        let manifest = &plugin.manifest;
        let file = registry.folder(&manifest.id).join(manifest.icon.as_ref()?);
        let key = (file, manifest.version.to_string());
        let load = |(file, _): &(PathBuf, String)| {
            let image = decode_icon(&std::fs::read(file).ok()?)?;
            Some(ctx.load_texture("plugin_icon", image, egui::TextureOptions::LINEAR))
        };
        let icon = self.icons.entry(key);
        icon.or_insert_with_key(load).clone()
    }
}

/// Small PNGs only, as this runs on the GUI thread.
fn decode_icon(png: &[u8]) -> Option<ColorImage> {
    // The header: signature, length and type of the first chunk, then width and height.
    let size = png.get(16..24)?.as_chunks::<4>().0;
    let small = |side: &[u8; 4]| u32::from_be_bytes(*side) <= MAX_ICON_PIXELS;
    size.iter().all(small).then_some(())?;
    crate::wizard::diagrams::decode_png(png)
}

fn icon_ui(icon: Option<&TextureHandle>, ui: &mut Ui) {
    let size = egui::Vec2::splat(ICON_SIZE);
    match icon {
        Some(texture) => ui.image((texture.id(), size)),
        None => {
            let text = RichText::new(icons::PLUGS).size(ICON_SIZE * 0.75);
            ui.add_sized(size, egui::Label::new(text.color(theme::of(ui).muted)))
        }
    };
}

fn run_button(plugin: &Plugin, ui: &mut Ui) -> Option<Action> {
    let id = plugin.manifest.id.clone();
    let (text, action) = match plugin.run {
        RunState::Running(_) => (format!("{}  Stop", icons::STOP), Action::Stop(id)),
        _ => (format!("{}  Run", icons::PLAY), Action::Start(id)),
    };
    let on = plugin.enabled() || matches!(plugin.run, RunState::Running(_));
    let button = egui::Button::new(text).min_size(tall());
    ui.add_enabled(on, button).clicked().then_some(action)
}

fn card_ui(plugin: &Plugin, ui: &mut Ui) {
    let manifest = &plugin.manifest;
    let muted = theme::of(ui).muted;
    let small = |text: String, color| RichText::new(text).size(12.5).color(color);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&manifest.name).size(16.0).strong());
        ui.label(small(manifest.version.to_string(), muted));
    });
    ui.add(egui::Label::new(&manifest.description).wrap());
    ui.horizontal_wrapped(|ui| {
        let (text, color) = run_text(&plugin.run, theme::of(ui));
        let color = color.unwrap_or(muted);
        theme::dot(ui, color);
        let mut text = text.to_string();
        if !plugin.enabled() {
            text += "  ·  Disabled";
        }
        if plugin.autostart() {
            text += "  ·  Starts with racs-explorer";
        }
        ui.label(small(text, color));
        let (text, color) = signature_text(&plugin.signature, theme::of(ui));
        ui.label(small(text, color.unwrap_or(muted)));
    });
}

fn run_text(run: &RunState, p: &theme::Palette) -> (&'static str, Option<Color32>) {
    match run {
        RunState::Stopped => ("Not running", None),
        RunState::Running(_) => ("Running", Some(p.success)),
        RunState::Failed(_) => ("Failed", Some(p.danger)),
    }
}

fn signature_text(signature: &Verification, p: &theme::Palette) -> (String, Option<Color32>) {
    match signature {
        Verification::Trusted { name, key_id } => (format!("Signed by {name} ({key_id})"), None),
        Verification::UnknownKey { key_id } => {
            let text = format!("Signed with a key that is not trusted ({key_id})");
            (text, Some(p.warn))
        }
        Verification::Unsigned => ("Not signed".into(), Some(p.warn)),
        Verification::Invalid(e) => (format!("Changed: {e}"), Some(p.danger)),
    }
}

fn details_ui(
    app: &ExplorerApp,
    registry: &PluginRegistry,
    plugin: &Plugin,
    ui: &mut Ui,
) -> Option<Action> {
    let mut action = None;
    let manifest = &plugin.manifest;
    let id = || manifest.id.clone();
    ui.weak(format!("{}  ·  {}", manifest.id, manifest.author));
    if let RunState::Failed(error) = &plugin.run {
        // The traceback is in the output.
        ui.colored_label(
            theme::of(ui).danger,
            error.lines().next().unwrap_or_default(),
        );
    }
    ui.add_space(6.0);

    ui.horizontal_wrapped(|ui| {
        if ui.button("Update...").clicked() {
            action = pick_package().map(|path| Action::Update(id(), path));
        }
        if ui.button("Remove...").clicked() {
            action = Some(Action::Remove(id()));
        }
        let text = format!("{}  Open folder", icons::FOLDER_OPEN);
        if ui.button(text).clicked() {
            action = Some(Action::OpenFolder(registry.folder(&manifest.id)));
        }
    });
    ui.horizontal(|ui| {
        let (mut enabled, mut autostart) = (plugin.enabled(), plugin.autostart());
        if ui.checkbox(&mut enabled, "Enabled").changed() {
            action = Some(Action::Enable(id(), enabled));
        }
        let text = "Start with racs-explorer";
        if ui.checkbox(&mut autostart, text).changed() {
            action = Some(Action::Autostart(id(), autostart));
        }
    });

    ui.add_space(8.0);
    ui.strong("Permissions");
    let declared = registry.capabilities(plugin);
    let store = app.scripting.permissions.grants.store();
    let permissions = permissions(declared, &store, &manifest.id);
    drop(store);
    if permissions.is_empty() {
        ui.weak("This plugin needs no permissions.");
    }
    for permission in permissions {
        ui.horizontal_wrapped(|ui| {
            let (text, color) = match (permission.decision, permission.once) {
                (Some(Decision::Allow), false) => ("Allowed", theme::of(ui).success),
                (Some(Decision::Allow), true) => ("Allowed for this run", theme::of(ui).success),
                (Some(Decision::Deny), _) => ("Denied", theme::of(ui).danger),
                (None, _) => ("Asks when needed", theme::of(ui).muted),
            };
            ui.label(permission.capability.to_string());
            ui.colored_label(color, text);
            let tip = "Forget this decision; the plugin has to ask again";
            if permission.revocable && ui.button("Revoke").on_hover_text(tip).clicked() {
                action = Some(Action::Revoke(id(), permission.capability));
            }
        });
    }

    let windows = windows(app, plugin);
    if !windows.is_empty() {
        ui.add_space(8.0);
        ui.strong("Windows and panels");
        for title in windows {
            ui.label(title);
        }
    }
    let lines = &app.scripting.output;
    if lines.iter().any(|line| Some(line.script) == plugin.script) {
        ui.add_space(8.0);
        ui.strong("Output of the last run");
        let size = egui::vec2(ui.available_width(), 140.0);
        ui.allocate_ui(size, |ui| {
            console::output_ui(ui, "plugin_manager_lines", lines, false, |script| {
                Some(script) == plugin.script
            });
        });
    }
    action
}

/// The windows and panels the running plugin shows, and what it added to the rest of the GUI.
fn windows(app: &ExplorerApp, plugin: &Plugin) -> Vec<String> {
    let mine = |script| plugin.run == RunState::Running(script);
    let ext = &app.scripting.ui_ext;
    let windows = app.scripting.ui.windows().iter();
    let mut out: Vec<String> = windows
        .filter(|w| mine(w.script))
        .map(|w| w.title())
        .collect();
    let menus = ext.menus.iter().filter(|m| mine(m.script));
    out.extend(menus.map(|m| format!("Menu: {}", m.path.join(" → "))));
    let toolbar = ext.toolbar.iter().filter(|t| mine(t.script));
    out.extend(toolbar.map(|t| format!("Toolbar: {} {}", t.icon, t.tooltip)));
    let context = ext.context.iter().filter(|c| mine(c.script));
    out.extend(context.map(|c| format!("Context menu ({}): {}", c.target, c.label)));
    let sections = ext.sections.iter().filter(|t| mine(t.script));
    out.extend(sections.map(|t| format!("Feature panel: {}", t.title)));
    let tabs = ext.tabs.iter().filter(|t| mine(t.script));
    out.extend(tabs.map(|t| format!("Details tab: {}", t.title)));
    out
}

fn keys_ui(keys: &[TrustedKey], ui: &mut Ui) -> Option<Action> {
    let mut action = None;
    for key in keys {
        let source = match key.source {
            KeySource::Factory => "Comes with racs-explorer".into(),
            KeySource::User => format!("Added {}", key.added),
        };
        ui.push_id(&key.id, |ui| {
            widgets::section(ui, &key.name, &source, |ui| {
                if !key.enabled {
                    ui.colored_label(theme::of(ui).warn, "Disabled");
                }
                let fingerprint = match parse_public_key(&key.public_key) {
                    Ok(key) => fingerprint(&key),
                    Err(e) => e.to_string(),
                };
                ui.add(egui::Label::new(RichText::new(fingerprint).monospace()).wrap());
                ui.horizontal(|ui| {
                    if !key.enabled {
                        if ui.button("Enable").clicked() {
                            action = Some(Action::EnableKey(key.id.clone(), true));
                        }
                    } else if key.source == KeySource::Factory && ui.button("Disable...").clicked()
                    {
                        action = Some(Action::EnableKey(key.id.clone(), false));
                    }
                    let tip = "Save the public key, so that other computers can trust it";
                    if ui.button("Export...").on_hover_text(tip).clicked() {
                        action = Some(Action::ExportKey(key.id.clone()));
                    }
                    if key.source == KeySource::User && ui.button("Remove...").clicked() {
                        action = Some(Action::RemoveKey(key.id.clone()));
                    }
                });
            })
        });
    }
    action
}

fn pick_package() -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().add_filter("Plugin", &["zip"]);
    dialog.pick_file()
}

fn pick_key() -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().add_filter("Public key", &["pub"]);
    dialog.pick_file()
}

#[cfg(test)]
mod tests {
    use rx_plugin::KeyPair;

    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::plugins::tests::{package, rig, run_state, wait, TempDir, CAMERA, ID};
    use crate::scripting::test_rig::ScriptRig;

    const WINDOW: &str = "rx.ui.window{id = 'w', title = 'Mine'} \
                          rx.ui.menu{path = 'Tools/Hi', on_click = function() end} \
                          print('hi') rx.sleep(1e6)";

    /// The plugin manager with a running, unsigned plugin.
    fn with_plugin(dir: &TempDir) -> ScriptRig {
        let mut new = package(ID, "1.0.0", CAMERA, None);
        new.insert_file("main.lua", WINDOW.into()).unwrap();
        let mut rig = rig(dir);
        run(&mut rig.app, Action::Install(dir.zip(&new))).unwrap();
        run(&mut rig.app, Action::Start(ID.into())).unwrap();
        wait(&mut rig, "output", |rig| {
            let script = plugin(rig).script.unwrap();
            rig.output_of(script) == "hi"
        });
        rig
    }

    fn registry(rig: &ScriptRig) -> &PluginRegistry {
        rig.app.scripting.plugins.registry.as_ref().unwrap()
    }

    fn plugin(rig: &ScriptRig) -> &Plugin {
        registry(rig).plugin(ID).unwrap()
    }

    fn wait_stopped(rig: &mut ScriptRig) {
        wait(rig, "stop", |rig| run_state(rig, ID) == RunState::Stopped);
    }

    #[test]
    fn plugins_are_run_and_removed() {
        let dir = TempDir::new();
        let mut rig = with_plugin(&dir);
        rig.dispatch(AppAction::ShowPluginManager).unwrap();
        rig.frame();
        let selected = rig.app.scripting.plugin_manager.selected.as_deref();
        assert_eq!(selected, Some(ID));
        wait(&mut rig, "window", |rig| {
            windows(&rig.app, plugin(rig)) == ["Mine — Test", "Menu: Tools → Hi"]
        });

        run(&mut rig.app, Action::Stop(ID.into())).unwrap();
        wait_stopped(&mut rig);
        let script = plugin(&rig).script.unwrap();
        assert_eq!(rig.output_of(script), "hi", "of the last run");

        run(&mut rig.app, Action::Autostart(ID.into(), false)).unwrap();
        run(&mut rig.app, Action::Enable(ID.into(), false)).unwrap();
        assert!(!plugin(&rig).autostart() && !plugin(&rig).enabled());
        assert!(run(&mut rig.app, Action::Start(ID.into())).is_err());
        run(&mut rig.app, Action::Enable(ID.into(), true)).unwrap();
        run(&mut rig.app, Action::Start(ID.into())).unwrap();

        let folder = registry(&rig).folder(ID);
        rig.seen.clear();
        run(&mut rig.app, Action::Remove(ID.into())).unwrap();
        rig.frame();
        assert!(registry(&rig).plugin(ID).is_none() && !folder.exists());
        assert!(rig.seen.iter().any(|hook| hook.name() == "plugin_stopped"));
    }

    #[test]
    fn updates_must_be_of_the_same_plugin() {
        let dir = TempDir::new();
        let mut rig = with_plugin(&dir);
        let zip = dir.zip(&package("dev.example.other", "2.0.0", "", None));
        assert!(run(&mut rig.app, Action::Update(ID.into(), zip)).is_err());
        let zip = dir.zip(&package(ID, "2.0.0", "", None));
        run(&mut rig.app, Action::Update(ID.into(), zip)).unwrap();
        assert_eq!(plugin(&rig).manifest.version.to_string(), "2.0.0");
        assert_eq!(registry(&rig).plugins().count(), 1);
        wait_stopped(&mut rig);
    }

    #[test]
    fn permissions_can_be_revoked() {
        let dir = TempDir::new();
        let mut rig = with_plugin(&dir);
        let state = |rig: &ScriptRig| {
            let declared = registry(rig).capabilities(plugin(rig));
            let store = rig.app.scripting.permissions.grants.store();
            let all = permissions(declared, &store, ID);
            all.into_iter()
                .map(|p| (p.capability, p.decision, p.revocable))
                .collect::<Vec<_>>()
        };
        let camera = || Capability::CameraWrite;
        assert_eq!(state(&rig), [(camera(), None, false)]);
        for capability in [camera(), Capability::Process] {
            let mut store = rig.app.scripting.permissions.grants.store();
            store.record(ID, capability, Decision::Allow, None);
        }
        let allowed = Some(Decision::Allow);
        let process = (Capability::Process, allowed, true);
        assert_eq!(state(&rig), [(camera(), allowed, true), process.clone()]);
        run(&mut rig.app, Action::Revoke(ID.into(), camera())).unwrap();
        assert_eq!(state(&rig), [(camera(), None, false), process]);
    }

    #[test]
    fn without_unsigned_scripts_unsigned_plugins_stop() {
        let dir = TempDir::new();
        let mut rig = with_plugin(&dir);
        run(&mut rig.app, Action::AllowUnsigned(false)).unwrap();
        assert!(!rig.app.state.prefs.scripting_allow_unsigned);
        wait_stopped(&mut rig);
        assert!(run(&mut rig.app, Action::Start(ID.into())).is_err());
        assert!(console::submit(&mut rig.app, "x = 1".into()).is_err());
        run(&mut rig.app, Action::AllowUnsigned(true)).unwrap();
        assert!(console::submit(&mut rig.app, "x = 1".into()).is_ok());
    }

    #[test]
    fn keys_decide_which_plugins_run() {
        let (dir, key) = (TempDir::new(), KeyPair::generate());
        let mut rig = rig(&dir);
        let id = rx_plugin::key_id(key.public_key());
        let file = dir.0.join("author.pub");
        std::fs::write(&file, key.public_text()).unwrap();
        run(&mut rig.app, Action::AddKey(file.clone())).unwrap();
        assert!(run(&mut rig.app, Action::AddKey(file)).is_err(), "twice");
        let keys = registry(&rig).keys();
        assert_eq!((keys.len(), keys[1].name.as_str()), (2, "author"));

        let mut new = package(ID, "1.0.0", "", None);
        new.insert_file("main.lua", WINDOW.into()).unwrap();
        let signature = rx_plugin::sign(&new, key.signing_key());
        new.insert_file(rx_plugin::SIGNATURE_FILE, signature.into_bytes())
            .unwrap();
        run(&mut rig.app, Action::Install(dir.zip(&new))).unwrap();
        run(&mut rig.app, Action::Start(ID.into())).unwrap();

        run(&mut rig.app, Action::RemoveKey(id)).unwrap();
        let signature = &plugin(&rig).signature;
        assert!(matches!(signature, Verification::UnknownKey { .. }));
        wait_stopped(&mut rig);
        assert!(run(&mut rig.app, Action::Start(ID.into())).is_err());

        let factory = registry(&rig).keys()[0].id.clone();
        assert!(run(&mut rig.app, Action::RemoveKey(factory.clone())).is_err());
        run(&mut rig.app, Action::EnableKey(factory, false)).unwrap();
        assert!(!registry(&rig).keys()[0].enabled);
    }
}

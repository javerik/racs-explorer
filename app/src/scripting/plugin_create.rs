//! "Save as plugin": turns Lua code from the AI chat, an agent or the script editor into an
//! installed plugin, signed with the key of this computer ([`local_key`]), so that it can be run
//! again from the plugin manager or at every start.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use egui::RichText;
use rx_agent::{PluginDraft, Reply, ToolResult};
use rx_llm::{KeyringStore, SecretStore};
use rx_plugin::{Manifest, Package};
use rx_script::Capability;

use super::editor;
use super::local_key;
use super::plugins::Install;
use crate::app::ExplorerApp;
use crate::{file_ops, theme};

/// The kinds of permission a plugin made here can declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NetHttp,
    FsRead,
    FsWrite,
    CameraWrite,
    CameraFiles,
    AppControl,
}

impl Kind {
    const ALL: [Self; 6] = [
        Self::CameraWrite,
        Self::CameraFiles,
        Self::AppControl,
        Self::FsRead,
        Self::FsWrite,
        Self::NetHttp,
    ];

    fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    fn id(self) -> &'static str {
        match self {
            Self::NetHttp => "net-http",
            Self::FsRead => "fs-read",
            Self::FsWrite => "fs-write",
            Self::CameraWrite => "camera-write",
            Self::CameraFiles => "camera-files",
            Self::AppControl => "app-control",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::NetHttp => "Internet (HTTP)",
            Self::FsRead => "Read files",
            Self::FsWrite => "Write files",
            Self::CameraWrite => "Change camera settings",
            Self::CameraFiles => "Camera files",
            Self::AppControl => "Control the application",
        }
    }

    /// What the scope field holds; `None`: no scope.
    fn hint(self) -> Option<&'static str> {
        match self {
            Self::NetHttp => Some("example.com, *.example.org"),
            Self::FsRead | Self::FsWrite => Some("folders or files, comma-separated"),
            _ => None,
        }
    }
}

/// One permission in the form.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    kind: Kind,
    on: bool,
    /// Hosts or paths, comma-separated.
    scope: String,
}

/// What the form shows.
struct Form {
    name: String,
    id: String,
    /// The id follows the name until the user edits it.
    id_follows: bool,
    version: String,
    author: String,
    description: String,
    code: String,
    rows: Vec<Row>,
    autostart: bool,
    /// The agent that proposed it, and its answer.
    agent: Option<(String, Reply)>,
    /// Where it was exported to, if it was.
    exported: Option<PathBuf>,
    error: Option<String>,
    /// Signing runs in the background: the keyring may ask to be unlocked.
    job: Option<Job>,
}

struct Job {
    result: Receiver<Result<(Package, String), String>>,
    /// `None`: install.
    export: Option<PathBuf>,
}

pub struct State {
    form: Option<Form>,
    store: Arc<dyn SecretStore>,
    /// Functions that need a permission: path and capability id.
    bindings: Option<Vec<(String, String)>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            form: None,
            store: Arc::new(KeyringStore::new()),
            bindings: None,
        }
    }
}

impl State {
    pub fn is_open(&self) -> bool {
        self.form.is_some()
    }

    /// Keeps the key somewhere else (tests).
    #[cfg(test)]
    pub fn use_store(&mut self, store: Arc<dyn SecretStore>) {
        self.store = store;
    }
}

impl ExplorerApp {
    /// Opens the form for code the user wants to keep.
    pub(crate) fn save_as_plugin(&mut self, code: String) {
        let draft = PluginDraft {
            name: String::new(),
            description: String::new(),
            code,
            capabilities: None,
            autostart: false,
        };
        self.open_plugin_form(draft, None);
    }

    /// Opens the form for what an agent proposed; `reply` gets the user's decision.
    pub(crate) fn propose_plugin(&mut self, client: &str, draft: PluginDraft, reply: Reply) {
        if self.scripting.plugin_create.is_open() {
            let error = "another plugin form is open; the user has to finish it first";
            return reply.send(ToolResult::error(error));
        }
        self.log_line(format!(
            "Agent {client}: create_plugin, waiting for the user"
        ));
        self.open_plugin_form(draft, Some((client.to_string(), reply)));
    }

    fn open_plugin_form(&mut self, draft: PluginDraft, agent: Option<(String, Reply)>) {
        if self.scripting.plugin_create.is_open() {
            return;
        }
        let guessed = guess(&draft.code, self.bindings());
        let capabilities = draft.capabilities.unwrap_or_else(|| guessed.clone());
        let mut rows = rows(&capabilities);
        // What the code seems to use but the agent did not declare is shown unticked.
        for row in self::rows(&guessed).into_iter().filter(|row| row.on) {
            if let Some(mine) = rows.iter_mut().find(|r| r.kind == row.kind && !r.on) {
                mine.scope = row.scope;
            }
        }
        let id = slug_id(&draft.name);
        self.scripting.plugin_create.form = Some(Form {
            name: draft.name,
            id,
            id_follows: true,
            version: "0.1.0".into(),
            author: author(),
            description: draft.description,
            code: draft.code,
            rows,
            autostart: draft.autostart,
            agent,
            exported: None,
            error: None,
            job: None,
        });
    }

    fn bindings(&mut self) -> &[(String, String)] {
        let host = &mut self.scripting;
        if host.plugin_create.bindings.is_none() {
            let registry = host.registry().map_err(|e| log::warn!("script API: {e}"));
            let bindings = registry.ok().into_iter().flat_map(|r| r.bindings);
            let bindings = bindings
                .filter_map(|b| Some((b.path(), b.capability.clone()?)))
                .collect();
            host.plugin_create.bindings = Some(bindings);
        }
        host.plugin_create.bindings.as_deref().unwrap_or_default()
    }
}

/// The user's name, as the author.
fn author() -> String {
    ["USER", "USERNAME"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "Local".into())
}

/// `local.<name>`, lowercase with dashes.
fn slug_id(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "plugin" } else { slug };
    format!("local.{slug}")
}

/// The permissions the code seems to need: functions it calls (also through a local alias of their
/// namespace, `local cam = rx.camera` … `cam.set`), and the hosts of URLs in it. File scopes cannot be
/// guessed and stay empty.
fn guess(code: &str, bindings: &[(String, String)]) -> Vec<Capability> {
    let aliases = aliases(code);
    let mut kinds = Vec::new();
    for (path, capability) in bindings {
        let Some(kind) = Kind::of(capability) else {
            continue;
        };
        let (namespace, name) = path.rsplit_once('.').unwrap_or(("rx", path));
        let through_alias = aliases
            .iter()
            .filter(|(_, aliased)| aliased == namespace)
            .any(|(alias, _)| mentions(code, &format!("{alias}.{name}")));
        let called = mentions(code, path) || through_alias;
        if called && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let hosts = hosts(code);
    if !hosts.is_empty() && !kinds.contains(&Kind::NetHttp) {
        kinds.push(Kind::NetHttp);
    }
    kinds
        .into_iter()
        .map(|kind| match kind {
            Kind::NetHttp => Capability::NetHttp {
                hosts: hosts.clone(),
            },
            Kind::FsRead => Capability::FsRead {
                scope: PathBuf::new(),
            },
            Kind::FsWrite => Capability::FsWrite {
                scope: PathBuf::new(),
            },
            Kind::CameraWrite => Capability::CameraWrite,
            Kind::CameraFiles => Capability::CameraFiles,
            Kind::AppControl => Capability::AppControl,
        })
        .collect()
}

/// Whether `name` occurs as a whole name: `rx.camera.set`, but not in `rx.camera.settings` or
/// `my_rx.camera.set`.
fn mentions(code: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(name).any(|(start, _)| {
        let before = code[..start].chars().next_back();
        let after = code[start + name.len()..].chars().next();
        !before.is_some_and(|c| word(c) || c == '.') && !after.is_some_and(word)
    })
}

/// `local cam = rx.camera`: the alias and the namespace it stands for.
fn aliases(code: &str) -> Vec<(String, String)> {
    let mut aliases = Vec::new();
    for statement in code.split(['\n', ';']) {
        let Some(rest) = statement.trim().strip_prefix("local ") else {
            continue;
        };
        let Some((alias, value)) = rest.split_once('=') else {
            continue;
        };
        let (alias, value) = (alias.trim(), value.trim());
        let word = |text: &str, extra: char| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == extra)
        };
        if value.starts_with("rx.") && word(alias, '_') && word(value, '.') {
            aliases.push((alias.to_string(), value.to_string()));
        }
    }
    aliases
}

/// Hosts of `http://` and `https://` URLs in the code.
fn hosts(code: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for scheme in ["http://", "https://"] {
        for (start, _) in code.match_indices(scheme) {
            let rest = &code[start + scheme.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
                .unwrap_or(rest.len());
            let host = rest[..end].trim_end_matches('.').to_ascii_lowercase();
            if !host.is_empty() && !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    hosts
}

/// The form rows for these capabilities: every kind, ticked if declared.
fn rows(capabilities: &[Capability]) -> Vec<Row> {
    Kind::ALL
        .into_iter()
        .map(|kind| {
            let declared: Vec<&Capability> = capabilities
                .iter()
                .filter(|c| c.id() == kind.id())
                .collect();
            let mut scopes = Vec::new();
            for capability in &declared {
                match capability {
                    Capability::NetHttp { hosts } => scopes.extend(hosts.iter().cloned()),
                    Capability::FsRead { scope } | Capability::FsWrite { scope } => {
                        let scope = scope.to_string_lossy().into_owned();
                        if !scope.is_empty() {
                            scopes.push(scope);
                        }
                    }
                    _ => {}
                }
            }
            Row {
                kind,
                on: !declared.is_empty(),
                scope: scopes.join(", "),
            }
        })
        .collect()
}

/// The capabilities of the ticked rows.
fn capabilities(rows: &[Row]) -> Result<Vec<Capability>, String> {
    let mut capabilities = Vec::new();
    for row in rows.iter().filter(|row| row.on) {
        let scopes: Vec<String> = row
            .scope
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if row.kind.hint().is_some() && scopes.is_empty() {
            return Err(format!(
                "“{}” needs the {} it is for.",
                row.kind.label(),
                if row.kind == Kind::NetHttp {
                    "hosts"
                } else {
                    "folders or files"
                }
            ));
        }
        match row.kind {
            Kind::NetHttp => capabilities.push(Capability::NetHttp { hosts: scopes }),
            Kind::FsRead => {
                capabilities.extend(scopes.into_iter().map(|scope| Capability::FsRead {
                    scope: scope.into(),
                }))
            }
            Kind::FsWrite => {
                capabilities.extend(scopes.into_iter().map(|scope| Capability::FsWrite {
                    scope: scope.into(),
                }))
            }
            Kind::CameraWrite => capabilities.push(Capability::CameraWrite),
            Kind::CameraFiles => capabilities.push(Capability::CameraFiles),
            Kind::AppControl => capabilities.push(Capability::AppControl),
        }
    }
    Ok(capabilities)
}

impl Form {
    /// The package, unsigned.
    fn package(&self) -> Result<Package, String> {
        if self.code.trim().is_empty() {
            return Err("There is no code.".into());
        }
        let version = semver::Version::parse(self.version.trim())
            .map_err(|e| format!("The version is not like 1.2.3: {e}."))?;
        let manifest = Manifest {
            id: self.id.trim().into(),
            name: self.name.trim().into(),
            version,
            author: self.author.trim().into(),
            description: self.description.trim().into(),
            entry: "main.lua".into(),
            api_version: Manifest::this_api_version(),
            capabilities: capabilities(&self.rows)?,
            autostart: self.autostart,
            icon: None,
        };
        manifest.validate().map_err(|e| e.to_string())?;
        Package::from_script(&manifest, &self.code).map_err(|e| e.to_string())
    }

    /// Answers the agent, once.
    fn answer(&mut self, result: ToolResult) {
        if let Some((_, reply)) = self.agent.take() {
            reply.send(result);
        }
    }
}

/// Signs in the background.
fn start(store: &Arc<dyn SecretStore>, form: &mut Form, export: Option<PathBuf>) {
    let package = match form.package() {
        Ok(package) => package,
        Err(e) => return form.error = Some(e),
    };
    form.error = None;
    let (send, result) = channel();
    let store = store.clone();
    std::thread::spawn(move || {
        let _ = send.send(local_key::sign(store.as_ref(), package));
    });
    form.job = Some(Job { result, export });
}

/// Closes the form without installing.
fn cancel(state: &mut State) {
    let Some(mut form) = state.form.take() else {
        return;
    };
    let text = match &form.exported {
        Some(_) => "The user saved the plugin as a file but did not install it.",
        None => "The user cancelled: the plugin was not created.",
    };
    form.answer(ToolResult::error(text));
}

/// What the user did in the form.
enum Click {
    Install,
    Export,
    Cancel,
}

/// Once per frame.
pub fn show(app: &mut ExplorerApp, ctx: &egui::Context) {
    finish_job(app);
    let Some(form) = &mut app.scripting.plugin_create.form else {
        return;
    };
    let existing = app.scripting.plugins.registry.as_ref().and_then(|r| {
        let plugin = r.plugin(form.id.trim())?;
        Some(format!(
            "Replaces the installed plugin “{}” {}.",
            plugin.manifest.name, plugin.manifest.version
        ))
    });
    let mut click = None;
    egui::Modal::new(egui::Id::unique("plugin_create")).show(ctx, |ui| {
        ui.set_width(560.0);
        click = form_ui(ui, form, existing.as_deref());
    });
    let state = &mut app.scripting.plugin_create;
    let Some(form) = &mut state.form else { return };
    match click {
        Some(Click::Install) => start(&state.store, form, None),
        Some(Click::Export) => {
            let folder = &mut app.state.prefs.folders.script;
            if let Some(path) = file_ops::pick_save_plugin(folder, &form.id) {
                *folder = file_ops::dir_of(&path);
                start(&state.store, form, Some(path));
            }
        }
        Some(Click::Cancel) => cancel(state),
        None => {}
    }
    if state.form.as_ref().is_some_and(|f| f.job.is_some()) {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

fn form_ui(ui: &mut egui::Ui, form: &mut Form, existing: Option<&str>) -> Option<Click> {
    let mut click = None;
    ui.heading("Save as Plugin");
    match &form.agent {
        Some((client, _)) => ui.label(format!(
            "The AI agent “{client}” suggests saving this code as a plugin. Check it and change what \
             you like; nothing is installed until you click Install."
        )),
        None => ui.label("The plugin runs this code from Settings → Plugins, or at every start."),
    };
    ui.add_space(6.0);
    egui::Grid::new("plugin_fields")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Name");
            let name = ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(420.0));
            if name.changed() && form.id_follows {
                form.id = slug_id(&form.name);
            }
            ui.end_row();
            ui.label("Id");
            let id = ui.add(egui::TextEdit::singleline(&mut form.id).desired_width(420.0));
            if id.changed() {
                form.id_follows = false;
            }
            ui.end_row();
            ui.label("Version");
            ui.add(egui::TextEdit::singleline(&mut form.version).desired_width(80.0));
            ui.end_row();
            ui.label("Author");
            ui.add(egui::TextEdit::singleline(&mut form.author).desired_width(420.0));
            ui.end_row();
            ui.label("Description");
            let text = egui::TextEdit::multiline(&mut form.description).desired_rows(2);
            ui.add(text.desired_width(420.0));
            ui.end_row();
        });
    if let Some(existing) = existing {
        ui.colored_label(theme::of(ui).warn, existing);
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Permissions it may ask for").strong());
    ui.weak("A plugin can only ask for these. You are asked again before it uses one.");
    egui::Grid::new("plugin_permissions")
        .num_columns(2)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for row in &mut form.rows {
                ui.checkbox(&mut row.on, row.kind.label())
                    .on_hover_text(row.kind.id());
                if let Some(hint) = row.kind.hint() {
                    ui.add_enabled(
                        row.on,
                        egui::TextEdit::singleline(&mut row.scope)
                            .hint_text(hint)
                            .desired_width(300.0),
                    );
                }
                ui.end_row();
            }
        });
    ui.checkbox(&mut form.autostart, "Start with the application");
    ui.add_space(4.0);
    let lines = form.code.lines().count();
    egui::CollapsingHeader::new(format!("Code ({lines} lines)"))
        .id_salt("plugin_code")
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                    ui.label(editor::highlight(&form.code, &font, theme::of(ui)));
                });
        });
    if let Some(path) = &form.exported {
        ui.weak(format!("Saved as {}", path.display()));
    }
    if let Some(error) = &form.error {
        ui.colored_label(theme::of(ui).danger, error);
    }
    ui.add_space(8.0);
    let busy = form.job.is_some();
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!busy, |ui| {
            let tip = "Install it here, signed with the key of this computer";
            if ui.button("Install").on_hover_text(tip).clicked() {
                click = Some(Click::Install);
            }
            let tip = "Save a signed .zip for other computers; they must trust the key of this \
                       computer (Settings, Trusted keys, Export)";
            if ui.button("Export…").on_hover_text(tip).clicked() {
                click = Some(Click::Export);
            }
            if ui.button("Cancel").clicked() {
                click = Some(Click::Cancel);
            }
        });
        if busy {
            ui.spinner();
            ui.weak("Signing… (the keyring may ask to be unlocked)");
        }
    });
    click
}

/// A finished signature, used.
enum Done {
    Exported(PathBuf),
    Installed(Box<Manifest>, Install),
}

/// Takes over a finished signature: installs or writes the package.
fn finish_job(app: &mut ExplorerApp) {
    let Some(form) = &mut app.scripting.plugin_create.form else {
        return;
    };
    let Some(job) = &form.job else { return };
    let signed = match job.result.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err("signing failed".into()),
    };
    let export = form.job.take().and_then(|job| job.export);
    let done = match (signed, export) {
        (Err(e), _) => Err(format!("Not signed: {e}.")),
        (Ok((package, _)), Some(path)) => write_zip(&package, &path).map(|()| Done::Exported(path)),
        (Ok((package, key)), None) => install(app, package, &key),
    };
    let form = app.scripting.plugin_create.form.as_mut();
    match done {
        Err(e) => {
            if let Some(form) = form {
                form.error = Some(e);
            }
        }
        Ok(Done::Exported(path)) => {
            let line = format!("Plugin saved as {}", path.display());
            if let Some(form) = form {
                form.exported = Some(path);
            }
            app.log_line(line);
        }
        Ok(Done::Installed(manifest, outcome)) => {
            let text = format!(
                "The user installed the plugin “{}” ({} {}). It is listed in Plugins → Manage \
                 Plugins, where it can be run{}.",
                manifest.name,
                manifest.id,
                manifest.version,
                if manifest.autostart {
                    "; it also starts with the application"
                } else {
                    ""
                }
            );
            if let Some(mut form) = app.scripting.plugin_create.form.take() {
                form.answer(ToolResult::text(text));
            }
            app.log_line(format!("Plugin {} made from Lua code", manifest.id));
            app.install_outcome(outcome);
            app.show_plugin(Some(manifest.id.clone()));
        }
    }
}

fn write_zip(package: &Package, path: &std::path::Path) -> Result<(), String> {
    let zip = package.pack().map_err(|e| e.to_string())?;
    std::fs::write(path, zip).map_err(|e| format!("{}: {e}", path.display()))
}

fn install(app: &mut ExplorerApp, package: Package, key: &str) -> Result<Done, String> {
    let manifest = package.manifest().clone();
    let host = &mut app.scripting;
    let not_installed = |e| format!("Not installed: {e}.");
    let registry = host.plugins.registry().map_err(not_installed)?;
    registry.trust_local_key(key).map_err(not_installed)?;
    match registry.install_made(package, &host.permissions.grants) {
        Install::Invalid(e) => Err(not_installed(e)),
        outcome => Ok(Done::Installed(Box::new(manifest), outcome)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rx_agent::Content;
    use rx_llm::MemoryStore;
    use rx_plugin::Verification;
    use serde_json::json;

    use super::*;
    use crate::scripting::plugins::tests::{rig, wait, TempDir};
    use crate::scripting::test_rig::ScriptRig;

    /// A rig that does not allow unsigned plugins, with the key in memory.
    fn signing_rig(dir: &TempDir) -> ScriptRig {
        let mut rig = rig(dir);
        rig.app.state.prefs.scripting_allow_unsigned = false;
        let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
        rig.app.scripting.plugin_create.use_store(store);
        rig
    }

    fn form_of(rig: &mut ScriptRig) -> &mut Form {
        rig.app
            .scripting
            .plugin_create
            .form
            .as_mut()
            .expect("no form")
    }

    /// Clicks Install and waits until the form closes or shows an error.
    fn install(rig: &mut ScriptRig) {
        let state = &mut rig.app.scripting.plugin_create;
        let form = state.form.as_mut().unwrap();
        start(&state.store, form, None);
        assert!(form.job.is_some(), "{:?}", form.error);
        wait(rig, "signature", |rig| {
            let form = rig.app.scripting.plugin_create.form.as_ref();
            form.is_none_or(|form| form.job.is_none())
        });
    }

    fn text(result: &std::sync::mpsc::Receiver<ToolResult>) -> (String, bool) {
        let result = result.recv_timeout(Duration::from_secs(5)).unwrap();
        match result.content {
            Content::Text(text) => (text, result.is_error),
            Content::Png(_) => panic!("a picture"),
        }
    }

    #[test]
    fn code_becomes_a_signed_plugin_that_runs() {
        let dir = TempDir::new();
        let mut rig = signing_rig(&dir);
        rig.app.save_as_plugin("print('made here')".into());
        let form = form_of(&mut rig);
        form.name = "Made Here".into();
        form.id = slug_id(&form.name);
        form.description = "Prints".into();
        install(&mut rig);
        assert!(!rig.app.scripting.plugin_create.is_open());

        let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
        let plugin = registry.plugin("local.made-here").expect("not installed");
        assert!(matches!(plugin.signature, Verification::Trusted { .. }));
        assert!(plugin.manifest.supports_this_version());
        let local = registry.keys().iter().filter(|k| k.name == local_key::NAME);
        assert_eq!(local.count(), 1);
        assert_eq!(
            rig.app.scripting.plugin_manager.selected.as_deref(),
            Some("local.made-here")
        );

        rig.app.start_plugin("local.made-here").unwrap();
        wait(&mut rig, "output", |rig| {
            let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
            let script = registry.plugin("local.made-here").unwrap().script;
            script.is_some_and(|s| rig.output_of(s) == "made here")
        });

        // A second plugin uses the same key.
        rig.app.save_as_plugin("print(2)".into());
        let form = form_of(&mut rig);
        form.name = "Second".into();
        form.id = slug_id(&form.name);
        form.description = "Two".into();
        install(&mut rig);
        let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
        assert!(registry.plugin("local.second").is_some());
        let local = registry.keys().iter().filter(|k| k.name == local_key::NAME);
        assert_eq!(local.count(), 1);
    }

    #[test]
    fn wrong_fields_are_explained() {
        let dir = TempDir::new();
        let mut rig = signing_rig(&dir);
        rig.app.save_as_plugin("print(1)".into());
        for (change, message) in [
            (
                Box::new(|f: &mut Form| f.version = "one".into()) as Box<dyn Fn(&mut Form)>,
                "version",
            ),
            (Box::new(|f: &mut Form| f.id = "Bad Id".into()), "id"),
            (
                Box::new(|f: &mut Form| f.description.clear()),
                "description",
            ),
            (Box::new(|f: &mut Form| f.code = " ".into()), "no code"),
        ] {
            let state = &mut rig.app.scripting.plugin_create;
            let form = state.form.as_mut().unwrap();
            form.name = "N".into();
            form.id = "local.n".into();
            form.version = "1.0.0".into();
            form.description = "D".into();
            form.code = "print(1)".into();
            change(form);
            start(&state.store, form, None);
            assert!(form.job.is_none());
            let error = form.error.clone().unwrap();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn agents_propose_and_the_user_decides() {
        let dir = TempDir::new();
        let mut rig = signing_rig(&dir);
        let bridge = rig.app.agent.bridge().for_chat("AI chat");
        let args = json!({
            "name": "Gain Setter",
            "description": "Sets the gain",
            "code": "rx.camera.set('Gain', 2) rx.http.get('https://example.com/x')",
            "capabilities": [{"kind": "camera-write"}],
        });
        let first = bridge.call("create_plugin", args.clone());
        rig.frame();
        let form = form_of(&mut rig);
        assert_eq!(form.id, "local.gain-setter");
        assert!(form.agent.is_some());
        let row = |form: &Form, kind| form.rows.iter().find(|r| r.kind == kind).unwrap().clone();
        assert!(row(form, Kind::CameraWrite).on);
        // Guessed but not declared: shown, not ticked.
        let net = row(form, Kind::NetHttp);
        assert!(!net.on);
        assert_eq!(net.scope, "example.com");

        // One form at a time.
        let second = bridge.call("create_plugin", args.clone());
        rig.frame();
        let (error, is_error) = text(&second);
        assert!(is_error && error.contains("another plugin form"), "{error}");

        cancel(&mut rig.app.scripting.plugin_create);
        let (error, is_error) = text(&first);
        assert!(is_error && error.contains("cancelled"), "{error}");

        let third = bridge.call("create_plugin", args);
        rig.frame();
        install(&mut rig);
        let (answer, is_error) = text(&third);
        assert!(!is_error && answer.contains("installed"), "{answer}");
        let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
        let plugin = registry.plugin("local.gain-setter").unwrap();
        assert_eq!(plugin.manifest.capabilities, [Capability::CameraWrite]);
    }

    #[test]
    fn a_disabled_local_key_stays_disabled() {
        let dir = TempDir::new();
        let mut rig = signing_rig(&dir);
        rig.app.save_as_plugin("print(1)".into());
        let form = form_of(&mut rig);
        form.name = "One".into();
        form.id = slug_id(&form.name);
        form.description = "D".into();
        install(&mut rig);
        let registry = rig.app.scripting.plugins.registry().unwrap();
        let id = registry
            .keys()
            .iter()
            .find(|k| k.name == local_key::NAME)
            .unwrap()
            .id
            .clone();
        registry.set_key_enabled(&id, false).unwrap();

        rig.app.save_as_plugin("print(2)".into());
        let form = form_of(&mut rig);
        form.name = "Two".into();
        form.id = slug_id(&form.name);
        form.description = "D".into();
        install(&mut rig);
        let error = form_of(&mut rig).error.clone().unwrap();
        assert!(error.contains("disabled"), "{error}");
        let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
        assert!(!registry.keys().iter().find(|k| k.id == id).unwrap().enabled);
    }

    fn bindings() -> Vec<(String, String)> {
        [
            ("rx.camera.set", "camera-write"),
            ("rx.camera.upload", "camera-files"),
            ("rx.io.write", "fs-write"),
            ("rx.http.get", "net-http"),
            ("rx.app.set_theme", "app-control"),
        ]
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .to_vec()
    }

    #[test]
    fn ids_come_from_names() {
        assert_eq!(slug_id("Dynamic Range Scan!"), "local.dynamic-range-scan");
        assert_eq!(slug_id("  "), "local.plugin");
        assert_eq!(slug_id("Größe 2"), "local.gr-e-2");
        for name in ["Dynamic Range Scan!", "", "Größe 2", "--x--"] {
            let id = slug_id(name);
            let text = format!(
                "id = \"{id}\"\nname = \"n\"\nversion = \"0.1.0\"\nauthor = \"a\"\n\
                 description = \"d\"\nentry = \"main.lua\"\napi_version = \"*\"\n"
            );
            Manifest::from_toml(&text).unwrap_or_else(|e| panic!("{id}: {e}"));
        }
    }

    #[test]
    fn permissions_are_guessed_from_the_code() {
        let code = "local cam = rx.camera\ncam.set('Gain', 2)\n\
                    rx.http.get('https://api.example.com/v1?x=1')\nprint('http://Lab.local:8080/')";
        let guessed = guess(code, &bindings());
        assert_eq!(
            guessed,
            [
                Capability::CameraWrite,
                Capability::NetHttp {
                    hosts: vec!["lab.local".into(), "api.example.com".into()]
                },
            ]
        );
        assert!(guess("print(rx.camera.get('Gain'))", &bindings()).is_empty());
        assert!(guess("rx.camera.settings() my_rx.camera.set()", &bindings()).is_empty());
        let io = "local io = rx.io; io.write('/tmp/x', 1)";
        assert_eq!(
            guess(io, &bindings()),
            [Capability::FsWrite {
                scope: PathBuf::new()
            }]
        );
    }

    #[test]
    fn rows_and_capabilities() {
        let declared = [
            Capability::FsWrite {
                scope: "/tmp/a".into(),
            },
            Capability::FsWrite {
                scope: "/tmp/b".into(),
            },
            Capability::CameraWrite,
        ];
        let rows = rows(&declared);
        assert_eq!(rows.len(), Kind::ALL.len());
        let write = rows.iter().find(|r| r.kind == Kind::FsWrite).unwrap();
        assert!(write.on);
        assert_eq!(write.scope, "/tmp/a, /tmp/b");
        let mut expected = declared.to_vec();
        expected.rotate_left(2);
        assert_eq!(capabilities(&rows).unwrap(), expected);

        let mut rows = rows;
        rows.iter_mut()
            .find(|r| r.kind == Kind::NetHttp)
            .unwrap()
            .on = true;
        let error = capabilities(&rows).unwrap_err();
        assert!(error.contains("hosts"), "{error}");
    }
}

//! Installed plugins (#21). [`PluginRegistry`] knows nothing about the GUI, so headless mode can use
//! it too; the part of the app is at the end.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rx_plugin::grants::resolve;
use rx_plugin::{
    covers, fingerprint, key_id, package_digest, parse_public_key, public_key_text, signer_key,
    verify, KeySource, Manifest, Package, TrustError, TrustStore, TrustedKey, Verification,
    FACTORY_PUBLIC_KEY,
};
use rx_script::{
    Capability, Origin, PermissionGate, ScriptHandle, ScriptId, ScriptState, SpawnOptions,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::permissions::{AppPermissionGate, Grants};
use crate::actions::AppHook;
use crate::app::ExplorerApp;

const PLUGINS_FOLDER: &str = "plugins";
const RECORDS_FILE: &str = "plugins.json";
const TRUST_FILE: &str = "trusted-keys.json";
const REMOVED_FILE: &str = "removed-plugins.json";

/// What is remembered about an installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    enabled: bool,
    autostart: bool,
    /// Id of the key that signed it; `None` if it is unsigned.
    signer: Option<String>,
    /// Digest of the files that were installed, because unsigned ones can be changed as well.
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Stopped,
    Running(ScriptId),
    /// Why it ended or could not be started.
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Plugin {
    pub manifest: Manifest,
    /// Result of the last check (when the app starts, and before every run).
    pub signature: Verification,
    pub run: RunState,
    /// The last run since the app started, for its output.
    pub script: Option<ScriptId>,
    record: Record,
}

impl Plugin {
    pub fn enabled(&self) -> bool {
        self.record.enabled
    }

    pub fn autostart(&self) -> bool {
        self.record.autostart
    }

    fn may_run(&self, allow_unsigned: bool) -> bool {
        match self.signature {
            Verification::Trusted { .. } => true,
            Verification::Unsigned => allow_unsigned,
            _ => false,
        }
    }
}

/// What came of installing a package.
#[derive(Debug)]
pub enum Install {
    Installed(Box<Installed>),
    /// Signed by a key the user has not decided about: see [`PluginRegistry::trust_and_install`].
    NeedsTrust(Box<Untrusted>),
    /// Refused, because unsigned packages are not allowed.
    Unsigned,
    Invalid(String),
}

#[derive(Debug)]
pub struct Installed {
    /// With only those capabilities the user has not been asked about yet.
    pub manifest: Manifest,
}

/// A package whose signature is valid, but not by a trusted key.
#[derive(Debug)]
pub struct Untrusted {
    package: Package,
    pub key_id: String,
    pub fingerprint: String,
    public_key: String,
}

impl Untrusted {
    fn new(package: Package) -> Result<Self, String> {
        let key = signer_key(&package).map_err(|e| e.to_string())?;
        Ok(Self {
            key_id: key_id(&key),
            fingerprint: fingerprint(&key),
            public_key: public_key_text(&key),
            package,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        self.package.manifest()
    }
}

/// Everything needed to start a plugin.
pub struct Launch {
    pub source: String,
    pub origin: Origin,
    /// With absolute paths, for the permission gate.
    pub manifest: Manifest,
    pub options: SpawnOptions,
}

/// The plugins below one folder, which also holds the list of trusted keys:
/// `plugins/<id>/` (the unpacked packages), `plugins.json`, `removed-plugins.json`,
/// `trusted-keys.json` and `script-data/<id>/` (what the plugins write).
pub struct PluginRegistry {
    base: PathBuf,
    plugins: BTreeMap<String, Plugin>,
    /// Ids the user removed: bundled ones must not come back.
    removed: BTreeSet<String>,
    trust: TrustStore,
}

impl PluginRegistry {
    pub fn open(base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        let trust = load_trust(&base.join(TRUST_FILE)).unwrap_or_else(|e| {
            // Nothing is trusted then, not even what the user had disabled.
            log::warn!("cannot read the trusted plugin keys: {e}");
            TrustStore::default()
        });
        let removed = read_json(&base.join(REMOVED_FILE));
        let mut registry = Self {
            base,
            plugins: BTreeMap::new(),
            removed,
            trust,
        };
        let records: BTreeMap<String, Record> = read_json(&registry.base.join(RECORDS_FILE));
        for (id, record) in records {
            match registry.read(&id) {
                Ok(package) => {
                    let plugin = Plugin {
                        manifest: package.manifest().clone(),
                        signature: verify(&package, &registry.trust),
                        run: RunState::Stopped,
                        script: None,
                        record,
                    };
                    registry.plugins.insert(id, plugin);
                }
                Err(e) => log::warn!("plugin {id}: {e}"),
            }
        }
        registry
    }

    /// Sorted by id.
    pub fn plugins(&self) -> impl Iterator<Item = &Plugin> {
        self.plugins.values()
    }

    pub fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.plugins.get(id)
    }

    /// Installs or updates a plugin from a zip, or from a folder (for plugin developers).
    pub fn install(&mut self, path: &Path, allow_unsigned: bool, grants: &Grants) -> Install {
        match Package::load(path) {
            Ok(package) => self.install_package(package, allow_unsigned, grants),
            Err(e) => Install::Invalid(e.to_string()),
        }
    }

    /// The user trusts the key: remembers that and installs the package.
    pub fn trust_and_install(&mut self, untrusted: Untrusted, grants: &Grants) -> Install {
        let name = &untrusted.manifest().author;
        match self.trust_key(name, &untrusted.key_id, &untrusted.public_key) {
            Ok(()) => self.install_package(untrusted.package, false, grants),
            Err(e) => Install::Invalid(e),
        }
    }

    /// Trusts the key of plugins made on this computer, under [`local_key::NAME`]. Refuses if the
    /// user disabled it.
    ///
    /// [`local_key::NAME`]: super::local_key::NAME
    pub fn trust_local_key(&mut self, public_key: &str) -> Result<(), String> {
        let key = parse_public_key(public_key).map_err(|e| e.to_string())?;
        let id = key_id(&key);
        match self.trust.key(&id) {
            Some(key) if key.enabled => Ok(()),
            Some(key) => Err(format!(
                "the key “{}” ({id}) is disabled in Settings → Trusted keys",
                key.name
            )),
            None => self.trust_key(super::local_key::NAME, &id, public_key),
        }
    }

    /// Installs or updates a plugin made in the application and signed by the local key.
    pub fn install_made(&mut self, package: Package, grants: &Grants) -> Install {
        self.install_package(package, false, grants)
    }

    /// Factory and user keys.
    pub fn keys(&self) -> &[TrustedKey] {
        &self.trust.keys
    }

    /// Trusts the public key in a file, under the name of the file.
    pub fn add_key(&mut self, file: &Path) -> Result<(), String> {
        let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let key = parse_public_key(&text).map_err(|e| e.to_string())?;
        let id = key_id(&key);
        if self.trust.is_trusted(&id) {
            return Err(format!("the key {id} is already trusted"));
        }
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        self.trust_key(&name, &id, &text)
    }

    /// Adds a key, or enables it again.
    fn trust_key(&mut self, name: &str, id: &str, public_key: &str) -> Result<(), String> {
        self.change_trust(|trust| match trust.key(id) {
            Some(_) => trust.set_enabled(id, true),
            None => trust.trust(name, public_key).map(drop),
        })
    }

    /// Not for the factory key, which can only be disabled.
    pub fn remove_key(&mut self, id: &str) -> Result<(), String> {
        self.change_trust(|trust| trust.untrust(id))
    }

    pub fn set_key_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.change_trust(|trust| trust.set_enabled(id, enabled))
    }

    /// Saves the changed keys and checks the plugins against them.
    fn change_trust(
        &mut self,
        change: impl FnOnce(&mut TrustStore) -> Result<(), TrustError>,
    ) -> Result<(), String> {
        let mut trust = self.trust.clone();
        change(&mut trust)
            .and_then(|()| trust.save(self.base.join(TRUST_FILE)))
            .map_err(|e| e.to_string())?;
        self.trust = trust;
        let ids: Vec<String> = self.plugins.keys().cloned().collect();
        for id in ids {
            let signature = match self.read(&id) {
                Ok(package) => verify(&package, &self.trust),
                Err(e) => Verification::Invalid(e),
            };
            self.get_mut(&id)?.signature = signature;
        }
        Ok(())
    }

    fn install_package(
        &mut self,
        package: Package,
        allow_unsigned: bool,
        grants: &Grants,
    ) -> Install {
        let signature = verify(&package, &self.trust);
        match &signature {
            Verification::Trusted { .. } => {}
            Verification::Unsigned if allow_unsigned => {}
            Verification::Unsigned => return Install::Unsigned,
            Verification::UnknownKey { .. } => {
                return match Untrusted::new(package) {
                    Ok(untrusted) => Install::NeedsTrust(Box::new(untrusted)),
                    Err(e) => Install::Invalid(e),
                }
            }
            Verification::Invalid(e) => return Install::Invalid(e.clone()),
        }
        match self.store(package, signature, true, grants) {
            Ok(installed) => Install::Installed(Box::new(installed)),
            Err(e) => Install::Invalid(e),
        }
    }

    /// Writes a verified package. `enable` is for new plugins; updates keep their settings.
    fn store(
        &mut self,
        package: Package,
        signature: Verification,
        enable: bool,
        grants: &Grants,
    ) -> Result<Installed, String> {
        let manifest = package.manifest().clone();
        if !manifest.supports_this_version() {
            return Err(wrong_version(&manifest));
        }
        self.write(&package)
            .map_err(|e| format!("cannot write the plugin: {e}"))?;

        let id = manifest.id.clone();
        let signer = signer(&signature);
        let old = self.plugins.remove(&id);
        let mut ask = self.absolute(&manifest);
        match &old {
            Some(old) if old.record.signer == signer => {
                let before = self.absolute(&old.manifest).capabilities;
                ask.capabilities.retain(|new| {
                    !before
                        .iter()
                        .any(|old| covers(&resolve(old), &resolve(new)))
                });
                forget(grants, &id, &ask.capabilities);
            }
            // Whatever the user allowed, it was not to this author.
            _ => {
                grants.store().revoke_all(&id);
            }
        }
        grants.save();

        let (enabled, autostart) = match &old {
            Some(old) => (old.record.enabled, old.record.autostart),
            None => (enable, manifest.autostart),
        };
        let record = Record {
            enabled,
            autostart,
            signer,
            digest: digest(&package),
        };
        let plugin = Plugin {
            manifest,
            signature,
            script: old.as_ref().and_then(|old| old.script),
            run: old.map_or(RunState::Stopped, |old| old.run),
            record,
        };
        let was_removed = self.removed.remove(&id);
        self.plugins.insert(id, plugin);
        self.save()?;
        if was_removed {
            self.save_removed()?;
        }
        Ok(Installed { manifest: ask })
    }

    /// Deletes the plugin and its permissions, but not what it wrote. The host stops it before.
    pub fn remove(&mut self, id: &str, grants: &Grants) -> Result<(), String> {
        self.get_mut(id)?;
        self.removed.insert(id.into());
        self.save_removed()?;
        match fs::remove_dir_all(self.folder(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("cannot delete the plugin: {e}"))
            }
            _ => {}
        }
        self.plugins.remove(id);
        grants.store().revoke_all(id);
        grants.save();
        self.save()
    }

    /// Installs the packages shipped with the app that are new or newer. Only those signed with the
    /// factory key; they are disabled unless they are meant to start with the app.
    pub fn install_bundled(&mut self, folder: &Path, grants: &Grants) -> Vec<Installed> {
        let Ok(entries) = fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut zips: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        zips.retain(|path| path.extension().is_some_and(|e| e == "zip"));
        zips.sort();
        let mut installed = Vec::new();
        for path in zips {
            match self.install_bundled_zip(&path, grants) {
                Ok(new) => installed.extend(new),
                Err(e) => log::warn!("{} is not installed: {e}", path.display()),
            }
        }
        installed
    }

    fn install_bundled_zip(
        &mut self,
        path: &Path,
        grants: &Grants,
    ) -> Result<Option<Installed>, String> {
        let package = Package::load_zip(path).map_err(|e| e.to_string())?;
        let manifest = package.manifest();
        let installed = self.plugin(&manifest.id);
        if self.removed.contains(&manifest.id) {
            return Ok(None);
        }
        if installed.is_some_and(|old| old.manifest.version >= manifest.version) {
            return Ok(None);
        }
        let signature = verify(&package, &self.trust);
        let key = signer(&signature).and_then(|id| self.trust.key(&id));
        if key.is_none_or(|key| key.source != KeySource::Factory) {
            return Err("not signed with the factory key".into());
        }
        let enable = manifest.autostart;
        self.store(package, signature, enable, grants).map(Some)
    }

    /// Disabled plugins cannot be started; the host stops them if they are running.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.get_mut(id)?.record.enabled = enabled;
        self.save()
    }

    /// Whether the plugin starts with the app.
    pub fn set_autostart(&mut self, id: &str, autostart: bool) -> Result<(), String> {
        self.get_mut(id)?.record.autostart = autostart;
        self.save()
    }

    /// Ids of the plugins to start with the app, in this order.
    pub fn autostart(&self) -> Vec<String> {
        self.plugins
            .iter()
            .filter(|(_, plugin)| plugin.enabled() && plugin.autostart())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Checks the installed files again and returns what to run. Call [`started`](Self::started)
    /// with the script.
    pub fn load(&mut self, id: &str, allow_unsigned: bool) -> Result<Launch, String> {
        let plugin = self.get_mut(id)?;
        if !plugin.enabled() {
            return Err(format!("plugin {id} is disabled"));
        }
        if let RunState::Running(_) = plugin.run {
            return Err(format!("plugin {id} is already running"));
        }
        let launch = self.check(id, allow_unsigned);
        if let Err(e) = &launch {
            self.get_mut(id)?.run = RunState::Failed(e.clone());
        }
        launch
    }

    fn check(&mut self, id: &str, allow_unsigned: bool) -> Result<Launch, String> {
        let package = self.read(id)?;
        let signature = verify(&package, &self.trust);
        let plugin = self.get_mut(id)?;
        plugin.signature = signature.clone();
        let name = match &signature {
            // Authors choose their names, so a name alone could be anyone's.
            Verification::Trusted { key_id, name } => Some(format!("{name} (key {key_id})")),
            Verification::Unsigned if plugin.record.signer.is_some() => {
                return Err("the signature of the plugin was removed".into())
            }
            Verification::Unsigned if allow_unsigned => None,
            Verification::Unsigned => return Err("unsigned plugins are not allowed".into()),
            Verification::UnknownKey { key_id } => {
                return Err(format!("the plugin's key {key_id} is not trusted"))
            }
            Verification::Invalid(e) => return Err(format!("the plugin was changed: {e}")),
        };
        if signer(&signature) != plugin.record.signer || digest(&package) != plugin.record.digest {
            return Err("the plugin was changed after it was installed".into());
        }
        let manifest = package.manifest();
        if !manifest.supports_this_version() {
            return Err(wrong_version(manifest));
        }
        let source = package.file(&manifest.entry).unwrap_or_default();
        let source = String::from_utf8(source.to_vec())
            .map_err(|_| format!("{} is not UTF-8", manifest.entry))?;
        Ok(Launch {
            source,
            origin: Origin::Plugin {
                id: id.into(),
                signer: name,
            },
            options: SpawnOptions {
                name: Some(manifest.name.clone()),
                data_dir: Some(self.data_dir(id)),
                ..Default::default()
            },
            manifest: self.absolute(manifest),
        })
    }

    pub fn started(&mut self, id: &str, script: ScriptId) {
        if let Some(plugin) = self.plugins.get_mut(id) {
            plugin.run = RunState::Running(script);
            plugin.script = Some(script);
        }
    }

    /// Takes over the states of the scripts. Returns the plugins that ended, with their error.
    pub fn update(
        &mut self,
        state: impl Fn(ScriptId) -> Option<ScriptState>,
    ) -> Vec<(String, Option<String>)> {
        let mut ended = Vec::new();
        for (id, plugin) in &mut self.plugins {
            let RunState::Running(script) = plugin.run else {
                continue;
            };
            let error = match state(script) {
                Some(ScriptState::Running) => continue,
                Some(ScriptState::Failed(error)) => Some(error),
                Some(ScriptState::Finished | ScriptState::Stopped) | None => None,
            };
            plugin.run = match &error {
                Some(error) => RunState::Failed(error.clone()),
                None => RunState::Stopped,
            };
            ended.push((id.clone(), error));
        }
        ended
    }

    /// The plugin's own folder, `rx.io.data_dir()`. Outside the package, which must not change.
    fn data_dir(&self, id: &str) -> PathBuf {
        self.base.join(rx_script::DATA_FOLDER).join(id)
    }

    /// What the plugin declares, as the permission gate sees it.
    pub fn capabilities(&self, plugin: &Plugin) -> Vec<Capability> {
        let declared = self.absolute(&plugin.manifest).capabilities;
        declared.iter().map(resolve).collect()
    }

    /// Relative paths in the capabilities are meant to be in the plugin's data folder.
    fn absolute(&self, manifest: &Manifest) -> Manifest {
        let mut manifest = manifest.clone();
        let dir = self.data_dir(&manifest.id);
        for capability in &mut manifest.capabilities {
            if let Capability::FsRead { scope } | Capability::FsWrite { scope } = capability {
                *scope = dir.join(&*scope);
            }
        }
        manifest
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Plugin, String> {
        self.plugins
            .get_mut(id)
            .ok_or_else(|| format!("plugin {id} is not installed"))
    }

    /// Where the plugin's package is.
    pub fn folder(&self, id: &str) -> PathBuf {
        self.base.join(PLUGINS_FOLDER).join(id)
    }

    fn read(&self, id: &str) -> Result<Package, String> {
        let package = Package::from_dir(self.folder(id)).map_err(|e| e.to_string())?;
        if package.manifest().id != id {
            return Err("the plugin was changed: it has another id".into());
        }
        Ok(package)
    }

    /// Replaces the plugin's folder as a whole.
    fn write(&self, package: &Package) -> std::io::Result<()> {
        let id = &package.manifest().id;
        let folder = self.folder(id);
        // Ids do not start with a dot.
        let (new, old) = (
            self.folder(&format!(".new-{id}")),
            self.folder(&format!(".old-{id}")),
        );
        for leftover in [&new, &old] {
            if leftover.exists() {
                fs::remove_dir_all(leftover)?;
            }
        }
        for (path, data) in package.files() {
            let file = new.join(path);
            if let Some(dir) = file.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(file, data)?;
        }
        if folder.exists() {
            fs::rename(&folder, &old)?;
        }
        fs::rename(&new, &folder)?;
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        let records: BTreeMap<&String, &Record> = self
            .plugins
            .iter()
            .map(|(id, plugin)| (id, &plugin.record))
            .collect();
        write_json(&self.base.join(RECORDS_FILE), &records)
    }

    fn save_removed(&self) -> Result<(), String> {
        write_json(&self.base.join(REMOVED_FILE), &self.removed)
    }
}

/// The trusted keys; at first only the factory key.
fn load_trust(file: &Path) -> Result<TrustStore, rx_plugin::TrustError> {
    if file.exists() {
        return TrustStore::load_with_factory(file, FACTORY_PUBLIC_KEY);
    }
    let trust = TrustStore::factory_default()?;
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    trust.save(file)?;
    Ok(trust)
}

/// Empty if the file does not exist or cannot be read.
fn read_json<T: DeserializeOwned + Default>(file: &Path) -> T {
    let read = match fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).map_err(std::io::Error::from),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    };
    read.unwrap_or_else(|e| {
        log::warn!("cannot read {}: {e}", file.display());
        T::default()
    })
}

fn write_json(file: &Path, value: &impl Serialize) -> Result<(), String> {
    let temp = file.with_extension("tmp");
    serde_json::to_string_pretty(value)
        .map_err(std::io::Error::from)
        .and_then(|text| fs::write(&temp, text))
        .and_then(|()| fs::rename(&temp, file))
        .map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// Forgets decisions that would answer for these capabilities, so the user is asked.
fn forget(grants: &Grants, id: &str, capabilities: &[Capability]) {
    let mut store = grants.store();
    let decided: Vec<Capability> = store
        .grants(id)
        .iter()
        .map(|grant| grant.capability.clone())
        .filter(|grant| capabilities.iter().any(|c| covers(grant, &resolve(c))))
        .collect();
    for capability in decided {
        store.revoke(id, &capability);
    }
}

fn signer(signature: &Verification) -> Option<String> {
    match signature {
        Verification::Trusted { key_id, .. } => Some(key_id.clone()),
        _ => None,
    }
}

fn digest(package: &Package) -> String {
    let digest = package_digest(package);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn wrong_version(manifest: &Manifest) -> String {
    format!(
        "the plugin needs version {} of racs-explorer",
        manifest.api_version
    )
}

/// The plugin part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    /// `None` until the app has started, or without a user data directory.
    pub registry: Option<PluginRegistry>,
    /// To be started in the first frame.
    waiting: Vec<String>,
}

impl State {
    pub fn registry(&mut self) -> Result<&mut PluginRegistry, String> {
        self.registry
            .as_mut()
            .ok_or_else(|| "there is no folder for plugins".into())
    }
}

impl ExplorerApp {
    /// Opens the plugins below `base`, installs the `bundled` ones, and starts in the first frame
    /// those that start with the app, and `also`.
    pub(crate) fn open_plugins(&mut self, base: PathBuf, bundled: Option<&Path>, also: &[String]) {
        let mut registry = PluginRegistry::open(base);
        let grants = &self.scripting.permissions.grants;
        let installed = bundled.map(|folder| registry.install_bundled(folder, grants));
        let mut waiting = registry.autostart();
        for id in also {
            if !waiting.contains(id) {
                waiting.push(id.clone());
            }
        }
        self.scripting.plugins = State {
            registry: Some(registry),
            waiting,
        };
        for plugin in installed.into_iter().flatten() {
            self.plugin_installed(&plugin.manifest);
        }
    }

    pub(crate) fn plugin_installed(&mut self, manifest: &Manifest) {
        let Manifest { id, version, .. } = manifest;
        self.log_line(format!("Plugin {id} {version} installed"));
        self.hooks.emit(AppHook::PluginInstalled {
            id: id.clone(),
            version: version.to_string(),
        });
    }

    pub(crate) fn start_plugin(&mut self, id: &str) -> Result<(), String> {
        let allow_unsigned = self.unsigned_plugins_allowed();
        let grants = self.state.cli.grant.clone();
        let host = &mut self.scripting;
        let launch = host.plugins.registry()?.load(id, allow_unsigned)?;
        let gate: Arc<dyn PermissionGate> = if host.headless {
            // Nobody can be asked: what was granted before, plus `--grant`.
            let stored = host.permissions.grants.clone();
            Arc::new(AppPermissionGate::headless(grants).with_stored(stored, id))
        } else {
            host.gate_for(&launch.origin, Some(&launch.manifest))
        };
        let script = host.spawn(launch.source, launch.origin, gate, launch.options);
        host.plugins.registry()?.started(id, script);
        self.hooks.emit(AppHook::PluginStarted { id: id.into() });
        Ok(())
    }

    fn unsigned_plugins_allowed(&self) -> bool {
        self.state.prefs.scripting_allow_unsigned || self.state.cli.allow_unsigned
    }

    /// Stops the running plugins that could not be started anymore, after the trusted keys or
    /// "Allow unsigned scripts" changed.
    pub(crate) fn stop_untrusted_plugins(&mut self) {
        let allow_unsigned = self.unsigned_plugins_allowed();
        let registry = self.scripting.plugins.registry.iter();
        let stop: Vec<String> = registry
            .flat_map(|registry| registry.plugins())
            .filter(|plugin| !plugin.may_run(allow_unsigned))
            .map(|plugin| plugin.manifest.id.clone())
            .collect();
        for id in stop {
            self.stop_plugin(&id);
        }
    }

    pub(crate) fn remove_plugin(&mut self, id: &str) -> Result<(), String> {
        self.stop_plugin(id);
        let host = &mut self.scripting;
        let registry = host.plugins.registry()?;
        let run = registry.plugin(id).map(|plugin| plugin.run.clone());
        registry.remove(id, &host.permissions.grants)?;
        self.log_line(format!("Plugin {id} removed"));
        if let Some(RunState::Running(_)) = run {
            // `tick` does not know it anymore.
            let (id, error) = (id.into(), None);
            self.hooks.emit(AppHook::PluginStopped { id, error });
        }
        Ok(())
    }

    /// How many of these plugins run, and how many failed (headless mode waits for them).
    pub(crate) fn plugins_running(&self, ids: &[String]) -> (usize, usize) {
        let Some(registry) = &self.scripting.plugins.registry else {
            return (0, 0);
        };
        let runs = ids
            .iter()
            .filter_map(|id| registry.plugin(id))
            .map(|p| &p.run);
        runs.fold((0, 0), |(running, failed), run| match run {
            RunState::Running(_) => (running + 1, failed),
            RunState::Failed(_) => (running, failed + 1),
            _ => (running, failed),
        })
    }

    /// Plugins still waiting for their first frame.
    pub(crate) fn plugins_waiting(&self) -> usize {
        self.scripting.plugins.waiting.len()
    }

    /// Asks the plugin to stop; `plugin_stopped` follows.
    pub(crate) fn stop_plugin(&mut self, id: &str) {
        let registry = self.scripting.plugins.registry.as_ref();
        let plugin = registry.and_then(|r| r.plugin(id));
        if let Some(RunState::Running(script)) = plugin.map(|p| &p.run) {
            self.scripting.stop(*script);
        }
    }
}

/// Once per frame: starts the plugins that start with the app, and notices those that ended.
pub fn tick(app: &mut ExplorerApp) {
    for id in std::mem::take(&mut app.scripting.plugins.waiting) {
        if let Err(e) = app.start_plugin(&id) {
            app.log_line(format!("Plugin {id} not started: {e}"));
        }
    }
    let host = &mut app.scripting;
    let Some(registry) = &mut host.plugins.registry else {
        return;
    };
    let script = |id| host.scripts.iter().find(|s| s.info().id == id);
    for plugin in registry.plugins().filter(|p| !p.enabled()) {
        if let RunState::Running(id) = plugin.run {
            script(id).inspect(|s| s.stop());
        }
    }
    for (id, error) in registry.update(|id| script(id).map(ScriptHandle::state)) {
        app.hooks.emit(AppHook::PluginStopped { id, error });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use rx_plugin::{sign, Decision, KeyPair, SIGNATURE_FILE};

    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::test_rig::ScriptRig;

    pub const ID: &str = "dev.example.test";
    pub const CAMERA: &str = "{ kind = 'camera-write' }";
    const DATA: &str = "{ kind = 'fs-write', scope = 'data' }";

    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let name = format!(
                "rx-app-plugins-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let dir = std::env::temp_dir().join(name);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn registry(&self) -> PluginRegistry {
            PluginRegistry::open(self.0.join("app"))
        }

        /// Writes a zip to install.
        pub fn zip(&self, package: &Package) -> PathBuf {
            let path = self.0.join("plugin.zip");
            fs::write(&path, package.pack().unwrap()).unwrap();
            path
        }

        fn installed(&self, id: &str, file: &str) -> PathBuf {
            self.0.join("app/plugins").join(id).join(file)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn package(id: &str, version: &str, capabilities: &str, key: Option<&KeyPair>) -> Package {
        let manifest = format!(
            "id = '{id}'\nname = 'Test'\nversion = '{version}'\nauthor = 'Tests'\n\
             description = 'Test'\nentry = 'main.lua'\napi_version = '*'\nautostart = true\n\
             capabilities = [{capabilities}]"
        );
        let files = BTreeMap::from([
            ("manifest.toml".to_string(), manifest.into_bytes()),
            ("main.lua".to_string(), b"print('hi')".to_vec()),
        ]);
        let mut package = Package::from_files(files).unwrap();
        if let Some(key) = key {
            let signature = sign(&package, key.signing_key());
            package
                .insert_file(SIGNATURE_FILE, signature.into_bytes())
                .unwrap();
        }
        package
    }

    fn trusting(dir: &TempDir, key: &KeyPair) -> PluginRegistry {
        let mut registry = dir.registry();
        registry.trust.trust("Tests", &key.public_text()).unwrap();
        let file = registry.base.join(TRUST_FILE);
        registry.trust.save(file).unwrap();
        registry
    }

    /// Installs a package and returns the capabilities to ask about.
    fn install(
        registry: &mut PluginRegistry,
        package: Package,
        allow_unsigned: bool,
        grants: &Grants,
    ) -> Vec<Capability> {
        match registry.install_package(package, allow_unsigned, grants) {
            Install::Installed(installed) => installed.manifest.capabilities,
            other => panic!("not installed: {other:?}"),
        }
    }

    #[test]
    fn signed_plugins_are_installed_and_stay_installed() {
        let (dir, key, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let mut registry = trusting(&dir, &key);
        let zip = dir.zip(&package(ID, "1.0.0", DATA, Some(&key)));
        let Install::Installed(installed) = registry.install(&zip, false, &grants) else {
            panic!("not installed");
        };
        let data = dir.0.join("app/script-data").join(ID);
        let scope = data.join("data");
        let absolute = [Capability::FsWrite { scope }];
        assert_eq!(installed.manifest.capabilities, absolute);

        let mut registry = dir.registry();
        let plugin = registry.plugin(ID).unwrap();
        assert!(plugin.enabled() && plugin.autostart());
        assert!(matches!(plugin.signature, Verification::Trusted { .. }));
        let launch = registry.load(ID, false).ok().unwrap();
        assert_eq!(launch.source, "print('hi')");
        assert_eq!(launch.manifest.capabilities, absolute);
        assert_eq!(launch.options.data_dir, Some(data));
    }

    #[test]
    fn unknown_keys_need_the_users_trust() {
        let (dir, key, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let mut registry = dir.registry();
        let new = package(ID, "1.0.0", "", Some(&key));
        let outcome = registry.install_package(new.clone(), true, &grants);
        let Install::NeedsTrust(untrusted) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(untrusted.key_id, rx_plugin::key_id(key.public_key()));
        assert_eq!(untrusted.fingerprint, fingerprint(key.public_key()));
        assert!(registry.plugin(ID).is_none());

        let outcome = registry.trust_and_install(*untrusted, &grants);
        assert!(matches!(outcome, Install::Installed(_)), "{outcome:?}");
        // The key is remembered.
        install(&mut dir.registry(), new, false, &grants);
    }

    #[test]
    fn unsigned_plugins_need_the_preference() {
        let (dir, grants) = (TempDir::new(), Grants::default());
        let mut registry = dir.registry();
        let new = || package(ID, "1.0.0", "", None);
        let outcome = registry.install_package(new(), false, &grants);
        assert!(matches!(outcome, Install::Unsigned), "{outcome:?}");

        install(&mut registry, new(), true, &grants);
        assert!(registry.load(ID, false).is_err());
        assert!(registry.load(ID, true).is_ok());
        // Nothing but the digest protects it.
        fs::write(dir.installed(ID, "main.lua"), "print('ho')").unwrap();
        assert!(registry.load(ID, true).is_err());
    }

    #[test]
    fn changed_packages_are_not_installed() {
        let (dir, key) = (TempDir::new(), KeyPair::generate());
        let mut registry = trusting(&dir, &key);
        let mut changed = package(ID, "1.0.0", "", Some(&key));
        changed.insert_file("main.lua", b"evil()".to_vec()).unwrap();
        let outcome = registry.install_package(changed, true, &Grants::default());
        assert!(matches!(outcome, Install::Invalid(_)), "{outcome:?}");
    }

    #[test]
    fn changes_on_disk_are_noticed_before_every_run() {
        let (dir, key, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let mut registry = trusting(&dir, &key);
        let new = || package(ID, "1.0.0", "", Some(&key));

        install(&mut registry, new(), false, &grants);
        assert!(registry.load(ID, false).is_ok());
        fs::write(dir.installed(ID, "main.lua"), "evil()").unwrap();
        let error = registry.load(ID, true).err().unwrap();
        assert!(error.contains("changed"), "{error}");
        let failed = RunState::Failed(error);
        assert_eq!(registry.plugin(ID).unwrap().run, failed);

        // Also not by making it an unsigned one.
        install(&mut registry, new(), false, &grants);
        fs::remove_file(dir.installed(ID, SIGNATURE_FILE)).unwrap();
        assert!(registry.load(ID, true).is_err());
    }

    #[test]
    fn updates_keep_grants_but_ask_about_new_capabilities() {
        let (dir, key, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let other = KeyPair::generate();
        let mut registry = trusting(&dir, &key);
        registry.trust.trust("Other", &other.public_text()).unwrap();
        let count = || grants.store().grants(ID).len();
        let mut update = |version: &str, capabilities: &str, key: &KeyPair| {
            let new = package(ID, version, capabilities, Some(key));
            install(&mut registry, new, false, &grants)
        };

        assert_eq!(update("1.0.0", CAMERA, &key), [Capability::CameraWrite]);
        let allow = |capability| {
            let mut store = grants.store();
            store.record(ID, capability, Decision::Allow, None);
        };
        allow(Capability::CameraWrite);
        assert_eq!(update("1.1.0", CAMERA, &key), []);
        assert_eq!(count(), 1);

        let added = "{ kind = 'process' }";
        let both = format!("{CAMERA}, {added}");
        assert_eq!(update("1.2.0", &both, &key), [Capability::Process]);
        assert_eq!(count(), 1);

        // Dropped and added again: what was allowed long ago does not count.
        assert_eq!(update("1.3.0", added, &key), []);
        assert_eq!(update("1.4.0", &both, &key), [Capability::CameraWrite]);
        assert_eq!(count(), 0);

        allow(Capability::CameraWrite);
        assert_eq!(update("1.5.0", &both, &other).len(), 2);
        assert_eq!(count(), 0);
    }

    #[test]
    fn autostart_is_sorted_and_only_for_enabled_plugins() {
        let (dir, key, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let mut registry = trusting(&dir, &key);
        for id in ["c.x", "a.x", "d.x", "b.x"] {
            let new = package(id, "1.0.0", "", Some(&key));
            install(&mut registry, new, false, &grants);
        }
        registry.set_enabled("b.x", false).unwrap();
        registry.set_autostart("d.x", false).unwrap();
        assert!(registry.load("b.x", false).is_err());
        // Updates do not enable it again.
        let new = package("b.x", "2.0.0", "", Some(&key));
        install(&mut registry, new, false, &grants);

        let mut registry = dir.registry();
        assert_eq!(registry.autostart(), ["a.x", "c.x"]);
        registry.set_enabled("b.x", true).unwrap();
        assert!(registry.load("b.x", false).is_ok());
        assert_eq!(registry.autostart(), ["a.x", "b.x", "c.x"]);
    }

    #[test]
    fn only_newer_bundled_plugins_of_the_factory_are_installed() {
        let (dir, factory, grants) = (TempDir::new(), KeyPair::generate(), Grants::default());
        let user = KeyPair::generate();
        let mut registry = dir.registry();
        registry.trust = TrustStore::with_factory(&factory.public_text()).unwrap();
        registry.trust.trust("User", &user.public_text()).unwrap();
        let bundled = dir.0.join("bundled");
        fs::create_dir_all(&bundled).unwrap();
        for (id, key) in [
            ("a.factory", Some(&factory)),
            ("b.user", Some(&user)),
            ("c.unsigned", None),
        ] {
            let zip = package(id, "1.0.0", "", key).pack().unwrap();
            fs::write(bundled.join(format!("{id}.zip")), zip).unwrap();
        }
        let mut install = || {
            let installed = registry.install_bundled(&bundled, &grants);
            let versions = installed.iter().map(|i| i.manifest.version.to_string());
            versions.collect::<Vec<_>>()
        };
        assert_eq!(install(), ["1.0.0"]);
        assert!(install().is_empty());
        let newer = package("a.factory", "1.0.1", "", Some(&factory));
        fs::write(bundled.join("a.factory.zip"), newer.pack().unwrap()).unwrap();
        assert_eq!(install(), ["1.0.1"]);
        assert_eq!(registry.autostart(), ["a.factory"]);

        // A removed one only comes back when the user installs it.
        registry.remove("a.factory", &grants).unwrap();
        let mut registry = dir.registry();
        registry.trust = TrustStore::with_factory(&factory.public_text()).unwrap();
        assert!(registry.install_bundled(&bundled, &grants).is_empty());
        let zip = bundled.join("a.factory.zip");
        let outcome = registry.install(&zip, false, &grants);
        assert!(matches!(outcome, Install::Installed(_)), "{outcome:?}");
        assert!(dir.registry().removed.is_empty());
    }

    pub fn rig(dir: &TempDir) -> ScriptRig {
        let mut rig = ScriptRig::new();
        rig.app.state.prefs.scripting_allow_unsigned = true;
        rig.app.open_plugins(dir.0.join("app"), None, &[]);
        rig
    }

    pub fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
            rig.frame();
        }
    }

    pub fn run_state(rig: &ScriptRig, id: &str) -> RunState {
        let registry = rig.app.scripting.plugins.registry.as_ref().unwrap();
        registry.plugin(id).unwrap().run.clone()
    }

    #[test]
    fn plugins_start_with_the_app_in_order_and_may_crash() {
        let dir = TempDir::new();
        let mut registry = dir.registry();
        for (id, source) in [
            ("b.crash", "error('boom')"),
            ("a.wait", "rx.sleep(1e6)"),
            ("c.wait", "rx.sleep(1e6)"),
        ] {
            let mut new = package(id, "1.0.0", "", None);
            new.insert_file("main.lua", source.into()).unwrap();
            install(&mut registry, new, true, &Grants::default());
        }
        let mut rig = rig(&dir);
        rig.frame();
        let started: Vec<_> = rig
            .seen
            .iter()
            .filter_map(|hook| match hook {
                AppHook::PluginStarted { id } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(started, ["a.wait", "b.crash", "c.wait"]);

        rig.wait_hook("plugin_stopped", Duration::from_secs(20));
        assert!(matches!(run_state(&rig, "b.crash"), RunState::Failed(e) if e.contains("boom")));
        assert!(matches!(run_state(&rig, "a.wait"), RunState::Running(_)));

        rig.app.stop_plugin("a.wait");
        let registry = rig.app.scripting.plugins.registry().unwrap();
        registry.set_enabled("c.wait", false).unwrap();
        for id in ["a.wait", "c.wait"] {
            wait(&mut rig, "stop", |rig| {
                run_state(rig, id) == RunState::Stopped
            });
        }
    }

    #[test]
    fn headless_plugins_get_command_line_grants_and_are_never_asked() {
        let dir = TempDir::new();
        let mut registry = dir.registry();
        let source = "local ok, e = pcall(rx.camera.set, 'Width', 10)\n\
                      if tostring(e):find('permission denied') then error(e) end";
        for id in ["a.granted", "b.denied"] {
            let mut new = package(id, "1.0.0", CAMERA, None);
            new.insert_file("main.lua", source.into()).unwrap();
            install(&mut registry, new, true, &Grants::default());
        }
        let mut rig = rig(&dir);
        rig.app.scripting.headless = true;
        // Started by hand below.
        rig.app.scripting.plugins.waiting.clear();

        rig.app.state.cli.grant = vec![Capability::CameraWrite];
        rig.app.start_plugin("a.granted").unwrap();
        wait(&mut rig, "end", |rig| {
            !matches!(run_state(rig, "a.granted"), RunState::Running(_))
        });
        assert_eq!(run_state(&rig, "a.granted"), RunState::Stopped);

        rig.app.state.cli.grant.clear();
        let asked = Instant::now();
        rig.app.start_plugin("b.denied").unwrap();
        wait(&mut rig, "end", |rig| {
            !matches!(run_state(rig, "b.denied"), RunState::Running(_))
        });
        assert!(
            matches!(run_state(&rig, "b.denied"), RunState::Failed(e) if e.contains("permission denied")),
            "{:?}",
            run_state(&rig, "b.denied")
        );
        assert!(
            asked.elapsed() < Duration::from_secs(10),
            "it waited for an answer"
        );
    }

    #[test]
    fn the_example_plugins_work() {
        let dir = TempDir::new();
        let mut rig = rig(&dir);
        rig.open_fake();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
        let stats = "dev.javerik.racs.snapshot-stats";
        let logger = "dev.javerik.racs.profile-logger";
        for folder in ["snapshot-stats", "profile-logger"] {
            rig.app.install_plugin(&examples.join(folder));
        }
        rig.app.scripting.permissions.grants.store().record(
            stats,
            Capability::CameraWrite,
            Decision::Allow,
            None,
        );

        rig.app.start_plugin(stats).unwrap();
        wait(&mut rig, "window", |rig| {
            !rig.app.scripting.ui.windows().is_empty()
        });

        rig.app.start_plugin(logger).unwrap();
        rig.dispatch(AppAction::StartLive).unwrap();
        let csv = dir.0.join("app/script-data").join(logger);
        let csv = csv.join("profile.csv");
        wait(&mut rig, "CSV line", |rig| {
            assert!(matches!(run_state(rig, logger), RunState::Running(_)));
            fs::read_to_string(&csv).is_ok_and(|text| text.contains('\n'))
        });
    }
}

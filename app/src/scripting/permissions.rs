//! Permissions of scripts (#18): the gate scripts ask on their own thread, and the approval dialog.

use std::path::PathBuf;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rx_plugin::grants::resolve;
use rx_plugin::{covers, Decision, GrantError, GrantStore, Manifest, LOCAL_SCRIPTS};
use rx_script::{
    Capability, Denied, Origin, PermissionGate, ScriptHandle, ScriptId, ScriptInfo, ScriptState,
};

use crate::app::ExplorerApp;

/// An unanswered prompt counts as denied after this time.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Grantee of scripts written by AI agents. No plugin id, because those contain a dot.
const AGENTS: &str = "agents";

/// The grant store, shared by the GUI and the gates on the script threads.
#[derive(Default)]
pub struct Grants {
    store: Mutex<GrantStore>,
    /// Where decisions are saved. Not held together with `store` during I/O.
    file: Mutex<Option<PathBuf>>,
}

impl Grants {
    /// Loads the decisions saved in `file` and saves new ones there.
    pub fn open(&self, file: PathBuf) -> Result<(), GrantError> {
        let loaded = GrantStore::load(&file);
        *lock(&self.file) = Some(file);
        *self.store() = loaded?;
        Ok(())
    }

    /// To list and revoke grants. Call [`save`](Self::save) after changes, without this guard.
    pub fn store(&self) -> MutexGuard<'_, GrantStore> {
        lock(&self.store)
    }

    pub fn save(&self) {
        let file = lock(&self.file);
        let store = self.store().clone();
        if let Some(Err(e)) = file.as_ref().map(|file| store.save(file)) {
            log::warn!("cannot save the script permissions: {e}");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Until this run of the script ends.
    AllowOnce,
    AllowAlways,
    Deny,
}

/// A question to the user. The script waits until it is answered or dropped (which denies).
pub struct Prompt {
    pub script: ScriptInfo,
    /// Name in the manifest.
    pub plugin: Option<String>,
    /// What an answer is about: for plugins the capability as declared in the manifest.
    pub capability: Capability,
    /// What the script wants to do now.
    pub requested: Capability,
    asked: Instant,
    reply: SyncSender<Answer>,
}

impl Prompt {
    pub fn answer(self, answer: Answer) {
        let _ = self.reply.try_send(answer);
    }
}

/// Sends prompts to whoever answers them.
#[derive(Clone)]
pub struct Prompter {
    prompts: Sender<Prompt>,
    /// Called after a prompt was sent, e.g. to request a repaint.
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Prompter {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> (Self, Receiver<Prompt>) {
        let (prompts, incoming) = channel();
        let wake = Arc::new(wake);
        (Self { prompts, wake }, incoming)
    }
}

/// Allows what the user granted and asks about the rest.
pub struct AppPermissionGate {
    /// Whose decisions in `grants` count: a plugin id or [`LOCAL_SCRIPTS`].
    grantee: String,
    plugin: Option<String>,
    /// The capabilities in the manifest; `None` for scripts without one.
    declared: Option<Vec<Capability>>,
    /// Allowed without a decision of the user (`--grant`).
    preset: Vec<Capability>,
    grants: Arc<Grants>,
    /// `None`: never ask.
    prompter: Option<Prompter>,
}

impl AppPermissionGate {
    /// A plugin may use what its manifest declares and the user grants; without a manifest it may
    /// use nothing. Other scripts may use everything the user grants.
    pub fn new(
        origin: &Origin,
        manifest: Option<&Manifest>,
        grants: Arc<Grants>,
        prompter: Prompter,
    ) -> Self {
        let (grantee, declared) = match origin {
            Origin::Plugin { id, .. } => {
                let declared = manifest.map(|m| m.capabilities.clone());
                (id.as_str(), Some(declared.unwrap_or_default()))
            }
            Origin::Console | Origin::Editor | Origin::File(_) => (LOCAL_SCRIPTS, None),
            // What the user allowed for their own scripts does not count for agents.
            Origin::Agent { .. } => (AGENTS, None),
        };
        Self {
            grantee: grantee.into(),
            plugin: manifest.map(|m| m.name.clone()),
            declared,
            preset: Vec::new(),
            grants,
            prompter: Some(prompter),
        }
    }

    /// Never asks: only `grants` are allowed, and with [`with_stored`](Self::with_stored) what the
    /// user decided earlier.
    pub fn headless(grants: Vec<Capability>) -> Self {
        Self {
            grantee: LOCAL_SCRIPTS.into(),
            plugin: None,
            declared: None,
            preset: grants.iter().map(resolve).collect(),
            grants: Arc::default(),
            prompter: None,
        }
    }

    /// Also uses the decisions stored for `grantee` (a plugin id or [`LOCAL_SCRIPTS`]).
    pub fn with_stored(mut self, grants: Arc<Grants>, grantee: &str) -> Self {
        self.grants = grants;
        self.grantee = grantee.into();
        self
    }

    /// Runs on the script thread and waits for the user.
    fn decide(&self, script: &ScriptInfo, requested: &Capability) -> Result<(), &'static str> {
        let requested = real(requested);
        if self.preset.iter().any(|preset| covers(preset, &requested)) {
            return Ok(());
        }
        // The user decides about a declared capability as a whole, not about every file in it.
        let capability = match &self.declared {
            None => requested.clone(),
            Some(declared) => declared
                .iter()
                .map(resolve)
                .find(|declared| covers(declared, &requested))
                .ok_or("not declared in the plugin's manifest")?,
        };
        let stored = self
            .grants
            .store()
            .decision(&self.grantee, script.id, &requested);
        match stored {
            Some(Decision::Allow) => return Ok(()),
            Some(Decision::Deny) => return Err("denied by the user"),
            None => {}
        }

        let prompter = self.prompter.as_ref().ok_or("not granted")?;
        let (reply, answer) = sync_channel(1);
        let prompt = Prompt {
            script: script.clone(),
            plugin: self.plugin.clone(),
            capability: capability.clone(),
            requested,
            asked: Instant::now(),
            reply,
        };
        if prompter.prompts.send(prompt).is_err() {
            return Err("nobody can be asked");
        }
        (prompter.wake)();
        let answer = answer
            .recv_timeout(PROMPT_TIMEOUT)
            .map_err(|_| "the user did not answer")?;

        let (decision, always) = match answer {
            Answer::AllowOnce => (Decision::Allow, false),
            Answer::AllowAlways => (Decision::Allow, true),
            // Other scripts must not be denied things because of this one.
            Answer::Deny => (Decision::Deny, self.declared.is_some()),
        };
        let run = (!always).then_some(script.id);
        self.grants
            .store()
            .record(&self.grantee, capability, decision, run);
        if always {
            self.grants.save();
        }
        match decision {
            Decision::Allow => Ok(()),
            Decision::Deny => Err("denied by the user"),
        }
    }
}

impl PermissionGate for AppPermissionGate {
    fn check(&self, script: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
        self.decide(script, capability).map_err(|reason| Denied {
            capability: capability.clone(),
            reason: reason.into(),
        })
    }
}

/// What a script asks for, with the path the file system would use.
fn real(requested: &Capability) -> Capability {
    let absolute = |path: &PathBuf| std::path::absolute(path).unwrap_or_else(|_| path.clone());
    resolve(&match requested {
        Capability::FsRead { scope } => Capability::FsRead {
            scope: absolute(scope),
        },
        Capability::FsWrite { scope } => Capability::FsWrite {
            scope: absolute(scope),
        },
        other => other.clone(),
    })
}

/// The permission part of [`super::ScriptHost`].
pub struct State {
    pub grants: Arc<Grants>,
    prompter: Prompter,
    incoming: Receiver<Prompt>,
    /// Waiting for the user; the first one is shown.
    open: Vec<Prompt>,
}

impl State {
    pub fn new(ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        let (prompter, incoming) = Prompter::new(move || ctx.request_repaint());
        Self {
            grants: Arc::default(),
            prompter,
            incoming,
            open: Vec::new(),
        }
    }

    pub fn gate_for(&self, origin: &Origin, manifest: Option<&Manifest>) -> AppPermissionGate {
        AppPermissionGate::new(origin, manifest, self.grants.clone(), self.prompter.clone())
    }

    /// The script waits for an answer of the user.
    pub fn is_asking(&self, script: ScriptId) -> bool {
        self.open.iter().any(|p| p.script.id == script)
    }

    /// Takes new prompts and drops those nobody waits for anymore.
    fn update(&mut self, scripts: &[ScriptHandle]) {
        let running = |id| {
            scripts.iter().any(|s| {
                s.info().id == id && s.state() == ScriptState::Running && !s.stop_requested()
            })
        };
        self.open.extend(self.incoming.try_iter());
        self.open
            .retain(|p| p.asked.elapsed() < PROMPT_TIMEOUT && running(p.script.id));
        self.grants.store().retain_runs(running);
    }
}

/// Once per frame: shows the oldest open prompt.
pub fn show_prompts(app: &mut ExplorerApp, ctx: &egui::Context) {
    let host = &mut app.scripting;
    host.permissions.update(&host.scripts);
    let Some(prompt) = host.permissions.open.first() else {
        return;
    };
    // Notices when the script is stopped meanwhile.
    ctx.request_repaint_after(Duration::from_millis(250));
    if let Some(answer) = dialog(ctx, prompt) {
        host.permissions.open.remove(0).answer(answer);
    }
}

fn dialog(ctx: &egui::Context, prompt: &Prompt) -> Option<Answer> {
    let mut answer = None;
    egui::Modal::new(egui::Id::unique("script_permission")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        ui.heading("Script Permission");
        let name = prompt.plugin.as_ref().unwrap_or(&prompt.script.name);
        ui.label(format!(
            "“{name}” wants to {}.",
            describe(&prompt.capability)
        ));
        ui.add_space(4.0);
        egui::Grid::new("script_permission_details")
            .num_columns(2)
            .show(ui, |ui| {
                let mut row = |label: &str, text: String| {
                    ui.weak(label);
                    ui.add(egui::Label::new(text).wrap());
                    ui.end_row();
                };
                row("From", origin_text(&prompt.script.origin));
                row("Permission", prompt.capability.to_string());
                if prompt.requested != prompt.capability {
                    row("Needed now", prompt.requested.to_string());
                }
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (text, hint, value) in [
                (
                    "Allow once",
                    "Until this run of the script ends",
                    Answer::AllowOnce,
                ),
                (
                    "Always allow",
                    match prompt.script.origin {
                        Origin::Plugin { .. } => "Every time this plugin runs",
                        _ => "For all scripts that are not plugins",
                    },
                    Answer::AllowAlways,
                ),
                ("Deny", "The script gets an error", Answer::Deny),
            ] {
                // Agents write new code every time, so they always ask.
                let agent = matches!(prompt.script.origin, Origin::Agent { .. });
                if agent && value == Answer::AllowAlways {
                    continue;
                }
                if ui.button(text).on_hover_text(hint).clicked() {
                    answer = Some(value);
                }
            }
        });
    });
    answer
}

fn origin_text(origin: &Origin) -> String {
    match origin {
        Origin::Console => "Script console".into(),
        Origin::Editor => "Script editor".into(),
        Origin::File(path) => path.display().to_string(),
        Origin::Plugin { id, signer } => match signer {
            Some(signer) => format!("Plugin {id}, signed by {signer}"),
            None => format!("Plugin {id}, not signed"),
        },
        Origin::Agent { client } => format!("AI agent ({client})"),
    }
}

/// Completes "… wants to".
fn describe(capability: &Capability) -> String {
    match capability {
        Capability::NetHttp { hosts } => format!("connect to {}", hosts.join(", ")),
        Capability::FsRead { scope } => format!("read {}", scope.display()),
        Capability::FsWrite { scope } => format!("write {}", scope.display()),
        Capability::CameraWrite => "change camera features and run camera commands".into(),
        Capability::CameraFiles => "read and write files on the camera".into(),
        Capability::AppControl => "change the layout and preferences of this application".into(),
        Capability::Process => "start other programs".into(),
        Capability::UnsignedCode => "run code without a trusted signature".into(),
    }
}

/// The permissions a plugin declares, to be granted while it is installed. What is not granted here
/// is asked about when the plugin needs it.
pub struct InstallGrants {
    plugin: String,
    capabilities: Vec<(Capability, bool)>,
}

impl InstallGrants {
    pub fn new(manifest: &Manifest) -> Self {
        let declared = manifest.capabilities.iter();
        Self {
            plugin: manifest.id.clone(),
            capabilities: declared.map(|c| (resolve(c), false)).collect(),
        }
    }

    /// One checkbox per capability.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.capabilities.is_empty() {
            ui.label("This plugin needs no permissions.");
            return;
        }
        ui.label("Allow this plugin to:");
        for (capability, granted) in &mut self.capabilities {
            ui.checkbox(granted, describe(capability))
                .on_hover_text(capability.to_string());
        }
    }

    /// Stores the checked capabilities as always allowed.
    pub fn apply(self, grants: &Grants) {
        for (capability, granted) in self.capabilities {
            if granted {
                grants
                    .store()
                    .record(&self.plugin, capability, Decision::Allow, None);
            }
        }
        grants.save();
    }
}

#[cfg(test)]
mod tests {
    use rx_script::{DenyAll, SpawnOptions};

    use super::*;
    use crate::scripting::test_rig::ScriptRig;

    fn net(host: &str) -> Capability {
        Capability::NetHttp {
            hosts: vec![host.into()],
        }
    }

    fn manifest() -> Manifest {
        Manifest::from_toml(
            r#"
            id = "dev.example.focus"
            name = "Focus Stack"
            version = "1.0.0"
            author = "Example"
            description = "Test"
            entry = "main.lua"
            api_version = "*"
            capabilities = [
                { kind = "net-http", hosts = ["*.example.com"] },
                { kind = "camera-write" },
            ]
            "#,
        )
        .unwrap()
    }

    fn plugin() -> Origin {
        Origin::Plugin {
            id: "dev.example.focus".into(),
            signer: None,
        }
    }

    fn info(id: u64, origin: Origin) -> ScriptInfo {
        ScriptInfo {
            id: ScriptId(id),
            name: "test".into(),
            origin,
        }
    }

    /// A gate whose prompts get these answers; further prompts stay unanswered (denied).
    fn gate(origin: &Origin, grants: &Arc<Grants>, answers: &[Answer]) -> AppPermissionGate {
        let (prompter, incoming) = Prompter::new(|| {});
        let answers = answers.to_vec();
        std::thread::spawn(move || {
            for answer in answers {
                let Ok(prompt) = incoming.recv() else { return };
                prompt.answer(answer);
            }
        });
        let manifest = matches!(origin, Origin::Plugin { .. }).then(manifest);
        AppPermissionGate::new(origin, manifest.as_ref(), grants.clone(), prompter)
    }

    #[test]
    fn undeclared_capabilities_are_denied_without_a_prompt() {
        let grants = Arc::default();
        let gate = gate(&plugin(), &grants, &[Answer::AllowAlways]);
        let script = info(1, plugin());
        for cap in [Capability::Process, net("other.net")] {
            let denied = gate.check(&script, &cap).unwrap_err();
            assert!(denied.reason.contains("not declared"), "{denied}");
        }
        // The answer is still there for a declared one.
        assert!(gate.check(&script, &Capability::CameraWrite).is_ok());

        let (prompter, _incoming) = Prompter::new(|| {});
        let gate = AppPermissionGate::new(&plugin(), None, grants, prompter);
        assert!(gate.check(&script, &Capability::CameraWrite).is_err());
    }

    #[test]
    fn plugins_are_asked_about_the_declared_scope() {
        let grants = Arc::default();
        let script = info(1, plugin());
        let asked = gate(&plugin(), &grants, &[Answer::AllowAlways]);
        assert!(asked.check(&script, &net("a.example.com")).is_ok());
        assert!(asked.check(&script, &net("b.example.com")).is_ok());
        let grant = &grants.store().grants("dev.example.focus")[0].clone();
        assert_eq!(grant.capability, net("*.example.com"));

        // Valid for later runs, until it is revoked.
        let later = gate(&plugin(), &grants, &[]);
        let run = info(2, plugin());
        assert!(later.check(&run, &net("c.example.com")).is_ok());
        grants
            .store()
            .revoke("dev.example.focus", &grant.capability);
        assert!(later.check(&run, &net("c.example.com")).is_err());
    }

    #[test]
    fn a_denied_plugin_is_not_asked_again() {
        let grants = Arc::default();
        let gate = gate(&plugin(), &grants, &[Answer::Deny, Answer::AllowAlways]);
        for run in [1, 2] {
            let script = info(run, plugin());
            let denied = gate.check(&script, &Capability::CameraWrite).unwrap_err();
            assert_eq!(denied.reason, "denied by the user");
        }
    }

    #[test]
    fn allow_once_lasts_for_one_run() {
        let grants = Arc::default();
        let gate = gate(&Origin::Console, &grants, &[Answer::AllowOnce]);
        let script = info(1, Origin::Console);
        assert!(gate.check(&script, &Capability::Process).is_ok());
        assert!(gate.check(&script, &Capability::Process).is_ok());
        let denied = gate
            .check(&info(2, Origin::Console), &Capability::Process)
            .unwrap_err();
        // The answering thread may still be shutting down: then the prompt is dropped unanswered.
        assert!(
            ["nobody can be asked", "the user did not answer"].contains(&denied.reason.as_str()),
            "{}",
            denied.reason
        );
    }

    #[test]
    fn denying_a_loose_script_does_not_affect_others() {
        let grants = Arc::default();
        let gate = gate(
            &Origin::Console,
            &grants,
            &[Answer::Deny, Answer::AllowAlways],
        );
        let first = info(1, Origin::Console);
        assert!(gate.check(&first, &Capability::Process).is_err());
        assert!(gate.check(&first, &Capability::Process).is_err());
        let second = info(2, Origin::Console);
        assert!(gate.check(&second, &Capability::Process).is_ok());
    }

    #[test]
    fn only_lasting_decisions_are_saved() {
        let dir = std::env::temp_dir().join(format!("rx-app-grants-{}", std::process::id()));
        let file = dir.join("grants.json");
        let grants = Arc::new(Grants::default());
        grants.open(file.clone()).unwrap();
        let gate = gate(
            &Origin::Console,
            &grants,
            &[Answer::AllowOnce, Answer::AllowAlways],
        );
        let script = info(1, Origin::Console);
        assert!(gate.check(&script, &Capability::Process).is_ok());
        assert!(gate.check(&script, &Capability::CameraWrite).is_ok());

        let loaded = Grants::default();
        loaded.open(file).unwrap();
        let store = loaded.store();
        let saved: Vec<_> = store.grants(LOCAL_SCRIPTS).iter().collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].capability, Capability::CameraWrite);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn headless_never_asks() {
        let script = info(1, Origin::Console);
        let gate = AppPermissionGate::headless(vec![net("example.com")]);
        assert!(gate.check(&script, &net("example.com")).is_ok());
        assert!(gate.check(&script, &Capability::CameraWrite).is_err());

        let grants = Arc::new(Grants::default());
        grants
            .store()
            .record("a.b", Capability::CameraWrite, Decision::Allow, None);
        let gate = gate.with_stored(grants, "a.b");
        assert!(gate.check(&script, &Capability::CameraWrite).is_ok());
    }

    #[test]
    fn install_grants_what_was_checked() {
        let grants = Grants::default();
        let mut install = InstallGrants::new(&manifest());
        install.capabilities[1].1 = true;
        install.apply(&grants);
        let store = grants.store();
        let [grant] = store.grants("dev.example.focus") else {
            panic!("one grant expected");
        };
        assert_eq!(grant.capability, Capability::CameraWrite);
    }

    /// Runs frames until the app shows a prompt.
    fn wait_prompt(rig: &mut ScriptRig) {
        let start = Instant::now();
        while rig.app.scripting.permissions.open.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "no prompt");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    fn spawn(rig: &mut ScriptRig, source: &str) -> ScriptId {
        let gate = rig.app.scripting.gate_for(&Origin::Console, None);
        rig.spawn_with(source, gate)
    }

    #[test]
    fn a_stored_denial_fails_the_script() {
        let mut rig = ScriptRig::new();
        rig.app.scripting.permissions.grants.store().record(
            LOCAL_SCRIPTS,
            net("denied.example"),
            Decision::Deny,
            None,
        );
        let id = spawn(&mut rig, "rx.http.get('https://denied.example')");
        let state = rig.wait_script(id, Duration::from_secs(10));
        assert!(matches!(state, ScriptState::Failed(e) if e.contains("permission denied")));
    }

    #[test]
    fn the_script_waits_for_the_answer_and_the_gui_does_not() {
        let mut rig = ScriptRig::new();
        let id = spawn(&mut rig, "rx.http.get('https://denied.example')");
        wait_prompt(&mut rig);
        for _ in 0..3 {
            rig.frame();
        }
        assert_eq!(rig.app.scripting.state(id), Some(ScriptState::Running));
        let prompt = rig.app.scripting.permissions.open.remove(0);
        assert_eq!(prompt.capability, net("denied.example"));
        prompt.answer(Answer::Deny);
        let state = rig.wait_script(id, Duration::from_secs(10));
        assert!(matches!(state, ScriptState::Failed(e) if e.contains("permission denied")));
    }

    #[test]
    fn stopping_a_script_closes_its_prompt() {
        let mut rig = ScriptRig::new();
        let id = spawn(&mut rig, "rx.http.get('https://denied.example')");
        wait_prompt(&mut rig);
        rig.app.scripting.stop(id);
        let state = rig.wait_script(id, Duration::from_secs(10));
        assert_eq!(state, ScriptState::Stopped);
        assert!(rig.app.scripting.permissions.open.is_empty());
    }

    /// Calls every function that is documented with a capability under a gate that denies all of
    /// them. Functions with a fixed capability ask before they look at their arguments; those with
    /// a scope need arguments that name one, so several are tried.
    #[test]
    fn every_function_with_a_capability_asks_the_gate() {
        const ARGUMENTS: &[&str] = &[
            "",
            "'https://denied.invalid/'",
            "'https://denied.invalid/', ''",
            "{url = 'https://denied.invalid/'}",
            "'/rx-denied/file'",
            "'/rx-denied/file', ''",
            "{path = '/rx-denied/file'}",
            "'/rx-denied/file.bin', 'bin'",
            "{}, '/rx-denied/file.csv', 'csv'",
            "1, '/rx-denied/file.csv', 'csv'",
            "'write_feature', {name = 'X', value = 1}",
        ];
        let mut rig = ScriptRig::new();
        let registry = rig.app.scripting.registry().unwrap();
        let gated = registry.bindings.iter().filter(|b| b.capability.is_some());
        let mut source = String::from("local ok, err\n");
        let mut count = 0;
        for binding in gated {
            let path = binding.path();
            let expected = format!(
                "permission denied: {}",
                binding.capability.as_ref().unwrap()
            );
            source += "do local asked = false\nfor _, f in ipairs {\n";
            for arguments in ARGUMENTS {
                source += &format!("function() {path}({arguments}) end,\n");
            }
            source += &format!(
                "}} do\nif not asked then\nok, err = pcall(f)\n\
                 asked = not ok and tostring(err):find('{expected}', 1, true) ~= nil\nend\nend\n\
                 if not asked then print('{path} did not ask (or needs other ARGUMENTS)') end\nend\n"
            );
            count += 1;
        }
        assert!(count > 0);
        let id = rig.app.scripting.spawn(
            source,
            Origin::Console,
            Arc::new(DenyAll),
            SpawnOptions::default(),
        );
        let state = rig.wait_script(id, Duration::from_secs(60));
        assert_eq!(state, ScriptState::Finished);
        assert_eq!(rig.output_of(id), "");
    }
}

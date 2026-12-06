//! AI preferences: providers, API keys, models and the MCP switch (issue #28).
//!
//! The persisted [`AiSettings`] never contains a secret. A provider stores only
//! the keyring entry name in `api_key_ref`; the key itself lives in the OS
//! credential store through [`rx_llm::KeyringStore`].

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use rx_llm::{
    Client, KeyringStore, LlmError, ModelInfo, Provider, ProviderPreset, SecretError, SecretStore,
};
use serde::{Deserialize, Serialize};

use crate::icons;
use crate::settings::widgets;

/// All built-in provider presets, in menu order.
pub const PRESETS: [ProviderPreset; 5] = [
    ProviderPreset::OpenRouter,
    ProviderPreset::Ollama,
    ProviderPreset::LmStudio,
    ProviderPreset::LlamaCpp,
    ProviderPreset::Custom,
];

/// Persisted AI preferences.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    /// Master switch. Off by default.
    pub enabled: bool,
    pub providers: Vec<Provider>,
    /// Index into [`AiSettings::providers`] of the active provider.
    pub active: Option<usize>,
    pub mcp: McpSettings,
}

impl AiSettings {
    /// Appends the provider for `preset` and returns its index.
    pub fn add_preset(&mut self, preset: ProviderPreset) -> usize {
        self.providers.push(preset.to_provider());
        self.providers.len() - 1
    }
}

/// MCP server settings. The session token is deliberately not persisted; issue
/// #26 owns it and generates it per session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    pub port: u16,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 8790,
        }
    }
}

/// Session-only state of the AI preferences UI (key inputs, running tests).
pub struct AiSettingsUi {
    store: Arc<dyn SecretStore>,
    /// API keys typed but not saved yet, by provider.
    key_inputs: HashMap<usize, String>,
    /// Keyring entries the user removed; deleted when the settings are saved.
    removed_keys: Vec<String>,
    /// Provider whose fields are shown.
    open: Option<usize>,
    tests: HashMap<usize, ConnectionTest>,
    preset: ProviderPreset,
}

struct ConnectionTest {
    result: Receiver<TestOutcome>,
    outcome: Option<TestOutcome>,
}

enum TestOutcome {
    Models(Vec<ModelInfo>),
    NoModelEndpoint,
    Error(String),
}

/// A [`SecretStore`] usable from a worker thread when only an `Arc` is available.
struct SharedStore(Arc<dyn SecretStore>);

impl SecretStore for SharedStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        self.0.get(key)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.0.set(key, value)
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.delete(key)
    }
}

impl Default for AiSettingsUi {
    fn default() -> Self {
        Self::new()
    }
}

impl AiSettingsUi {
    /// Uses the real OS keyring.
    pub fn new() -> Self {
        Self::with_store(Arc::new(KeyringStore::new()))
    }

    /// Uses a custom secret store (tests use [`rx_llm::MemoryStore`]).
    pub fn with_store(store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            key_inputs: HashMap::new(),
            removed_keys: Vec::new(),
            open: None,
            tests: HashMap::new(),
            preset: ProviderPreset::OpenRouter,
        }
    }

    /// Picks up finished connection tests.
    fn poll(&mut self, ctx: &egui::Context) {
        for test in self.tests.values_mut() {
            if test.outcome.is_some() {
                continue;
            }
            match test.result.try_recv() {
                Ok(outcome) => {
                    test.outcome = Some(outcome);
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    test.outcome = Some(TestOutcome::Error(
                        "test thread ended without a result".to_owned(),
                    ));
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => ctx.request_repaint(),
            }
        }
    }

    /// Whether a typed or removed API key waits to be saved.
    pub fn has_changed_keys(&self) -> bool {
        let typed = self.key_inputs.values().any(|key| !key.trim().is_empty());
        typed || !self.removed_keys.is_empty()
    }

    /// Writes typed keys to the keyring, deletes removed ones and gives the providers their
    /// references. Called when the settings are saved.
    pub fn commit_keys(&mut self, settings: &mut AiSettings) {
        let mut typed = Vec::new();
        for (index, input) in self.key_inputs.drain() {
            let key = input.trim().to_owned();
            let Some(provider) = settings.providers.get_mut(index) else {
                continue;
            };
            if key.is_empty() {
                continue;
            }
            let reference = key_ref(&provider.name);
            provider.api_key_ref = Some(reference.clone());
            typed.push((reference, key));
        }
        // Providers of the same name share a key.
        let used = |key: &String| {
            let mut providers = settings.providers.iter();
            providers.any(|p| p.api_key_ref.as_ref() == Some(key))
        };
        let mut removed = std::mem::take(&mut self.removed_keys);
        removed.retain(|key| !used(key));
        if typed.is_empty() && removed.is_empty() {
            return;
        }
        let store = self.store.clone();
        std::thread::spawn(move || {
            for (reference, key) in typed {
                if let Err(error) = store.set(&reference, &key) {
                    log::warn!("cannot store the API key in the keyring: {error}");
                }
            }
            for reference in removed {
                if let Err(error) = store.delete(&reference) {
                    log::warn!("cannot delete the API key from the keyring: {error}");
                }
            }
        });
    }

    fn remove_key(&mut self, index: usize, provider: &mut Provider) {
        self.removed_keys.extend(provider.api_key_ref.take());
        self.key_inputs.remove(&index);
    }

    fn start_test(&mut self, index: usize, mut provider: Provider, ctx: &egui::Context) {
        let typed = self.key_inputs.get(&index).map(|key| key.trim());
        let store: Box<dyn SecretStore> = match typed.filter(|key| !key.is_empty()) {
            // Not in the keyring yet.
            Some(key) => {
                let store = rx_llm::MemoryStore::new();
                let reference = key_ref(&provider.name);
                let _ = store.set(&reference, key);
                provider.api_key_ref = Some(reference);
                Box::new(store)
            }
            None => Box::new(SharedStore(self.store.clone())),
        };
        let (sender, receiver) = channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let client = Client::new(provider, store);
            let outcome = match client.list_models() {
                Ok(models) => TestOutcome::Models(models),
                Err(LlmError::NotFound { .. }) => TestOutcome::NoModelEndpoint,
                Err(error) => TestOutcome::Error(error.to_string()),
            };
            let _ = sender.send(outcome);
            repaint.request_repaint();
        });
        self.tests.insert(
            index,
            ConnectionTest {
                result: receiver,
                outcome: None,
            },
        );
    }

    /// Keeps the state of the other providers after one was removed.
    fn provider_removed(&mut self, index: usize) {
        let inputs = std::mem::take(&mut self.key_inputs).into_iter();
        let others = inputs.filter(|(i, _)| *i != index);
        self.key_inputs = others
            .map(|(i, key)| (i - usize::from(i > index), key))
            .collect();
        self.tests.clear();
        self.open = None;
    }
}

/// The AI page of the settings.
pub fn ui(ui: &mut egui::Ui, settings: &mut AiSettings, state: &mut AiSettingsUi) {
    state.poll(ui.ctx());
    let text = "Chat in racs-explorer, and access for AI agents on this computer.";
    widgets::head(ui, "AI", text, None);
    widgets::section(ui, "Access", "", |ui| {
        ui.checkbox(&mut settings.enabled, "Enable AI features");
        ui.add_enabled_ui(settings.enabled, |ui| {
            let mcp = &mut settings.mcp;
            ui.checkbox(&mut mcp.enabled, "Run an MCP server for AI agents")
                .on_hover_text("Once it is on, the status bar shows how to connect");
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.add_enabled_ui(mcp.enabled, |ui| {
                    let port = egui::DragValue::new(&mut mcp.port).range(1..=u16::MAX);
                    widgets::number(ui, port, "port");
                });
            });
        });
    });
    let text = "The chat uses the selected one. API keys are stored in the system keyring.";
    widgets::section(ui, "Providers", text, |ui| {
        let mut remove = None;
        for index in 0..settings.providers.len() {
            let frame = crate::theme::card(ui);
            frame.show(ui, |ui| {
                ui.push_id(index, |ui| {
                    if provider_ui(ui, settings, state, index) {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            settings.providers.remove(index);
            settings.active = match settings.active {
                Some(active) if active == index => None,
                Some(active) if active > index => Some(active - 1),
                other => other,
            };
            state.provider_removed(index);
        }
        if settings.providers.is_empty() {
            ui.weak("No provider yet. Add one to use the chat.");
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("ai_add_preset")
                .selected_text(preset_label(state.preset))
                .show_ui(ui, |ui| {
                    for preset in PRESETS {
                        ui.selectable_value(&mut state.preset, preset, preset_label(preset));
                    }
                });
            if ui
                .button(format!("{}  Add provider", icons::PLUS))
                .clicked()
            {
                let index = settings.add_preset(state.preset);
                settings.active.get_or_insert(index);
                state.open = Some(index);
            }
        });
    });
}

/// One provider: a line, and its fields if they are open. True if it should be removed.
fn provider_ui(
    ui: &mut egui::Ui,
    settings: &mut AiSettings,
    state: &mut AiSettingsUi,
    index: usize,
) -> bool {
    let provider = &mut settings.providers[index];
    let open = state.open == Some(index);
    ui.horizontal(|ui| {
        ui.radio_value(&mut settings.active, Some(index), provider.name.as_str());
        ui.weak(
            provider
                .default_model
                .as_deref()
                .unwrap_or("No default model"),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(if open { "Close" } else { "Edit" }).clicked() {
                state.open = (!open).then_some(index);
            }
        });
    });
    if !open {
        return false;
    }
    ui.add_space(6.0);
    let field = |ui: &mut egui::Ui, label: &str, edit: egui::TextEdit<'_>| {
        let label = ui.label(label);
        let edit = ui.add(edit.desired_width(f32::INFINITY));
        ui.add_space(4.0);
        edit.labelled_by(label.id)
    };
    field(ui, "Name", egui::TextEdit::singleline(&mut provider.name));
    let url = egui::TextEdit::singleline(&mut provider.base_url);
    field(ui, "Base URL", url);
    let has_key = provider.api_key_ref.is_some();
    let key = egui::TextEdit::singleline(state.key_inputs.entry(index).or_default());
    let hint = if has_key {
        "Stored in the system keyring"
    } else {
        "Not set"
    };
    field(ui, "API key", key.password(true).hint_text(hint));

    let mut model = provider.default_model.clone().unwrap_or_default();
    let edit = egui::TextEdit::singleline(&mut model).hint_text("Model id");
    if field(ui, "Default model", edit).changed() {
        let trimmed = model.trim();
        provider.default_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    let outcome = state.tests.get(&index).map(|test| test.outcome.as_ref());
    if let Some(Some(TestOutcome::Models(models))) = outcome {
        egui::ComboBox::from_id_salt("ai_model")
            .selected_text("Choose from the provider's models")
            .width(280.0)
            .show_ui(ui, |ui| {
                for model in models {
                    let on = provider.default_model.as_ref() == Some(&model.id);
                    if ui.selectable_label(on, model_label(model)).clicked() {
                        provider.default_model = Some(model.id.clone());
                    }
                }
            });
    }
    match outcome {
        Some(Some(TestOutcome::Models(models))) => {
            let text = format!("Connected, {} model(s)", models.len());
            ui.colored_label(crate::theme::of(ui).success, text);
        }
        Some(Some(TestOutcome::NoModelEndpoint)) => {
            ui.label("The provider does not list its models. Enter the model id.");
        }
        Some(Some(TestOutcome::Error(error))) => {
            ui.colored_label(
                crate::theme::of(ui).danger,
                format!("Connection failed: {error}"),
            );
        }
        Some(None) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Testing…");
            });
        }
        None => {}
    }
    let mut remove = false;
    ui.horizontal_wrapped(|ui| {
        if ui.button("Test connection").clicked() {
            state.start_test(index, provider.clone(), ui.ctx());
        }
        if ui
            .add_enabled(has_key, egui::Button::new("Remove key"))
            .clicked()
        {
            state.remove_key(index, provider);
        }
        remove = ui.button("Remove provider").clicked();
    });
    remove
}

/// Keyring entry name for a provider. Issue #28 fixes the `provider:<name>` scheme.
pub fn key_ref(provider_name: &str) -> String {
    format!("provider:{provider_name}")
}

fn preset_label(preset: ProviderPreset) -> &'static str {
    match preset {
        ProviderPreset::OpenRouter => "OpenRouter",
        ProviderPreset::Ollama => "Ollama",
        ProviderPreset::LmStudio => "LM Studio",
        ProviderPreset::LlamaCpp => "llama.cpp",
        ProviderPreset::Custom => "Custom",
    }
}

fn model_label(model: &ModelInfo) -> String {
    match model.name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} ({})", model.id),
        None => model.id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::Prefs;

    #[test]
    fn defaults_are_conservative() {
        let settings = AiSettings::default();
        assert!(!settings.enabled);
        assert!(settings.providers.is_empty());
        assert_eq!(settings.active, None);
        assert!(!settings.mcp.enabled);
        assert_eq!(settings.mcp.port, 8790);
    }

    #[test]
    fn serde_round_trip() {
        let mut settings = AiSettings {
            enabled: true,
            active: Some(1),
            ..AiSettings::default()
        };
        settings.add_preset(ProviderPreset::OpenRouter);
        settings.add_preset(ProviderPreset::Ollama);
        settings.providers[1].default_model = Some("llama3.2".to_owned());
        settings.providers[1].api_key_ref = Some(key_ref("Ollama"));
        settings.mcp = McpSettings {
            enabled: true,
            port: 9000,
        };

        let json = serde_json::to_string(&settings).unwrap();
        assert!(!json.contains("secret"));
        let decoded: AiSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, settings);
    }

    #[test]
    fn old_prefs_without_ai_still_load() {
        let prefs: Prefs = serde_json::from_str(r#"{"timeout_ms":1234,"demo_mode":true}"#).unwrap();
        assert_eq!(prefs.timeout_ms, 1234);
        assert!(prefs.demo_mode);
        assert_eq!(prefs.ai, AiSettings::default());
    }

    #[test]
    fn request_options_round_trip_and_old_providers_still_load() {
        use rx_llm::{ReasoningEffort, RequestOptions};

        // Preferences written before the request options existed.
        let old = r#"{"ai":{"enabled":true,"active":0,"providers":[
            {"name":"OpenRouter","base_url":"https://openrouter.ai/api/v1","default_model":"x/y"}
        ]}}"#;
        let prefs: Prefs = serde_json::from_str(old).unwrap();
        let provider = &prefs.ai.providers[0];
        assert_eq!(provider.default_model.as_deref(), Some("x/y"));
        assert!(provider.options.is_default());
        let json = serde_json::to_string(&prefs.ai).unwrap();
        assert!(!json.contains("options"), "{json}");

        let mut settings = prefs.ai;
        settings.providers[0].options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            temperature: Some(0.2),
            max_output_tokens: Some(1000),
        };
        let json = serde_json::to_string(&settings).unwrap();
        let decoded: AiSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, settings);
    }

    #[test]
    fn preset_maps_to_provider() {
        let mut settings = AiSettings::default();
        let openrouter = settings.add_preset(ProviderPreset::OpenRouter);
        let ollama = settings.add_preset(ProviderPreset::Ollama);
        let lmstudio = settings.add_preset(ProviderPreset::LmStudio);
        let llamacpp = settings.add_preset(ProviderPreset::LlamaCpp);
        let custom = settings.add_preset(ProviderPreset::Custom);

        assert_eq!(settings.providers[openrouter].name, "OpenRouter");
        assert_eq!(
            settings.providers[openrouter].base_url,
            "https://openrouter.ai/api/v1"
        );
        assert_eq!(
            settings.providers[ollama].base_url,
            "http://localhost:11434/v1"
        );
        assert_eq!(
            settings.providers[lmstudio].base_url,
            "http://localhost:1234/v1"
        );
        assert_eq!(
            settings.providers[llamacpp].base_url,
            "http://localhost:8080/v1"
        );
        assert_eq!(settings.providers[custom].name, "Custom");
        assert_eq!(settings.providers[custom].base_url, "");
    }

    #[test]
    fn keys_are_stored_and_deleted_when_saving() {
        let store = Arc::new(rx_llm::MemoryStore::new());
        let mut state = AiSettingsUi::with_store(store.clone());
        let mut settings = AiSettings::default();
        let index = settings.add_preset(ProviderPreset::OpenRouter);
        let wait = |expected: Option<&str>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while store.get(&key_ref("OpenRouter")).unwrap().as_deref() != expected {
                assert!(std::time::Instant::now() < deadline, "not {expected:?}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        assert!(!state.has_changed_keys());
        state.key_inputs.insert(index, "  sk-typed \n".to_owned());
        assert!(state.has_changed_keys());
        state.commit_keys(&mut settings);
        let reference = settings.providers[index].api_key_ref.as_deref();
        assert_eq!(reference, Some("provider:OpenRouter"));
        wait(Some("sk-typed"));

        // Another provider of the same name still needs the key.
        let mut twin = settings.providers[index].clone();
        state.remove_key(index, &mut settings.providers[index]);
        settings.providers.push(twin.clone());
        state.commit_keys(&mut settings);
        assert!(!state.has_changed_keys());
        settings.providers.pop();

        state.remove_key(index, &mut twin);
        assert_eq!(twin.api_key_ref, None);
        wait(Some("sk-typed"));
        state.commit_keys(&mut settings);
        wait(None);
    }

    #[test]
    fn typed_keys_stay_with_their_provider() {
        let mut state = AiSettingsUi::with_store(Arc::new(rx_llm::MemoryStore::new()));
        state.key_inputs = HashMap::from([(0, "a".into()), (1, "b".into()), (2, "c".into())]);
        state.provider_removed(1);
        let expected = HashMap::from([(0, "a".to_string()), (1, "c".to_string())]);
        assert_eq!(state.key_inputs, expected);
    }

    #[test]
    fn renders_headless() {
        let ctx = egui::Context::default();
        let mut settings = AiSettings {
            enabled: true,
            active: Some(0),
            ..AiSettings::default()
        };
        settings.add_preset(ProviderPreset::Ollama);
        settings.add_preset(ProviderPreset::Custom);
        settings.providers[0].default_model = Some("llama3.2".to_owned());
        settings.providers[0].api_key_ref = Some(key_ref("Ollama"));
        let mut state = AiSettingsUi::with_store(Arc::new(rx_llm::MemoryStore::new()));
        state.open = Some(0);

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            super::ui(ui, &mut settings, &mut state);
        });
        output.textures_delta.clear();

        settings.enabled = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            super::ui(ui, &mut settings, &mut state);
        });
        output.textures_delta.clear();
    }
}

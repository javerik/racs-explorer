//! Provider configuration and presets.

use serde::{Deserialize, Serialize};

use crate::options::RequestOptions;

/// A provider endpoint configured by the application.
///
/// `api_key_ref` is a *reference* to an entry in the [`SecretStore`](crate::secrets::SecretStore),
/// never the key itself. The settings file can therefore be persisted or shown
/// without leaking credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_headers: Vec<(String, String)>,
    /// Reasoning effort, temperature and output limit for every chat request.
    #[serde(default, skip_serializing_if = "RequestOptions::is_default")]
    pub options: RequestOptions,
}

impl Provider {
    /// Creates a provider with no key reference, default model or extra headers.
    pub fn new(name: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            base_url: base_url.into(),
            api_key_ref: None,
            default_model: None,
            extra_headers: Vec::new(),
            options: RequestOptions::default(),
        }
    }

    pub fn with_api_key_ref(mut self, api_key_ref: impl Into<String>) -> Self {
        self.api_key_ref = Some(api_key_ref.into());
        self
    }

    pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    pub fn with_options(mut self, options: RequestOptions) -> Self {
        self.options = options;
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }
}

/// A built-in provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPreset {
    OpenRouter,
    Ollama,
    LmStudio,
    LlamaCpp,
    Custom,
}

impl ProviderPreset {
    /// Converts the preset into a [`Provider`].
    ///
    /// `Custom` yields an empty endpoint; fill in [`Provider::base_url`] before
    /// using it.
    pub fn to_provider(self) -> Provider {
        match self {
            Self::OpenRouter => Provider::new("OpenRouter", "https://openrouter.ai/api/v1")
                .with_header("HTTP-Referer", "https://github.com/javerik/racs-explorer")
                .with_header("X-Title", "RacsExplorer"),
            Self::Ollama => Provider::new("Ollama", "http://localhost:11434/v1"),
            Self::LmStudio => Provider::new("LM Studio", "http://localhost:1234/v1"),
            Self::LlamaCpp => Provider::new("llama.cpp", "http://localhost:8080/v1"),
            Self::Custom => Provider::new("Custom", ""),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openrouter_preset_has_endpoint_and_headers() {
        let provider = ProviderPreset::OpenRouter.to_provider();
        assert_eq!(provider.base_url, "https://openrouter.ai/api/v1");
        assert!(provider.extra_headers.contains(&(
            "HTTP-Referer".into(),
            "https://github.com/javerik/racs-explorer".into()
        )));
        assert!(provider
            .extra_headers
            .contains(&("X-Title".into(), "RacsExplorer".into())));
    }

    #[test]
    fn local_presets_use_expected_ports() {
        assert_eq!(
            ProviderPreset::Ollama.to_provider().base_url,
            "http://localhost:11434/v1"
        );
        assert_eq!(
            ProviderPreset::LmStudio.to_provider().base_url,
            "http://localhost:1234/v1"
        );
        assert_eq!(
            ProviderPreset::LlamaCpp.to_provider().base_url,
            "http://localhost:8080/v1"
        );
    }
}

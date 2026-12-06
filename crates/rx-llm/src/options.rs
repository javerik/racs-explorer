//! Request options of a provider: reasoning effort, temperature and output limit.
//!
//! The options are stored with the [`Provider`](crate::provider::Provider) and the
//! [`Client`](crate::client::Client) adds them to every chat request, in the shape the API
//! expects ([`Dialect`]). An option left at `None` ("Default") sends nothing, so the
//! provider's own default applies.

use serde::{Deserialize, Serialize};

use crate::client::LlmError;
use crate::types::{ChatRequest, Reasoning};

/// How much a reasoning model thinks before it answers.
///
/// Accepted values (checked against the API docs): OpenAI `reasoning_effort` takes
/// `none`/`minimal`/`low`/`medium`/`high`/`xhigh` depending on the model; OpenRouter
/// `reasoning.effort` takes all of them (it maps them to a token budget for models that
/// use one); Ollama and llama.cpp take `reasoning_effort` and hand it to the model, where
/// `none` turns thinking off. A model that does not reason may reject the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
}

impl ReasoningEffort {
    /// All values, from least to most thinking.
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Xhigh,
    ];

    /// The value sent to the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
        }
    }
}

/// The request shape an API expects, derived from the provider's base URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// `api.openai.com`: `reasoning_effort`, `max_completion_tokens` (reasoning models reject
    /// `max_tokens`).
    OpenAi,
    /// `openrouter.ai`: `reasoning: {"effort": ...}`, `max_tokens`; answers carry
    /// `reasoning_details`, which must go back with tool results.
    OpenRouter,
    /// Everything else (Ollama, llama.cpp, LM Studio, vLLM, …): the OpenAI-compatible
    /// `reasoning_effort` and `max_tokens`.
    Compatible,
}

impl Dialect {
    /// Picks the dialect from the host of a base URL.
    pub fn of(base_url: &str) -> Self {
        let rest = base_url
            .split_once("://")
            .map_or(base_url, |(_, rest)| rest);
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        let host = host
            .split(':')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
        if is("openrouter.ai") {
            Self::OpenRouter
        } else if is("openai.com") {
            Self::OpenAi
        } else {
            Self::Compatible
        }
    }

    /// The request field that carries the reasoning effort, for help texts.
    pub fn effort_field(self) -> &'static str {
        match self {
            Self::OpenRouter => "reasoning.effort",
            Self::OpenAi | Self::Compatible => "reasoning_effort",
        }
    }

    /// The request field that carries the output limit, for help texts.
    pub fn max_tokens_field(self) -> &'static str {
        match self {
            Self::OpenAi => "max_completion_tokens",
            Self::OpenRouter | Self::Compatible => "max_tokens",
        }
    }
}

/// Options added to every chat request of a provider. `None` sends nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Sampling temperature, usually 0 to 2.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Upper limit of generated tokens (reasoning included, for reasoning models).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

impl RequestOptions {
    /// Whether nothing is set, so requests carry no extra fields.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Adds the options to `request` in the shape of `dialect`. Fields the request already
    /// sets win. Data only OpenRouter understands (`reasoning_details` in the history) is
    /// removed for other dialects, since strict APIs reject unknown message fields.
    pub fn apply(&self, request: &mut ChatRequest, dialect: Dialect) {
        if let Some(effort) = self.reasoning_effort {
            match dialect {
                Dialect::OpenRouter => {
                    if request.reasoning.is_none() && request.reasoning_effort.is_none() {
                        request.reasoning = Some(Reasoning {
                            effort: Some(effort),
                        });
                    }
                }
                Dialect::OpenAi | Dialect::Compatible => {
                    if request.reasoning.is_none() {
                        request.reasoning_effort.get_or_insert(effort);
                    }
                }
            }
        }
        if let Some(temperature) = self.temperature {
            request.temperature.get_or_insert(temperature);
        }
        if let Some(max) = self.max_output_tokens {
            if request.max_tokens.is_none() && request.max_completion_tokens.is_none() {
                match dialect {
                    Dialect::OpenAi => request.max_completion_tokens = Some(max),
                    Dialect::OpenRouter | Dialect::Compatible => request.max_tokens = Some(max),
                }
            }
        }
        if dialect != Dialect::OpenRouter {
            for message in &mut request.messages {
                message.reasoning_details = None;
            }
        }
    }

    /// The options in words, for error messages, e.g. `reasoning effort high, temperature 0.7`.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(effort) = self.reasoning_effort {
            parts.push(format!("reasoning effort {}", effort.as_str()));
        }
        if let Some(temperature) = self.temperature {
            parts.push(format!("temperature {temperature}"));
        }
        if let Some(max) = self.max_output_tokens {
            parts.push(format!("max output tokens {max}"));
        }
        parts.join(", ")
    }

    /// If `error` looks like the API refused one of the options, the option's name as shown
    /// to the user (`"reasoning effort"`, `"temperature"`, `"max output tokens"`), or
    /// `"options"` when the error does not say which field it means.
    ///
    /// Only a 400 or 422 counts, and only if some option is set.
    pub fn rejected_by(&self, error: &LlmError) -> Option<&'static str> {
        let LlmError::Http { status, message } = error else {
            return None;
        };
        if !matches!(status, 400 | 422) || self.is_default() {
            return None;
        }
        let message = message.to_ascii_lowercase();
        if self.reasoning_effort.is_some() && message.contains("reasoning") {
            Some("reasoning effort")
        } else if self.temperature.is_some() && message.contains("temperature") {
            Some("temperature")
        } else if self.max_output_tokens.is_some()
            && (message.contains("max_tokens")
                || message.contains("max_completion_tokens")
                || message.contains("max_output_tokens"))
        {
            Some("max output tokens")
        } else {
            Some("options")
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::provider::{Provider, ProviderPreset};
    use crate::types::Message;

    fn request_json(options: RequestOptions, dialect: Dialect) -> Value {
        let mut request = ChatRequest::new("m", vec![Message::user("hi")]);
        options.apply(&mut request, dialect);
        serde_json::to_value(&request).unwrap()
    }

    fn effort(effort: ReasoningEffort) -> RequestOptions {
        RequestOptions {
            reasoning_effort: Some(effort),
            ..RequestOptions::default()
        }
    }

    #[test]
    fn dialect_follows_the_host() {
        assert_eq!(
            Dialect::of("https://openrouter.ai/api/v1"),
            Dialect::OpenRouter
        );
        assert_eq!(Dialect::of("https://api.openai.com/v1"), Dialect::OpenAi);
        assert_eq!(
            Dialect::of("https://API.OpenAI.com:443/v1/"),
            Dialect::OpenAi
        );
        assert_eq!(
            Dialect::of("http://localhost:11434/v1"),
            Dialect::Compatible
        );
        assert_eq!(Dialect::of("http://localhost:8080/v1"), Dialect::Compatible);
        // Only the host decides, not the path or a look-alike domain.
        assert_eq!(
            Dialect::of("http://proxy.local/openrouter.ai/v1"),
            Dialect::Compatible
        );
        assert_eq!(Dialect::of("https://notopenai.com/v1"), Dialect::Compatible);
        assert_eq!(Dialect::of(""), Dialect::Compatible);
        for preset in [ProviderPreset::Ollama, ProviderPreset::LlamaCpp] {
            assert_eq!(
                Dialect::of(&preset.to_provider().base_url),
                Dialect::Compatible
            );
        }
    }

    #[test]
    fn defaults_send_nothing() {
        for dialect in [Dialect::OpenAi, Dialect::OpenRouter, Dialect::Compatible] {
            let json = request_json(RequestOptions::default(), dialect);
            assert_eq!(
                json,
                json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}),
                "{dialect:?}"
            );
        }
    }

    #[test]
    fn openai_sends_reasoning_effort_and_max_completion_tokens() {
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::Low),
            temperature: Some(0.5),
            max_output_tokens: Some(2000),
        };
        let json = request_json(options, Dialect::OpenAi);
        assert_eq!(json["reasoning_effort"], "low");
        assert_eq!(json["temperature"], 0.5);
        assert_eq!(json["max_completion_tokens"], 2000);
        assert!(json.get("max_tokens").is_none());
        assert!(json.get("reasoning").is_none());
    }

    #[test]
    fn openrouter_sends_the_reasoning_object() {
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            temperature: None,
            max_output_tokens: Some(4096),
        };
        let json = request_json(options, Dialect::OpenRouter);
        assert_eq!(json["reasoning"], json!({"effort": "high"}));
        assert!(json.get("reasoning_effort").is_none());
        assert_eq!(json["max_tokens"], 4096);
        assert!(json.get("temperature").is_none());
    }

    #[test]
    fn local_servers_get_reasoning_effort() {
        let json = request_json(effort(ReasoningEffort::None), Dialect::Compatible);
        assert_eq!(json["reasoning_effort"], "none");
        assert!(json.get("reasoning").is_none());
        assert!(json.get("max_tokens").is_none());
        let json = request_json(
            RequestOptions {
                max_output_tokens: Some(512),
                ..RequestOptions::default()
            },
            Dialect::Compatible,
        );
        assert_eq!(json["max_tokens"], 512);
        assert!(json.get("reasoning_effort").is_none());
    }

    #[test]
    fn all_effort_values_serialize_lowercase() {
        for value in ReasoningEffort::ALL {
            let json = request_json(effort(value), Dialect::OpenAi);
            assert_eq!(json["reasoning_effort"], value.as_str());
        }
    }

    #[test]
    fn explicit_request_fields_win() {
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            temperature: Some(1.0),
            max_output_tokens: Some(100),
        };
        let mut request = ChatRequest::new("m", Vec::new())
            .with_temperature(0.0)
            .with_max_tokens(7);
        options.apply(&mut request, Dialect::OpenAi);
        assert_eq!(request.temperature, Some(0.0));
        assert_eq!(request.max_tokens, Some(7));
        assert_eq!(request.max_completion_tokens, None);
    }

    #[test]
    fn reasoning_details_only_go_to_openrouter() {
        let mut answer = Message::assistant("ok");
        answer.reasoning_details = Some(json!([{"type": "reasoning.text", "text": "x"}]));
        let messages = vec![Message::user("hi"), answer];
        let mut request = ChatRequest::new("m", messages.clone());
        RequestOptions::default().apply(&mut request, Dialect::OpenRouter);
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["messages"][1]["reasoning_details"][0]["text"], "x");

        let mut request = ChatRequest::new("m", messages);
        RequestOptions::default().apply(&mut request, Dialect::Compatible);
        let json = serde_json::to_value(&request).unwrap();
        assert!(json["messages"][1].get("reasoning_details").is_none());
    }

    #[test]
    fn rejection_names_the_option() {
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            temperature: Some(0.2),
            max_output_tokens: Some(10),
        };
        let http = |status, message: &str| LlmError::Http {
            status,
            message: message.to_owned(),
        };
        assert_eq!(
            options.rejected_by(&http(
                400,
                "Unrecognized request argument supplied: reasoning_effort"
            )),
            Some("reasoning effort")
        );
        assert_eq!(
            options.rejected_by(&http(
                400,
                "Unsupported value: 'temperature' does not support 0.2"
            )),
            Some("temperature")
        );
        assert_eq!(
            options.rejected_by(&http(422, "max_tokens is too large")),
            Some("max output tokens")
        );
        assert_eq!(
            options.rejected_by(&http(400, "bad request")),
            Some("options")
        );
        assert_eq!(options.rejected_by(&http(404, "reasoning")), None);
        assert_eq!(
            options.rejected_by(&LlmError::Server {
                status: 500,
                message: "reasoning".into()
            }),
            None
        );
        assert_eq!(
            RequestOptions::default().rejected_by(&http(400, "reasoning_effort")),
            None
        );
    }

    #[test]
    fn options_round_trip_and_default_is_empty() {
        assert_eq!(
            serde_json::to_value(RequestOptions::default()).unwrap(),
            json!({})
        );
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::Minimal),
            temperature: Some(0.7),
            max_output_tokens: Some(1024),
        };
        let json = serde_json::to_string(&options).unwrap();
        assert_eq!(
            serde_json::from_str::<RequestOptions>(&json).unwrap(),
            options
        );
        assert_eq!(
            options.describe(),
            "reasoning effort minimal, temperature 0.7, max output tokens 1024"
        );
    }

    #[test]
    fn old_provider_without_options_loads() {
        let provider: Provider = serde_json::from_str(
            r#"{"name":"OpenRouter","base_url":"https://openrouter.ai/api/v1"}"#,
        )
        .unwrap();
        assert!(provider.options.is_default());
        let json = serde_json::to_value(&provider).unwrap();
        assert!(json.get("options").is_none());
    }
}

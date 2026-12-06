//! Request options of the AI chat: reasoning effort, temperature and output limit.
//!
//! The options belong to the provider (`Provider::options`, persisted with the preferences),
//! like its model: what a model accepts depends on the provider and model, so switching from
//! a hosted reasoning model to a local one does not carry over an effort the local one
//! rejects. [`rx_llm::Client`] adds them to every request in the shape the API expects
//! ([`Dialect`]); "Default" sends nothing.

use rx_llm::{Dialect, LlmError, ReasoningEffort, RequestOptions};

use super::settings::AiSettings;
use crate::{icons, theme};

/// Values offered when an option is switched from Default to a value.
const START_TEMPERATURE: f32 = 0.7;
const START_MAX_TOKENS: u32 = 8192;

/// The sliders button next to the model: shows the effort when one is set and opens the
/// options of the active provider.
pub fn button(ui: &mut egui::Ui, ai: &mut AiSettings) {
    let Some(provider) = ai.active.and_then(|i| ai.providers.get_mut(i)) else {
        return;
    };
    let dialect = Dialect::of(&provider.base_url);
    let options = &mut provider.options;
    let text = options.reasoning_effort.map_or("", ReasoningEffort::as_str);
    let tip = if options.is_default() {
        "Request options: reasoning effort, temperature, output limit (all Default)".to_owned()
    } else {
        format!("Request options: {}", options.describe())
    };
    let response = theme::tool_button(ui, icons::SLIDERS_HORIZONTAL, text, &tip);
    egui::Popup::from_toggle_button_response(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| options_ui(ui, options, dialect));
}

fn options_ui(ui: &mut egui::Ui, options: &mut RequestOptions, dialect: Dialect) {
    ui.set_min_width(260.0);
    ui.label(egui::RichText::new("Request options").strong());
    egui::Grid::new("chat_options")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Reasoning effort").on_hover_text(format!(
                "How long a reasoning model thinks before it answers. Sent as {}. \
                 \"none\" turns thinking off where the model allows it.",
                dialect.effort_field()
            ));
            // Buttons, not a ComboBox: the list of a ComboBox is a popup of its own, and a click in
            // it counts as outside this popup, which then closes before the value is taken.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let effort = &mut options.reasoning_effort;
                ui.selectable_value(effort, None, effort_label(None));
                for value in ReasoningEffort::ALL {
                    ui.selectable_value(effort, Some(value), effort_label(Some(value)))
                        .on_hover_text(effort_tip(value));
                }
            });
            ui.end_row();

            ui.label("Temperature").on_hover_text(
                "Randomness of the answer, 0 to 2. Many reasoning models reject it.",
            );
            ui.horizontal(|ui| {
                let mut set = options.temperature.is_some();
                if ui.checkbox(&mut set, "").changed() {
                    options.temperature = set.then_some(START_TEMPERATURE);
                }
                match &mut options.temperature {
                    Some(value) => {
                        ui.add(egui::Slider::new(value, 0.0..=2.0).step_by(0.05));
                    }
                    None => {
                        ui.weak("Default");
                    }
                }
            });
            ui.end_row();

            ui.label("Max output tokens").on_hover_text(format!(
                "Upper limit of the answer, thinking included. Sent as {}.",
                dialect.max_tokens_field()
            ));
            ui.horizontal(|ui| {
                let mut set = options.max_output_tokens.is_some();
                if ui.checkbox(&mut set, "").changed() {
                    options.max_output_tokens = set.then_some(START_MAX_TOKENS);
                }
                match &mut options.max_output_tokens {
                    Some(value) => {
                        let drag = egui::DragValue::new(value).range(1..=1_000_000).speed(64);
                        ui.add(drag);
                    }
                    None => {
                        ui.weak("Default");
                    }
                }
            });
            ui.end_row();
        });
    ui.add_space(4.0);
    ui.weak("Default sends nothing. Saved for this provider.");
    if ui
        .add_enabled(!options.is_default(), egui::Button::new("Reset to Default"))
        .clicked()
    {
        *options = RequestOptions::default();
    }
}

fn effort_label(effort: Option<ReasoningEffort>) -> &'static str {
    match effort {
        None => "Default",
        Some(value) => value.as_str(),
    }
}

fn effort_tip(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::None => "No thinking, where the model allows it",
        ReasoningEffort::Minimal => "As little thinking as possible",
        ReasoningEffort::Xhigh => "The most thinking; only some models accept it",
        _ => "Sent as is",
    }
}

/// The chat's text for an error caused by the options, naming the option. `None` for other
/// errors.
///
/// A refused option is reported instead of retrying without it: a silent retry would answer
/// without the effort the user chose and they would not know; the error says what to change.
pub fn rejection(error: &LlmError, options: &RequestOptions) -> Option<String> {
    let option = options.rejected_by(error)?;
    let set = options.describe();
    Some(match option {
        "options" => format!(
            "{error}\n\nThe request carried chat options ({set}). If the model does not support \
             one of them, set it back to Default with the options button next to the model."
        ),
        name => format!(
            "{error}\n\nThe model refused the {name} option ({set}). Set {name} to Default with \
             the options button next to the model, or choose a model that supports it."
        ),
    })
}

/// The reasoning a model streams before or while it answers, collapsed.
pub fn thinking_ui(ui: &mut egui::Ui, reasoning: &str, answering: bool) {
    if reasoning.is_empty() {
        return;
    }
    let title = if answering { "Thoughts" } else { "Thinking…" };
    egui::CollapsingHeader::new(egui::RichText::new(title).weak())
        .id_salt("chat_thinking")
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("chat_thinking_text")
                .max_height(200.0)
                .stick_to_bottom(true)
                .show(ui, |ui| ui.weak(reasoning));
        });
}

#[cfg(test)]
mod tests {
    use rx_llm::ProviderPreset;

    use super::*;

    #[test]
    fn rejection_names_the_option() {
        let options = RequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            ..RequestOptions::default()
        };
        let error = LlmError::Http {
            status: 400,
            message: "Unrecognized request argument supplied: reasoning_effort".into(),
        };
        let text = rejection(&error, &options).unwrap();
        assert!(
            text.contains("refused the reasoning effort option"),
            "{text}"
        );
        assert!(text.contains("reasoning effort high"), "{text}");

        assert_eq!(rejection(&error, &RequestOptions::default()), None);
        let other = LlmError::Timeout;
        assert_eq!(rejection(&other, &options), None);
    }

    /// Texts drawn in a frame and where.
    fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                egui::Shape::Text(text) => {
                    out.push((text.galley.text().to_string(), text.visual_bounding_rect()))
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    /// One frame of the options button; `click`: where the pointer clicks in it.
    fn frame(
        ctx: &egui::Context,
        ai: &mut AiSettings,
        click: Option<egui::Pos2>,
    ) -> egui::FullOutput {
        let mut events = Vec::new();
        if let Some(pos) = click {
            events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| button(ui, ai));
        output.textures_delta.clear();
        output
    }

    fn find(output: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
        let texts = texts(output);
        let found = texts.iter().find(|(t, _)| t.trim() == text);
        found.map(|(_, rect)| rect.center())
    }

    #[test]
    fn the_effort_is_picked_in_the_open_popup() {
        let ctx = egui::Context::default();
        let mut ai = AiSettings {
            enabled: true,
            active: Some(0),
            ..AiSettings::default()
        };
        ai.add_preset(ProviderPreset::OpenRouter);
        let output = frame(&ctx, &mut ai, None);
        let toggle = find(&output, icons::SLIDERS_HORIZONTAL).expect("no options button");
        frame(&ctx, &mut ai, Some(toggle));
        let output = frame(&ctx, &mut ai, None);
        let high = find(&output, "high").expect("the popup did not open");
        frame(&ctx, &mut ai, Some(high));
        let output = frame(&ctx, &mut ai, None);
        assert_eq!(
            ai.providers[0].options.reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert!(
            find(&output, "Request options").is_some(),
            "the popup closed"
        );
    }

    #[test]
    fn renders_headless() {
        let ctx = egui::Context::default();
        let mut ai = AiSettings {
            enabled: true,
            active: Some(0),
            ..AiSettings::default()
        };
        ai.add_preset(ProviderPreset::OpenRouter);
        ai.providers[0].options.reasoning_effort = Some(ReasoningEffort::Low);
        ai.providers[0].options.temperature = Some(0.3);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            button(ui, &mut ai);
            let mut options = ai.providers[0].options;
            options_ui(ui, &mut options, Dialect::OpenRouter);
            thinking_ui(ui, "hmm", false);
        });
        output.textures_delta.clear();
    }
}

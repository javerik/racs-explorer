//! AI chat panel (#27). The conversation with the provider runs on a thread of its own ([`Worker`]),
//! which calls tools through the [`AgentBridge`]; [`State`] keeps the history.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use egui::text_selection::LabelSelectionState;
use egui::{Key, KeyboardShortcut, Modifiers, RichText};
use rx_agent::{Content, INSTRUCTIONS};
use rx_data::markdown;
use rx_llm::{
    ChatRequest, Client, KeyringStore, LlmError, Message, ModelInfo, Provider, Role, StreamEvent,
    Tool, ToolCall,
};
use serde_json::{json, Value as Json};

use super::bridge::AgentBridge;
use super::markdown_view;
use super::settings::AiSettings;
use crate::actions::{AppAction, Panel};
use crate::app::ExplorerApp;
use crate::scripting::{console, editor};
use crate::{file_ops, icons, theme};

/// Name of the chat in approval dialogs and in the log.
const CLIENT: &str = "AI chat";
const AUTO_APPROVE_TIP: &str =
    "Auto-approve: run the AI's Lua code without asking, and let it write camera \
     features, transfer camera files and change application settings. Reading or writing files, \
     network requests and processes are still asked for. Only this chat, not MCP clients; off at \
     every start.";
/// Answers with tool calls in a row. Keeps a confused model from spending money without end.
const MAX_ROUNDS: usize = 50;
/// How often a waiting tool call looks whether it was cancelled.
const POLL: Duration = Duration::from_millis(100);
/// Chat messages carry no pictures.
const NO_PICTURES: &str = "There is no `screenshot` tool in this chat.";

pub struct State {
    pub open: bool,
    ctx: egui::Context,
    input: String,
    /// Without the system prompt, which is new for every question.
    messages: Vec<Message>,
    run: Option<Run>,
    error: Option<String>,
    models: Option<Models>,
    /// Typed into the model picker.
    model_filter: String,
}

/// The conversation thread. Dropping this cancels it.
struct Run {
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    /// The answer so far.
    text: String,
    /// What the model streamed as its reasoning in this round; not kept after it.
    reasoning: String,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Event {
    Text(String),
    Reasoning(String),
    /// A complete answer or tool result.
    Message(Message),
    End(Result<(), String>),
}

/// The models of a provider.
struct Models {
    provider: Provider,
    incoming: Receiver<Result<Vec<ModelInfo>, String>>,
    list: Option<Result<Vec<ModelInfo>, String>>,
}

impl State {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            open: false,
            ctx: ctx.clone(),
            input: String::new(),
            messages: Vec::new(),
            run: None,
            error: None,
            models: None,
            model_filter: String::new(),
        }
    }

    /// Ends the conversation thread and keeps what it answered.
    fn end(&mut self, error: Option<String>) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        if !run.text.is_empty() {
            let text = std::mem::take(&mut run.text);
            self.messages.push(Message::assistant(text));
        }
        answer_open_calls(&mut self.messages);
        self.error = error;
    }
}

/// Providers reject a history in which a tool call has no result.
fn answer_open_calls(messages: &mut Vec<Message>) {
    let results = messages.iter().rev().take_while(|m| m.role == Role::Tool);
    let answered = results.count();
    let last = messages.iter().rev().nth(answered);
    let calls = last.and_then(|m| m.tool_calls.clone()).unwrap_or_default();
    for call in calls.into_iter().skip(answered) {
        messages.push(Message::tool(call.id, "Error: stopped by user"));
    }
}

/// Where questions go. `None`: nothing may be sent.
fn provider(ai: &AiSettings) -> Option<&Provider> {
    let provider = ai.providers.get(ai.active?)?;
    (ai.enabled && !provider.base_url.trim().is_empty()).then_some(provider)
}

/// Sends a message and starts the conversation thread.
pub fn send(app: &mut ExplorerApp, text: String) -> Result<(), String> {
    let provider = provider(&app.state.prefs.ai).ok_or("no AI provider is configured")?;
    let model = provider.default_model.clone();
    let model = model.ok_or("choose a model first")?;
    let chat = &mut app.chat;
    if chat.run.is_some() {
        return Err("the AI is still answering".into());
    }
    chat.messages.push(Message::user(text));
    chat.error = None;
    let (sender, events) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        client: Client::new(provider.clone(), Box::new(KeyringStore::new())),
        no_key: provider
            .api_key_ref
            .is_none()
            .then(|| provider.name.clone()),
        model,
        bridge: app.agent.bridge().for_chat(CLIENT),
        cancel: cancel.clone(),
        events: sender,
        ctx: chat.ctx.clone(),
    };
    let messages = chat.messages.clone();
    std::thread::spawn(move || {
        let end = worker.converse(messages);
        worker.emit(Event::End(end));
    });
    chat.run = Some(Run {
        events,
        cancel,
        text: String::new(),
        reasoning: String::new(),
    });
    Ok(())
}

/// Stops the answer and the scripts it runs.
pub fn stop(app: &mut ExplorerApp) {
    if app.chat.run.is_none() {
        return;
    }
    // Windows the AI opened stay; the user closes them.
    super::bridge::stop_runs(app, CLIENT);
    app.chat.end(None);
}

struct Worker {
    client: Client,
    /// The provider's name when no API key is stored for it, for a clearer 401 message.
    no_key: Option<String>,
    model: String,
    bridge: AgentBridge,
    cancel: Arc<AtomicBool>,
    events: Sender<Event>,
    ctx: egui::Context,
}

impl Worker {
    fn emit(&self, event: Event) {
        // Fails if the answer was stopped.
        let _ = self.events.send(event);
        self.ctx.request_repaint();
    }

    /// A provider error as shown in the chat; a 401 says where the API key is set.
    fn describe(&self, error: LlmError) -> String {
        match (&error, &self.no_key) {
            (LlmError::Unauthorized { .. }, Some(name)) => format!(
                "{error}\n\nNo API key is stored for {name}. Open Settings → AI, enter the key \
                 and save the changes."
            ),
            (LlmError::Unauthorized { .. }, None) => format!(
                "{error}\n\nThe provider did not accept the API key. Enter it again in \
                 Settings → AI and save the changes."
            ),
            _ => super::options::rejection(&error, &self.client.provider().options)
                .unwrap_or_else(|| error.to_string()),
        }
    }

    /// Asks the model and runs the tools it calls until it has answered.
    fn converse(&self, mut messages: Vec<Message>) -> Result<(), String> {
        let state = self.tool("get_app_state", "")?;
        let system = format!("{INSTRUCTIONS}\n{NO_PICTURES}\n\n## State now\n\n{state}");
        messages.insert(0, Message::system(system));
        for _ in 0..MAX_ROUNDS {
            let request = ChatRequest::new(&self.model, messages.clone()).with_tools(tools());
            let on_event = |event| match event {
                StreamEvent::TextDelta(text) => self.emit(Event::Text(text)),
                StreamEvent::ReasoningDelta(text) => self.emit(Event::Reasoning(text)),
                _ => {}
            };
            let outcome = self
                .client
                .chat_stream(request, self.cancel.clone(), on_event)
                .map_err(|e| self.describe(e))?;
            let mut answer = outcome.message;
            // Some local servers leave out the ids.
            for (i, call) in answer.tool_calls.iter_mut().flatten().enumerate() {
                if call.id.is_empty() {
                    call.id = format!("call_{}_{i}", messages.len());
                }
            }
            let calls = answer.tool_calls.clone().unwrap_or_default();
            if answer.content.is_none() && calls.is_empty() {
                return Err("the model sent an empty answer".into());
            }
            messages.push(answer.clone());
            self.emit(Event::Message(answer));
            if calls.is_empty() {
                return match outcome.finish_reason.as_deref() {
                    Some("length") => Err("the answer reached the length limit".into()),
                    _ => Ok(()),
                };
            }
            for call in calls {
                let result = self.tool(&call.function.name, &call.function.arguments)?;
                let result = Message::tool(call.id, result);
                messages.push(result.clone());
                self.emit(Event::Message(result));
            }
        }
        Err(format!("stopped after {MAX_ROUNDS} rounds of tool calls"))
    }

    /// The result as text for the model. Fails only if the answer was stopped.
    fn tool(&self, name: &str, args: &str) -> Result<String, String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let args = match args.trim() {
            "" => Json::Null,
            args => match serde_json::from_str(args) {
                Ok(args) => args,
                Err(e) => return Ok(format!("Error: the arguments are not valid JSON: {e}")),
            },
        };
        let incoming = self.bridge.call(name, args);
        let result = loop {
            match incoming.recv_timeout(POLL) {
                Ok(result) => break result,
                Err(RecvTimeoutError::Timeout) if !self.cancel.load(Ordering::Relaxed) => {}
                Err(_) => return Err("stopped".into()),
            }
        };
        Ok(match result.content {
            Content::Text(text) if result.is_error => format!("Error: {text}"),
            Content::Text(text) => text,
            Content::Png(_) => format!("Error: {NO_PICTURES}"),
        })
    }
}

fn tools() -> Vec<Tool> {
    let tools = rx_agent::tools().into_iter();
    tools
        .filter(|tool| tool.name != "screenshot")
        .map(|tool| Tool::function(tool.name, tool.description, tool.input_schema))
        .collect()
}

/// Takes over what the thread sent.
fn poll(app: &mut ExplorerApp) {
    let chat = &mut app.chat;
    while let Some(run) = &mut chat.run {
        match run.events.try_recv() {
            Ok(Event::Text(text)) => run.text.push_str(&text),
            Ok(Event::Reasoning(text)) => run.reasoning.push_str(&text),
            Ok(Event::Message(message)) => {
                run.text.clear();
                run.reasoning.clear();
                chat.messages.push(message);
            }
            Ok(Event::End(result)) => chat.end(result.err()),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => chat.end(Some("the chat thread crashed".into())),
        }
    }
    if provider(&app.state.prefs.ai).is_none() {
        stop(app);
    }
}

/// What a click in the panel does, after it is drawn.
enum Click {
    Edit(String),
    Run(String),
    Plugin(String),
    /// Text for the clipboard.
    Copy(String),
}

/// The panel at the right of the window.
pub fn show(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    poll(app);
    if !app.chat.open || !crate::scripting::stock::shown(app, "chat") {
        return;
    }
    let pal = theme::of(ui);
    egui::Panel::right("chat")
        .resizable(true)
        .default_size(420.0)
        .frame(
            egui::Frame::new()
                .fill(pal.surface)
                .inner_margin(egui::Margin::same(12))
                .stroke(egui::Stroke::new(1.0, pal.border)),
        )
        .show(ui, |ui| {
            header(app, ui);
            if app.agent.chat_auto_approve() {
                ui.colored_label(
                    theme::of(ui).warn,
                    format!(
                        "{}  Auto-approve is on: the AI's code runs without asking.",
                        icons::LIGHTNING
                    ),
                );
            }
            if !configured(app, ui) {
                ui.take_available_space();
                return;
            }
            let input = egui::Panel::bottom("chat_input").frame(egui::Frame::new());
            input.show(ui, |ui| input_ui(app, ui));
            let mut click = None;
            // egui drops a selection whose ends scroll out of view: then nothing would be copied.
            let selecting = ui
                .ctx()
                .with_plugin::<LabelSelectionState, _>(|s| s.has_selection())
                .unwrap_or(false);
            egui::ScrollArea::vertical()
                .id_salt("chat_messages")
                .stick_to_bottom(!selecting)
                .auto_shrink([false, false])
                .show(ui, |ui| history_ui(&app.chat, ui, &mut click));
            match click {
                Some(Click::Edit(code)) => editor::open_text(app, code),
                Some(Click::Plugin(code)) => app.save_as_plugin(code),
                Some(Click::Copy(text)) => {
                    app.log_line(format!(
                        "AI chat: copied {} characters",
                        text.chars().count()
                    ));
                    ui.ctx().copy_text(text);
                }
                Some(Click::Run(code)) => {
                    app.scripting.console.open = true;
                    // If scripts are not allowed, the console says so and offers to allow them.
                    let _ = console::submit(app, code);
                }
                None => {}
            }
        });
}

fn header(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("AI Chat").strong().size(16.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::tool_button(ui, icons::X, "", "Hide").clicked() {
                let (panel, show) = (Panel::Chat, false);
                let ctx = ui.ctx().clone();
                let _ = app.dispatch(&ctx, AppAction::ShowPanel { panel, show });
            }
            let mut result = Ok(());
            let idle = app.chat.run.is_none();
            ui.add_enabled_ui(idle, |ui| {
                if theme::tool_button(ui, icons::FOLDER_OPEN, "", "Open a saved chat").clicked() {
                    result = pick_and_load(app);
                }
            });
            ui.add_enabled_ui(idle && !app.chat.messages.is_empty(), |ui| {
                if theme::tool_button(ui, icons::FLOPPY_DISK, "", "Save the chat").clicked() {
                    result = pick_and_save(app);
                }
            });
            ui.add_enabled_ui(!app.chat.messages.is_empty(), |ui| {
                let tip = "Copy the conversation as Markdown";
                if theme::tool_button(ui, icons::COPY, "", tip).clicked() {
                    let text = transcript(&app.chat.messages);
                    app.log_line(format!(
                        "AI chat: copied the conversation ({} characters)",
                        text.chars().count()
                    ));
                    ui.ctx().copy_text(text);
                }
            });
            let mut auto = app.agent.chat_auto_approve();
            if theme::tool_toggle(ui, &mut auto, icons::LIGHTNING, "", AUTO_APPROVE_TIP).changed() {
                app.agent.set_chat_auto_approve(auto);
                let state = if auto { "on" } else { "off" };
                app.log_line(format!("AI chat: auto-approve {state}"));
            }
            let tip = "New chat: forgets this one";
            if theme::tool_button(ui, icons::PLUS, "", tip).clicked() {
                stop(app);
                app.chat.messages.clear();
                app.chat.error = None;
            }
            if let Err(error) = result {
                app.chat.error = Some(error);
            }
        });
    });
}

/// Whether questions can be sent. If not, says why and offers the settings.
fn configured(app: &mut ExplorerApp, ui: &mut egui::Ui) -> bool {
    let ai = &app.state.prefs.ai;
    if let Some(provider) = provider(ai) {
        let provider = provider.clone();
        ui.horizontal(|ui| {
            theme::dot(ui, theme::of(ui).success);
            ui.label(&provider.name).on_hover_text(&provider.base_url);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                super::options::button(ui, &mut app.state.prefs.ai);
                model_picker(app, ui, &provider);
            });
        });
        ui.separator();
        return true;
    }
    ui.add_space(8.0);
    ui.label(if ai.enabled {
        "No AI provider is chosen. Add one in the settings and select it."
    } else {
        "AI features are off. Turn them on and choose a provider in the settings."
    });
    ui.weak("Nothing is sent to any provider before that.");
    ui.add_space(8.0);
    if ui.button("Open AI Settings...").clicked() {
        app.open_settings(crate::settings::Page::Ai);
    }
    false
}

fn model_picker(app: &mut ExplorerApp, ui: &mut egui::Ui, provider: &Provider) {
    let current = provider.default_model.as_deref();
    let mut chosen = None;
    egui::ComboBox::from_id_salt("chat_model")
        .selected_text(current.unwrap_or("Choose a model"))
        .width(ui.available_width())
        .truncate()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let chat = &mut app.chat;
            let edit = egui::TextEdit::singleline(&mut chat.model_filter);
            ui.add(edit.hint_text("Search, or type a model id"));
            let typed = chat.model_filter.trim().to_string();
            let mut known = false;
            match models(chat, provider) {
                None => {
                    ui.spinner();
                }
                Some(Err(error)) => {
                    ui.colored_label(theme::of(ui).danger, error.as_str());
                    if ui.button("Retry").clicked() {
                        chat.models = None;
                    }
                }
                Some(Ok(list)) => {
                    let filter = typed.to_lowercase();
                    for model in list {
                        known |= model.id == typed;
                        let selected = current == Some(model.id.as_str());
                        if model.id.to_lowercase().contains(&filter)
                            && ui.selectable_label(selected, &model.id).clicked()
                        {
                            chosen = Some(model.id.clone());
                        }
                    }
                }
            }
            if !typed.is_empty() && !known && ui.button(format!("Use “{typed}”")).clicked() {
                chosen = Some(typed);
            }
            if chosen.is_some() {
                chat.model_filter.clear();
                ui.close();
            }
        });
    if chosen.is_some() {
        let ai = &mut app.state.prefs.ai;
        if let Some(provider) = ai.active.and_then(|i| ai.providers.get_mut(i)) {
            provider.default_model = chosen;
        }
    }
}

/// The models of the provider; asks for them when they are needed for the first time.
fn models<'a>(
    chat: &'a mut State,
    provider: &Provider,
) -> Option<&'a Result<Vec<ModelInfo>, String>> {
    let provider = Provider {
        default_model: None,
        options: Default::default(),
        ..provider.clone()
    };
    if chat.models.as_ref().is_none_or(|m| m.provider != provider) {
        let (sender, incoming) = channel();
        let (asked, ctx) = (provider.clone(), chat.ctx.clone());
        std::thread::spawn(move || {
            let client = Client::new(asked, Box::new(KeyringStore::new()));
            let list = match client.list_models() {
                // Some servers have no list; the id can be typed.
                Err(LlmError::NotFound { .. }) => Ok(Vec::new()),
                list => list.map_err(|e| e.to_string()),
            };
            let _ = sender.send(list);
            ctx.request_repaint();
        });
        chat.models = Some(Models {
            provider,
            incoming,
            list: None,
        });
    }
    let models = chat.models.as_mut()?;
    if models.list.is_none() {
        models.list = models.incoming.try_recv().ok();
    }
    models.list.as_ref()
}

fn input_ui(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    if let Some(error) = app.chat.error.clone() {
        ui.horizontal(|ui| {
            if theme::tool_button(ui, icons::X, "", "Dismiss").clicked() {
                app.chat.error = None;
            }
            ui.add(egui::Label::new(RichText::new(error).color(theme::of(ui).danger)).wrap());
        });
    }
    let edit = egui::TextEdit::multiline(&mut app.chat.input)
        .id(egui::Id::unique("chat_line"))
        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
        .desired_rows(3)
        .desired_width(f32::INFINITY)
        .hint_text("Ask about the camera or the image. Enter sends, Shift+Enter adds a line");
    let edit = ui.add(edit);
    let enter =
        edit.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
    ui.add_space(4.0);
    if app.chat.run.is_some() {
        if theme::tool_button(ui, icons::STOP, "Stop", "Stop the answer").clicked() {
            stop(app);
        }
        return;
    }
    let button = theme::tool_button(ui, icons::PAPER_PLANE_RIGHT, "Send", "Send (Enter)");
    if (button.clicked() || enter) && !app.chat.input.trim().is_empty() {
        let text = std::mem::take(&mut app.chat.input);
        if let Err(error) = send(app, text.clone()) {
            app.chat.input = text;
            app.chat.error = Some(error);
        }
    }
}

fn history_ui(chat: &State, ui: &mut egui::Ui, click: &mut Option<Click>) {
    let pal = theme::of(ui);
    for (i, message) in chat.messages.iter().enumerate() {
        let text = message.content.as_deref().unwrap_or_default();
        match message.role {
            Role::User => {
                ui.add_space(8.0);
                let frame = egui::Frame::new().fill(pal.raised).corner_radius(6);
                frame.inner_margin(8).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(text);
                });
                copy_button(ui, text, "Copy this question", click);
                ui.add_space(4.0);
            }
            Role::Assistant => {
                let blocks = markdown::parse(text);
                markdown_view::show(ui, &blocks, &mut |ui, lang, code| {
                    code_ui(ui, lang, code, click)
                });
                if !text.trim().is_empty() {
                    ui.push_id(("copy", i), |ui| {
                        copy_button(ui, text, "Copy this answer", click)
                    });
                }
                let results = chat.messages[i + 1..].iter();
                let mut results = results.take_while(|m| m.role == Role::Tool);
                for (n, call) in message.tool_calls.iter().flatten().enumerate() {
                    let result = results.next().and_then(|m| m.content.as_deref());
                    ui.push_id((i, n), |ui| call_ui(ui, call, result, click));
                }
            }
            // Shown with the calls.
            Role::Tool | Role::System => {}
        }
    }
    if let Some(run) = &chat.run {
        super::options::thinking_ui(ui, &run.reasoning, !run.text.is_empty());
        let blocks = markdown::parse_partial(&run.text);
        markdown_view::show(ui, &blocks, &mut |ui, lang, code| {
            code_ui(ui, lang, code, click)
        });
        ui.spinner();
    }
}

/// A small button that copies `text`, which also works when it is longer than the panel.
fn copy_button(ui: &mut egui::Ui, text: &str, tip: &str, click: &mut Option<Click>) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let button = egui::Button::new(RichText::new(icons::COPY).size(13.0).weak());
        if ui
            .add(button.frame_when_inactive(false))
            .on_hover_text(tip)
            .clicked()
        {
            *click = Some(Click::Copy(text.into()));
        }
    });
}

/// The conversation as Markdown: questions, answers and the code the AI ran.
fn transcript(messages: &[Message]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        let text = message.content.as_deref().unwrap_or_default().trim();
        match message.role {
            Role::User => parts.push(format!("**You:** {text}")),
            Role::Assistant => {
                if !text.is_empty() {
                    parts.push(format!("**AI:** {text}"));
                }
                for call in message.tool_calls.iter().flatten() {
                    let args: Json =
                        serde_json::from_str(&call.function.arguments).unwrap_or_default();
                    match args["code"].as_str() {
                        Some(code) => parts.push(format!("```lua\n{}\n```", code.trim_end())),
                        None => parts.push(format!("*{}*", call.function.name)),
                    }
                }
            }
            Role::Tool | Role::System => {}
        }
    }
    parts.join("\n\n")
}

/// A tool call; `result` is `None` while it runs.
fn call_ui(ui: &mut egui::Ui, call: &ToolCall, result: Option<&str>, click: &mut Option<Click>) {
    let call = &call.function;
    let args: Json = serde_json::from_str(&call.arguments).unwrap_or_default();
    let code = args["code"].as_str().filter(|_| call.name == "run_lua");
    let arguments = match code {
        Some(code) => code,
        None if args == json!({}) => "",
        None => &call.arguments,
    };
    theme::card(ui).inner_margin(6).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let title = format!("{}  {} {}", icons::GEAR, call.name, first_line(arguments));
        ui.collapsing(title, |ui| {
            if let Some(code) = code {
                code_ui(ui, "lua", code, click);
            } else if !arguments.is_empty() {
                ui.monospace(arguments);
            }
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| ui.monospace(result.unwrap_or("…")));
        });
        match result {
            Some(text) if text.starts_with("Error: ") => {
                ui.colored_label(theme::of(ui).danger, first_line(text));
            }
            Some(text) => {
                ui.weak(first_line(text));
            }
            None => {
                ui.weak("running…");
            }
        }
    });
}

/// The beginning of a text, short enough for a summary.
fn first_line(text: &str) -> String {
    const LEN: usize = 60;
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(LEN) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}

fn code_ui(ui: &mut egui::Ui, lang: &str, code: &str, click: &mut Option<Click>) {
    let pal = theme::of(ui);
    let frame = egui::Frame::new().fill(pal.bg).corner_radius(6);
    frame.inner_margin(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if theme::tool_button(ui, icons::COPY, "Copy", "Copy the code").clicked() {
                ui.ctx().copy_text(code.into());
            }
            if !matches!(lang, "lua" | "") {
                return;
            }
            let tip = "Open the code in the script editor";
            if theme::tool_button(ui, icons::FILE_TEXT, "Open in editor", tip).clicked() {
                *click = Some(Click::Edit(code.into()));
            }
            let tip = "Run the code in the Lua console";
            if theme::tool_button(ui, icons::PLAY, "Run in console", tip).clicked() {
                *click = Some(Click::Run(code.into()));
            }
            let tip = "Keep the code as a plugin, to run it again from Settings → Plugins";
            if theme::tool_button(ui, icons::PLUGS, "Save as plugin…", tip).clicked() {
                *click = Some(Click::Plugin(code.into()));
            }
        });
        if lang == "lua" {
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            ui.label(editor::highlight(code, &font, theme::of(ui)));
        } else {
            ui.monospace(code);
        }
    });
}

fn pick_and_save(app: &mut ExplorerApp) -> Result<(), String> {
    let folder = &mut app.state.prefs.folders.chat;
    let Some(path) = file_ops::pick_save_chat(folder) else {
        return Ok(());
    };
    *folder = file_ops::dir_of(&path);
    save(&app.chat, &path)
}

fn pick_and_load(app: &mut ExplorerApp) -> Result<(), String> {
    let folder = &mut app.state.prefs.folders.chat;
    let Some(path) = file_ops::pick_open_chat(folder) else {
        return Ok(());
    };
    *folder = file_ops::dir_of(&path);
    load(&mut app.chat, &path)
}

fn save(chat: &State, path: &Path) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&chat.messages).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn load(chat: &mut State, path: &Path) -> Result<(), String> {
    let error = |e: String| format!("{}: {e}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| error(e.to_string()))?;
    let mut messages: Vec<Message> =
        serde_json::from_str(&text).map_err(|e| error(e.to_string()))?;
    // The panel does not show these, so a file must not bring any.
    messages.retain(|m| m.role != Role::System);
    answer_open_calls(&mut messages);
    chat.messages = messages;
    chat.error = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    use super::*;
    use crate::scripting::test_rig::ScriptRig;

    /// What the mock provider answers to one request.
    enum Answer {
        /// The `delta`s of the stream.
        Deltas(Vec<Json>),
        /// Text until the client hangs up.
        Endless,
    }

    /// A provider on this computer. Returns its URL and the requests it gets; the receiver fails
    /// after the last answer.
    fn mock(answers: Vec<Answer>) -> (String, Receiver<Json>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (sender, requests) = channel();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim().to_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        len = value.trim().parse().unwrap();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                sender.send(serde_json::from_slice(&body).unwrap()).unwrap();

                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                            Connection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).unwrap();
                let chunk =
                    |delta: &Json| format!("data: {}\n\n", json!({"choices": [{"delta": delta}]}));
                match answer {
                    Answer::Deltas(deltas) => {
                        for delta in &deltas {
                            stream.write_all(chunk(delta).as_bytes()).unwrap();
                        }
                        stream.write_all(b"data: [DONE]\n\n").unwrap();
                    }
                    Answer::Endless => {
                        let chunk = chunk(&json!({"content": "more "}));
                        while stream.write_all(chunk.as_bytes()).is_ok() {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
            }
        });
        (url, requests)
    }

    fn text(text: &str) -> Answer {
        let halves = text.split_at(text.len() / 2);
        Answer::Deltas(vec![
            json!({"content": halves.0}),
            json!({"content": halves.1}),
        ])
    }

    fn call(name: &str, args: Json) -> Answer {
        let function = json!({"name": name, "arguments": args.to_string()});
        Answer::Deltas(vec![
            json!({"tool_calls": [{"index": 0, "function": function}]}),
        ])
    }

    fn rig(url: &str) -> ScriptRig {
        let mut rig = ScriptRig::new();
        let ai = &mut rig.app.state.prefs.ai;
        ai.enabled = true;
        ai.active = Some(0);
        ai.providers = vec![Provider::new("mock", url).with_default_model("test")];
        rig.app.chat.open = true;
        rig
    }

    /// Draws frames until `done`.
    fn wait(rig: &mut ScriptRig, done: impl Fn(&ExplorerApp) -> bool) {
        let start = Instant::now();
        while !done(&rig.app) {
            assert!(start.elapsed() < Duration::from_secs(30), "timeout");
            rig.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn contents(rig: &ScriptRig) -> Vec<&str> {
        let messages = rig.app.chat.messages.iter();
        messages
            .map(|m| m.content.as_deref().unwrap_or_default())
            .collect()
    }

    /// Asks a question that makes the model call `run_lua`; `decision` is the user's.
    fn run_lua(decision: Result<(), &str>) -> (ScriptRig, Receiver<Json>) {
        let code = json!({"code": "return 6 * 7"});
        let (url, requests) = mock(vec![call("run_lua", code), text("**Done**")]);
        let mut rig = rig(&url);
        send(&mut rig.app, "calculate".into()).unwrap();
        wait(&mut rig, |app| {
            let log = &app.state.log;
            log.iter().any(|line| line.contains("waiting for approval"))
        });
        assert!(rig.app.scripting.scripts.is_empty(), "runs unapproved");
        let ctx = rig.ctx.clone();
        super::super::bridge::decide(&mut rig.app, &ctx, decision);
        wait(&mut rig, |app| app.chat.run.is_none());
        assert_eq!(rig.app.chat.error, None);
        (rig, requests)
    }

    #[test]
    fn a_conversation_with_a_tool_call() {
        let (rig, requests) = run_lua(Ok(()));
        assert_eq!(
            contents(&rig),
            ["calculate", "", "Returned:\n42", "**Done**"]
        );

        let first = requests.recv().unwrap();
        assert_eq!(first["model"], "test");
        assert_eq!(first["stream"], true);
        let system = first["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(INSTRUCTIONS) && system.contains("\"live\": false"));
        assert_eq!(first["messages"][1]["content"], "calculate");
        let tools = first["tools"].as_array().unwrap();
        assert_eq!(tools.len(), rx_agent::tools().len() - 1);

        let second = requests.recv().unwrap();
        let id = &second["messages"][2]["tool_calls"][0]["id"];
        assert_eq!(&second["messages"][3]["tool_call_id"], id);
        assert_ne!(id, "");
        assert_eq!(second["messages"][3]["content"], "Returned:\n42");
    }

    #[test]
    fn the_model_hears_about_denied_code() {
        let (_, requests) = run_lua(Err("denied by user"));
        let second = requests.iter().nth(1).unwrap();
        let result = second["messages"][3]["content"].as_str().unwrap();
        assert!(result.contains("denied by user"), "{result}");
    }

    #[test]
    fn stop_while_the_answer_arrives() {
        let (url, requests) = mock(vec![Answer::Endless, text("Again")]);
        let mut rig = rig(&url);
        send(&mut rig.app, "talk".into()).unwrap();
        let answering =
            |app: &ExplorerApp| app.chat.run.as_ref().is_some_and(|r| r.text.len() > 20);
        wait(&mut rig, answering);
        assert!(send(&mut rig.app, "too early".into()).is_err());
        stop(&mut rig.app);
        assert!(contents(&rig)[1].starts_with("more more"));

        // The mock takes the next request only after the client hung up.
        send(&mut rig.app, "go on".into()).unwrap();
        wait(&mut rig, |app| app.chat.run.is_none());
        assert_eq!(contents(&rig)[2..], ["go on", "Again"]);
        assert_eq!(requests.iter().count(), 2);
    }

    #[test]
    fn stop_while_a_script_runs() {
        let code = json!({"code": "rx.sleep(60000)"});
        let (url, _requests) = mock(vec![call("run_lua", code)]);
        let mut rig = rig(&url);
        send(&mut rig.app, "wait".into()).unwrap();
        wait(&mut rig, |app| {
            let log = &app.state.log;
            log.iter().any(|line| line.contains("waiting for approval"))
        });
        let ctx = rig.ctx.clone();
        super::super::bridge::decide(&mut rig.app, &ctx, Ok(()));
        assert_eq!(rig.app.scripting.scripts.len(), 1);
        stop(&mut rig.app);
        assert_eq!(contents(&rig), ["wait", "", "Error: stopped by user"]);
        wait(&mut rig, |app| app.scripting.scripts.is_empty());
    }

    #[test]
    fn nothing_is_sent_before_ai_is_configured() {
        let (url, requests) = mock(vec![text("no")]);
        let mut rig = rig(&url);
        let good = rig.app.state.prefs.ai.clone();
        for change in [
            |ai: &mut AiSettings| ai.enabled = false,
            |ai: &mut AiSettings| ai.active = None,
            |ai: &mut AiSettings| ai.providers.clear(),
            |ai: &mut AiSettings| ai.providers[0].base_url.clear(),
            |ai: &mut AiSettings| ai.providers[0].default_model = None,
        ] {
            let ai = &mut rig.app.state.prefs.ai;
            *ai = good.clone();
            change(ai);
            assert!(send(&mut rig.app, "hello".into()).is_err());
            rig.frame();
        }
        assert!(rig.app.chat.messages.is_empty() && rig.app.chat.run.is_none());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn turning_ai_off_stops_the_answer() {
        let (url, _requests) = mock(vec![Answer::Endless]);
        let mut rig = rig(&url);
        send(&mut rig.app, "talk".into()).unwrap();
        rig.app.state.prefs.ai.enabled = false;
        rig.frame();
        assert!(rig.app.chat.run.is_none());
    }

    #[test]
    fn errors_are_shown() {
        // Nobody listens on this port any more.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let mut rig = rig(&url);
        send(&mut rig.app, "hello".into()).unwrap();
        wait(&mut rig, |app| app.chat.run.is_none());
        assert!(rig.app.chat.error.is_some());
        assert_eq!(contents(&rig), ["hello"]);
    }

    #[test]
    fn a_missing_api_key_is_explained() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 65536];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let body = r#"{"error":{"message":"No cookie auth credentials found","code":401}}"#;
                let reply = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, reply.as_bytes());
            }
        });
        let mut rig = rig(&url);
        send(&mut rig.app, "hello".into()).unwrap();
        wait(&mut rig, |app| app.chat.run.is_none());
        let error = rig.app.chat.error.clone().unwrap_or_default();
        assert!(error.contains("No API key is stored for mock"), "{error}");
    }

    #[test]
    fn the_conversation_is_copied_as_markdown() {
        let code = json!({"code": "print(1)\n"}).to_string();
        let messages = [
            Message::user("Gain?"),
            Message::assistant_tool_calls(vec![
                rx_llm::ToolCall::function("1", "run_lua", code),
                rx_llm::ToolCall::function("2", "get_log", "{}"),
            ]),
            Message::tool("1", "1"),
            Message::tool("2", "line"),
            Message::assistant("It is **1**."),
        ];
        assert_eq!(
            transcript(&messages),
            "**You:** Gain?\n\n```lua\nprint(1)\n```\n\n*get_log*\n\n**AI:** It is **1**."
        );
    }

    #[test]
    fn save_and_load() {
        let path = std::env::temp_dir().join(format!("rx-chat-{}.json", std::process::id()));
        let mut chat = State::new(&egui::Context::default());
        let calls = vec![
            ToolCall::function("a", "get_log", "{}"),
            ToolCall::function("b", "get_log", "{}"),
        ];
        chat.messages = vec![
            Message::system("hidden"),
            Message::user("question"),
            Message::assistant_tool_calls(calls),
            Message::tool("a", "line"),
        ];
        save(&chat, &path).unwrap();
        let mut expected = chat.messages.split_off(1);
        expected.push(Message::tool("b", "Error: stopped by user"));
        load(&mut chat, &path).unwrap();
        assert_eq!(chat.messages, expected);

        std::fs::write(&path, "{").unwrap();
        assert!(load(&mut chat, &path).is_err());
        assert_eq!(chat.messages, expected);
        std::fs::remove_file(path).ok();
    }
}

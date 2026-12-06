//! The settings: one view over the whole window, navigation at the left and the page centred.
//!
//! Pages of analysis views, the theme, plugins and keys apply at once. The other preferences are a
//! draft until "Save changes" (F-209).

pub mod widgets;

use egui::{Align, Key, Layout, Margin, Response, RichText, Stroke, Ui};
use serde_json::{Map, Value as Json};

use crate::actions::{AppAction, Theme};
use crate::ai::settings::AiSettingsUi;
use crate::app::ExplorerApp;
use crate::prefs::Prefs;
use crate::scripting::plugin_manager;
use crate::{icons, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Page {
    #[value(skip)]
    View(u32),
    Camera,
    Appearance,
    Data,
    Ai,
    Plugins,
    Keys,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::View(_) => "View",
            Self::Camera => "Camera connection",
            Self::Appearance => "Appearance",
            Self::Data => "Export and logging",
            Self::Ai => "AI",
            Self::Plugins => "Plugins",
            Self::Keys => "Trusted keys",
        }
    }
}

const APPLICATION: [(Page, &str); 4] = [
    (Page::Camera, icons::CAMERA),
    (Page::Appearance, icons::PALETTE),
    (Page::Data, icons::FILE_TEXT),
    (Page::Ai, icons::CHAT_CIRCLE),
];
const EXTENSIONS: [(Page, &str); 2] = [
    (Page::Plugins, icons::PLUGS),
    (Page::Keys, icons::LOCK_SIMPLE),
];

/// What the search finds, besides the open views.
const ENTRIES: [(Page, &str); 24] = [
    (Page::Camera, "Connect to the last camera at startup"),
    (Page::Camera, "Packet size"),
    (Page::Camera, "Acquisition timeout"),
    (Page::Camera, "Discovery timeout"),
    (Page::Appearance, "Theme: auto, dark, light, paper, cobalt"),
    (Page::Appearance, "Presentation (demo) mode at startup"),
    (Page::Appearance, "Info window refresh"),
    (Page::Data, "Convert 0 values to NaN"),
    (Page::Data, "Token decoder library"),
    (Page::Data, "Token decoder options"),
    (Page::Data, "Token decoder overlay"),
    (Page::Data, "Log device event messages"),
    (Page::Ai, "Enable AI features"),
    (Page::Ai, "MCP server and port"),
    (Page::Ai, "Providers"),
    (Page::Ai, "API key"),
    (Page::Ai, "Default model"),
    (Page::Plugins, "Install a plugin"),
    (Page::Plugins, "Start a plugin with racs-explorer"),
    (Page::Plugins, "Plugin permissions"),
    (Page::Keys, "Trusted keys"),
    (Page::Keys, "Allow unsigned scripts"),
    (Page::Keys, "Enable the Lua console"),
    (Page::Keys, "Enable the script editor"),
];

pub struct Settings {
    pub page: Page,
    search: String,
    /// The preferences the draft started from.
    base: Prefs,
    draft: Prefs,
    ai: AiSettingsUi,
    /// Closing waits for an answer about unsaved changes.
    closing: bool,
    /// A text field had the focus in the last frame; Escape only leaves that.
    typing: bool,
}

/// Preferences that differ, by their names.
fn changes(base: &Prefs, draft: &Prefs) -> Map<String, Json> {
    let json = |prefs| serde_json::to_value(prefs).unwrap_or_default();
    let (base, draft) = (json(base), json(draft));
    let Json::Object(draft) = draft else {
        return Map::new();
    };
    let changed = draft.into_iter().filter(|(k, v)| base.get(k) != Some(v));
    changed.collect()
}

impl Settings {
    fn new(page: Page, prefs: &Prefs) -> Self {
        Self {
            page,
            search: String::new(),
            base: prefs.clone(),
            draft: prefs.clone(),
            ai: AiSettingsUi::default(),
            closing: false,
            typing: false,
        }
    }

    fn unsaved(&self) -> usize {
        changes(&self.base, &self.draft).len() + usize::from(self.ai.has_changed_keys())
    }

    fn discard(&mut self) {
        self.draft = self.base.clone();
        self.ai = AiSettingsUi::default();
    }

    /// False if the preferences were refused.
    fn save(&mut self, app: &mut ExplorerApp, ctx: &egui::Context) -> bool {
        self.ai.commit_keys(&mut self.draft.ai);
        let mut values = changes(&self.base, &self.draft);
        // Not through the action, because scripts can run that.
        if values.remove("ai").is_some() {
            app.state.prefs.ai = self.draft.ai.clone();
        }
        if values.remove("token_decoder_library").is_some() {
            app.state.prefs.token_decoder_library = self.draft.token_decoder_library.clone();
        }
        if let Err(e) = app.dispatch(ctx, AppAction::SetPreferences { values }) {
            app.fail(e);
            return false;
        }
        self.base = app.state.prefs.clone();
        self.draft = self.base.clone();
        true
    }

    fn nav(&mut self, app: &ExplorerApp, ui: &mut Ui) {
        let search = egui::TextEdit::singleline(&mut self.search)
            .hint_text(format!("{}  Search settings", icons::MAGNIFYING_GLASS))
            .margin(Margin::symmetric(10, 8))
            .desired_width(f32::INFINITY);
        ui.add(search);
        ui.add_space(14.0);
        let words = self.search.trim().to_lowercase();
        if !words.is_empty() {
            self.results(app, ui, &words);
            return;
        }
        let views = &app.state.views.map;
        if !views.is_empty() {
            heading(ui, "Open views");
            for view in views.values() {
                let page = Page::View(view.id);
                if entry(ui, self.page == page, None, &view.title(), Some(view.id)) {
                    self.page = page;
                }
            }
            ui.add_space(16.0);
        }
        for (title, pages) in [
            ("Application", &APPLICATION[..]),
            ("Extensions", &EXTENSIONS),
        ] {
            heading(ui, title);
            for &(page, icon) in pages {
                if entry(ui, self.page == page, Some(icon), page.title(), None) {
                    self.page = page;
                }
            }
            ui.add_space(16.0);
        }
    }

    fn results(&mut self, app: &ExplorerApp, ui: &mut Ui, words: &str) {
        let views = app.state.views.map.values().flat_map(|view| {
            let labels = view.setting_names().iter();
            labels.map(|label| (Page::View(view.id), *label, view.title()))
        });
        let others = ENTRIES.map(|(page, label)| (page, label, page.title().to_string()));
        let found = views.chain(others).filter(|(_, label, place)| {
            label.to_lowercase().contains(words) || place.to_lowercase().contains(words)
        });
        let found: Vec<_> = found.collect();
        if found.is_empty() {
            ui.weak("No setting matches. Try a shorter word.");
        }
        for (page, label, place) in found {
            let text = format!("{label}\n{place}");
            let button = egui::Button::new(text).fill(egui::Color32::TRANSPARENT);
            let button = button.stroke(Stroke::NONE).wrap();
            if ui.add_sized([ui.available_width(), 40.0], button).clicked() {
                self.page = page;
                self.search.clear();
            }
        }
    }

    fn page(&mut self, app: &mut ExplorerApp, ui: &mut Ui) {
        if let Page::View(id) = self.page {
            if app.state.views.map.contains_key(&id) {
                view_page(app, ui, id);
                return;
            }
            // Closed by a script.
            self.page = Page::Camera;
        }
        let area = egui::ScrollArea::vertical().id_salt(self.page.title());
        area.auto_shrink(false).show(ui, |ui| {
            widgets::centered(ui, |ui| {
                let developer = app.developer();
                match self.page {
                    Page::View(_) => {}
                    Page::Camera => camera_page(ui, &mut self.draft, developer),
                    Page::Appearance => appearance_page(app, ui, &mut self.draft),
                    Page::Data => data_page(ui, &mut self.draft),
                    Page::Ai => crate::ai::settings::ui(ui, &mut self.draft.ai, &mut self.ai),
                    Page::Plugins => plugin_manager::plugins_page(app, ui),
                    Page::Keys => plugin_manager::keys_page(app, ui),
                }
                ui.add_space(24.0);
            });
        });
    }

    /// Asks about unsaved changes. True if the settings may close.
    fn ask(&mut self, app: &mut ExplorerApp, ctx: &egui::Context) -> bool {
        let mut close = false;
        egui::Modal::new(egui::Id::unique("settings_unsaved")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Save your changes?");
            ui.label("Some settings were changed but not saved.");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::cta("Save changes", theme::of(ui).fill))
                    .clicked()
                {
                    close = self.save(app, ctx);
                    self.closing = close;
                }
                if ui.button("Discard").clicked() {
                    close = true;
                }
                if ui.button("Keep editing").clicked() {
                    self.closing = false;
                }
            });
        });
        close
    }
}

fn heading(ui: &mut Ui, text: &str) {
    let caption = theme::of(ui).caption(text, 12.5);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(caption);
    });
}

/// An entry of the navigation, with an icon or the number of a view.
fn entry(ui: &mut Ui, on: bool, icon: Option<&str>, text: &str, view: Option<u32>) -> bool {
    let p = theme::of(ui);
    let size = egui::vec2(ui.available_width(), 36.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, text));
    let line = match (response.has_focus(), on) {
        (true, _) => Stroke::new(2.0, theme::of(ui).focus),
        (_, true) => Stroke::new(1.0, p.current),
        _ => Stroke::NONE,
    };
    if on || response.hovered() || response.has_focus() {
        let inside = egui::StrokeKind::Inside;
        ui.painter().rect(rect, p.round(8), p.raised, line, inside);
    }
    let center = egui::pos2(rect.left() + 20.0, rect.center().y);
    if let Some(id) = view {
        let chip = egui::Rect::from_center_size(center, egui::Vec2::splat(20.0));
        theme::view_chip(ui.painter(), chip, id);
    }
    if let Some(icon) = icon {
        let color = if on { theme::of(ui).focus } else { p.muted };
        let font = egui::FontId::proportional(17.0);
        let middle = egui::Align2::CENTER_CENTER;
        ui.painter().text(center, middle, icon, font, color);
    }
    let left = rect.left() + 40.0;
    let galley = egui::WidgetText::from(RichText::new(text).color(p.text)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        rect.right() - 8.0 - left,
        egui::TextStyle::Body,
    );
    let at = egui::pos2(left, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, p.text);
    response.clicked()
}

/// Settings of an analysis view. The view itself stays visible above them.
fn view_page(app: &mut ExplorerApp, ui: &mut Ui, id: u32) {
    let palette = app.state.image.palette_rgb();
    let draw = crate::views::DrawCtx {
        range: app.state.image.range(),
        palette: &palette,
    };
    let Some(view) = app.state.views.map.get_mut(&id) else {
        return;
    };
    ui.push_id(("view_settings", id), |ui| {
        widgets::centered(ui, |ui| {
            let text = "Changes show right away.";
            if widgets::head(ui, &view.title(), text, widgets::restore_defaults()) {
                view.restore_defaults();
            }
            ui.horizontal(|ui| {
                let label = ui.label("Name");
                let default = view.default_title();
                let name = egui::TextEdit::singleline(&mut view.name)
                    .hint_text(default)
                    .char_limit(40)
                    .desired_width(280.0);
                ui.add(name).labelled_by(label.id);
            });
            ui.add_space(8.0);
            let height = match view.kind() {
                crate::views::ViewKind::Statistics => 70.0,
                _ => (ui.available_height() * 0.45).clamp(140.0, 380.0),
            };
            let frame = egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(Stroke::new(1.0, theme::of(ui).border))
                .corner_radius(theme::of(ui).round(10))
                .inner_margin(12);
            frame.show(ui, |ui| {
                let size = egui::vec2(ui.available_width(), height);
                ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), |ui| {
                    ui.set_min_size(size);
                    let mut inner = size;
                    if view.kind() == crate::views::ViewKind::Plot3d {
                        // The surface is fitted to the width and would be cut off.
                        inner.x = size.x.min(height * 1.8);
                    }
                    ui.allocate_ui_with_layout(inner, Layout::top_down(Align::Min), |ui| {
                        view.preview_ui(ui, &draw);
                    });
                });
            });
            ui.add_space(16.0);
        });
        let area = egui::ScrollArea::vertical().auto_shrink(false);
        area.show(ui, |ui| {
            widgets::centered(ui, |ui| {
                view.settings_ui(ui);
                ui.add_space(24.0);
            });
        });
    });
}

fn camera_page(ui: &mut Ui, p: &mut Prefs, developer: bool) {
    let text = "How racs-explorer finds cameras and talks to them.";
    if widgets::head(ui, "Camera connection", text, widgets::restore_defaults()) {
        let d = Prefs::default();
        p.auto_connect = d.auto_connect;
        p.auto_packet_size = d.auto_packet_size;
        p.override_packet_size = d.override_packet_size;
        p.gev_packet_size = d.gev_packet_size;
        p.timeout_ms = d.timeout_ms;
        p.discovery_timeout_ms = d.discovery_timeout_ms;
        p.grab_one_image = d.grab_one_image;
    }
    widgets::section(ui, "Startup", "", |ui| {
        ui.checkbox(&mut p.auto_connect, "Connect to the last camera at startup");
    });
    let text = "Larger packets need less processing time, but every network device on the way \
                must support them.";
    widgets::section(ui, "Packet size", text, |ui| {
        // (negotiate, fixed); the fixed size wins.
        let now = (
            p.auto_packet_size && !p.override_packet_size,
            p.override_packet_size,
        );
        let mut size = now;
        ui.radio_value(&mut size, (true, false), "Negotiate after connecting");
        ui.radio_value(&mut size, (false, true), "Use a fixed size");
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.add_enabled_ui(size.1, |ui| {
                let value = egui::DragValue::new(&mut p.gev_packet_size).range(576..=65535);
                widgets::number(ui, value, "bytes, 576 to 65535");
            });
        });
        ui.radio_value(&mut size, (false, false), "Keep what the camera is set to");
        if size != now {
            (p.auto_packet_size, p.override_packet_size) = size;
        }
    });
    widgets::section(ui, "Timeouts", "", |ui| {
        ui.label("Waiting for an image");
        let value = egui::DragValue::new(&mut p.timeout_ms).range(100..=2_000_000_000);
        widgets::number(ui, value, "ms");
        ui.add_space(8.0);
        ui.label("Searching for cameras, per network interface");
        let value = egui::DragValue::new(&mut p.discovery_timeout_ms).range(100..=10_000);
        widgets::number(ui, value, "ms");
    });
    if developer {
        widgets::section(ui, "Developer", "", |ui| {
            ui.checkbox(&mut p.grab_one_image, "Grab only one image");
        });
    }
}

fn appearance_page(app: &mut ExplorerApp, ui: &mut Ui, p: &mut Prefs) {
    let ctx = ui.ctx().clone();
    let mut theme = app.theme;
    let mut changed = false;
    if widgets::head(ui, "Appearance", "", widgets::restore_defaults()) {
        let d = Prefs::default();
        p.demo_mode = d.demo_mode;
        p.info_refresh_ms = d.info_refresh_ms;
        changed = theme != Theme::System;
        theme = Theme::System;
    }
    widgets::section(ui, "Theme", "Applies right away.", |ui| {
        changed |= theme_picker(ui, &mut theme);
    });
    if changed {
        let _ = app.dispatch(&ctx, AppAction::SetTheme { theme });
    }
    widgets::section(ui, "Presentation", "", |ui| {
        ui.checkbox(&mut p.demo_mode, "Start in presentation (demo) mode");
    });
    widgets::section(ui, "Info window", "", |ui| {
        ui.label("Refresh every");
        let value = egui::DragValue::new(&mut p.info_refresh_ms).range(1000..=600_000);
        widgets::number(ui, value.speed(500), "ms");
    });
}

/// A card with a small picture per theme. True if another one was chosen.
fn theme_picker(ui: &mut Ui, theme: &mut Theme) -> bool {
    const GAP: f32 = 12.0;
    let old = *theme;
    let width = ui.available_width();
    let columns = ((width + GAP) / (160.0 + GAP)).floor().clamp(1.0, 3.0);
    let size = egui::vec2((width - GAP * (columns - 1.0)) / columns, 132.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::splat(GAP);
        for row in theme::THEMES.chunks(columns as usize) {
            ui.horizontal(|ui| {
                for (option, name, _) in row {
                    if theme_card(ui, size, *option, name, old == *option).clicked() {
                        *theme = *option;
                    }
                }
            });
        }
    });
    let text = theme::THEMES.iter().find(|t| t.0 == *theme);
    let text = text.map_or("", |t| t.2);
    ui.label(RichText::new(text).color(theme::of(ui).muted));
    *theme != old
}

fn theme_card(ui: &mut Ui, size: egui::Vec2, theme: Theme, name: &str, on: bool) -> Response {
    const TEXT: f32 = 38.0;
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    let role = egui::Role::RadioButton;
    response.widget_info(|| egui::WidgetInfo::selected(role, enabled, on, name));
    let p = theme::of(ui);
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, p.round(10), p.surface);

    let [dark, light] = theme::palettes(theme);
    let mut picture = rect.shrink(6.0);
    picture.max.y = rect.bottom() - TEXT;
    if std::ptr::eq(dark, light) {
        theme_picture(&painter, picture, dark);
    } else {
        let (left, right) = picture.split_left_right_at_fraction(0.5);
        theme_picture(&painter, left, dark);
        theme_picture(&painter, right, light);
    }

    let middle = rect.bottom() - TEXT / 2.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let left = egui::Align2::LEFT_CENTER;
    painter.text(
        egui::pos2(rect.left() + 12.0, middle),
        left,
        name,
        font,
        p.text,
    );
    if on {
        let at = egui::pos2(rect.right() - 19.0, middle);
        let check = [(-5.0, 0.0), (-1.5, 3.5), (5.0, -4.0)];
        let check = check.map(|(x, y)| at + egui::vec2(x, y));
        painter.line(check.into(), Stroke::new(2.0, p.focus));
    }
    let line = match (on || response.has_focus(), response.hovered()) {
        (true, _) => Stroke::new(2.0, p.focus),
        (_, true) => Stroke::new(1.0, p.muted),
        _ => Stroke::new(1.0, p.outline),
    };
    painter.rect_stroke(rect, p.round(10), line, egui::StrokeKind::Inside);
    response
}

/// A window in the colours of `p`: title bar, card with text and a button.
fn theme_picture(painter: &egui::Painter, rect: egui::Rect, p: &theme::Palette) {
    let line = Stroke::new(1.0, p.border);
    let inside = egui::StrokeKind::Inside;
    painter.rect(rect, 0, p.bg, line, inside);
    let (bar, body) = rect.split_top_bottom_at_y(rect.top() + 16.0);
    painter.rect(bar, 0, p.surface, line, inside);
    painter.circle_filled(bar.left_center() + egui::vec2(9.0, 0.0), 2.5, p.accent);
    let card = body.shrink(7.0);
    painter.rect(card, p.round(6), p.surface, line, inside);
    let at = card.left_top() + egui::vec2(9.0, 10.0);
    let bar = |y, width, height| {
        egui::Rect::from_min_size(at + egui::vec2(0.0, y), egui::vec2(width, height))
    };
    let width = card.width() - 18.0;
    painter.rect_filled(bar(0.0, width * 0.8, 3.0), 0, p.text);
    painter.rect_filled(bar(8.0, width * 0.5, 3.0), 0, p.muted);
    painter.rect_filled(bar(17.0, 30.0, 10.0), p.round(4), p.accent);
}

fn data_page(ui: &mut Ui, p: &mut Prefs) {
    if widgets::head(ui, "Export and logging", "", widgets::restore_defaults()) {
        let d = Prefs::default();
        p.export_nan = d.export_nan;
        p.token_decoder_library = d.token_decoder_library;
        p.token_decoder_options = d.token_decoder_options;
        p.token_decoder_overlay = d.token_decoder_overlay;
        p.log_device_event_raw = d.log_device_event_raw;
    }
    widgets::section(ui, "Export", "", |ui| {
        ui.checkbox(&mut p.export_nan, "Convert 0 values to NaN");
    });
    widgets::section(ui, "Token decoder", "", |ui| {
        let label = ui.label("Library (file or folder)");
        let library = egui::TextEdit::singleline(&mut p.token_decoder_library)
            .font(egui::TextStyle::Monospace)
            .hint_text("Empty: $RX_TOKEN_DECODER_LIB, the program folder, the system");
        ui.add(library.desired_width(f32::INFINITY))
            .labelled_by(label.id);
        ui.add_space(6.0);
        let label = ui.label("Options");
        let options = egui::TextEdit::singleline(&mut p.token_decoder_options);
        let options = options.font(egui::TextStyle::Monospace);
        ui.add(options.desired_width(f32::INFINITY))
            .labelled_by(label.id);
        ui.add_space(6.0);
        let text = "Show the decoder overlay in the image";
        ui.checkbox(&mut p.token_decoder_overlay, text);
    });
    widgets::section(ui, "Log", "", |ui| {
        let text = "Log raw device event messages";
        ui.checkbox(&mut p.log_device_event_raw, text);
    });
}

impl ExplorerApp {
    pub(crate) fn open_settings(&mut self, page: Page) {
        match &mut self.settings {
            Some(settings) => {
                settings.page = page;
                settings.search.clear();
            }
            None => self.settings = Some(Settings::new(page, &self.state.prefs)),
        }
    }
}

/// Draws the settings over the whole window, if they are open.
pub fn show(app: &mut ExplorerApp, ui: &mut Ui) -> bool {
    let Some(mut settings) = app.settings.take() else {
        return false;
    };
    let ctx = ui.ctx().clone();
    let free = !settings.typing
        && !egui::Popup::is_any_open(&ctx)
        && ctx.memory(|m| m.top_modal_layer()).is_none();
    let mut close = free && ui.input(|i| i.key_pressed(Key::Escape));

    let pal = theme::of(ui);
    let border = Stroke::new(1.0, pal.border);
    let frame = |fill, x, y| {
        let frame = egui::Frame::new().fill(fill).stroke(border);
        frame.inner_margin(Margin::symmetric(x, y))
    };
    egui::Panel::top("settings_header")
        .frame(frame(pal.surface, 16, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("◆").color(theme::of(ui).accent).size(18.0));
                ui.label(RichText::new("Settings").strong().size(16.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let text = format!("{}  Close settings", icons::X);
                    let button = egui::Button::new(text).min_size(widgets::tall());
                    close |= ui.add(button).on_hover_text("Esc").clicked();
                    if let (Some(s), true) = (&app.state.session, app.state.live) {
                        ui.add_space(12.0);
                        let name = Some(s.info.model.as_str()).filter(|name| !name.is_empty());
                        let text = format!("●  {} is streaming", name.unwrap_or("Camera"));
                        ui.label(RichText::new(text).color(theme::of(ui).success));
                    }
                });
            });
        });
    let unsaved = settings.unsaved();
    if unsaved > 0 {
        egui::Panel::bottom("settings_save")
            .frame(frame(pal.surface, 24, 10))
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(theme::cta("Save changes", theme::of(ui).fill))
                        .clicked()
                    {
                        settings.save(app, &ctx);
                    }
                    let discard = egui::Button::new("Discard").min_size(widgets::tall());
                    if ui.add(discard).clicked() {
                        settings.discard();
                    }
                    ui.add_space(8.0);
                    ui.label(match unsaved {
                        1 => "1 unsaved change".to_string(),
                        n => format!("{n} unsaved changes"),
                    });
                });
            });
    }
    egui::Panel::left("settings_nav")
        .resizable(false)
        .exact_size(264.0)
        .frame(frame(pal.surface, 14, 18))
        .show(ui, |ui| {
            let area = egui::ScrollArea::vertical().auto_shrink(false);
            area.show(ui, |ui| settings.nav(app, ui));
        });
    egui::CentralPanel::default()
        .frame(frame(pal.bg, 28, 24))
        .show(ui, |ui| settings.page(app, ui));

    settings.typing = ctx.text_edit_focused();
    if close && settings.unsaved() > 0 {
        settings.closing = true;
        close = false;
    }
    if settings.closing {
        close = settings.ask(app, &ctx);
    }
    if !close && app.settings.is_none() {
        app.settings = Some(settings);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::test_rig::ScriptRig;
    use crate::views::ViewKind;

    fn settings(rig: &mut ScriptRig) -> &mut Settings {
        rig.app.settings.as_mut().expect("not open")
    }

    /// Clicks the last drawn text that is exactly this (modals are drawn last).
    fn click(rig: &mut ScriptRig, text: &str) {
        rig.drawn_texts(vec![]);
        let texts = rig.drawn_texts(vec![]);
        let found = texts.iter().rev().find(|(t, _)| t.trim() == text);
        let pos = found.unwrap_or_else(|| panic!("no '{text}'")).1.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        rig.drawn_texts(vec![egui::Event::PointerMoved(pos)]);
        rig.drawn_texts(vec![button(true)]);
        rig.drawn_texts(vec![button(false)]);
    }

    fn escape(rig: &mut ScriptRig) {
        // A closed modal counts for one more frame.
        rig.drawn_texts(vec![]);
        rig.drawn_texts(vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }

    #[test]
    fn preferences_wait_for_save() {
        let mut rig = ScriptRig::new();
        rig.dispatch(AppAction::ShowPreferences).unwrap();
        click(&mut rig, "Connect to the last camera at startup");
        assert!(!rig.app.state.prefs.auto_connect);
        assert_eq!(settings(&mut rig).unsaved(), 1);
        click(&mut rig, "Discard");
        assert_eq!(settings(&mut rig).unsaved(), 0);

        settings(&mut rig).draft.ai.enabled = true;
        settings(&mut rig).draft.timeout_ms = 1234;
        settings(&mut rig).draft.token_decoder_library = "/opt/decoder".into();
        // Changed elsewhere meanwhile: saving keeps it.
        rig.app.state.prefs.folders.tiff = "/tmp".into();
        click(&mut rig, "Save changes");
        let prefs = &rig.app.state.prefs;
        assert!(prefs.timeout_ms == 1234 && prefs.ai.enabled);
        assert_eq!(prefs.folders.tiff, "/tmp");
        assert_eq!(prefs.token_decoder_library, "/opt/decoder");
        assert_eq!(settings(&mut rig).unsaved(), 0);
        escape(&mut rig);
        assert!(rig.app.settings.is_none());
    }

    #[test]
    fn a_theme_applies_at_once() {
        let mut rig = ScriptRig::new();
        rig.app.open_settings(Page::Appearance);
        assert_eq!(rig.app.theme, Theme::System);
        for (name, theme) in [("Paper", Theme::Paper), ("Auto", Theme::System)] {
            click(&mut rig, name);
            assert_eq!(rig.app.theme, theme);
            assert_eq!(settings(&mut rig).unsaved(), 0);
        }
    }

    #[test]
    fn closing_asks_about_unsaved_changes() {
        let mut rig = ScriptRig::new();
        rig.app.open_settings(Page::Camera);
        rig.drawn_texts(vec![]);
        settings(&mut rig).draft.timeout_ms = 1234;
        escape(&mut rig);
        click(&mut rig, "Keep editing");
        assert_eq!(settings(&mut rig).draft.timeout_ms, 1234);
        escape(&mut rig);
        click(&mut rig, "Discard");
        assert!(rig.app.settings.is_none());
        assert_eq!(rig.app.state.prefs, Prefs::default());
    }

    #[test]
    fn every_page_draws_and_closed_views_are_left() {
        let mut rig = ScriptRig::new();
        let mut pages = vec![Page::Camera, Page::Appearance, Page::Data, Page::Ai];
        pages.extend([Page::Plugins, Page::Keys]);
        for kind in [ViewKind::LinePlot, ViewKind::Plot3d, ViewKind::Statistics] {
            rig.dispatch(AppAction::CreateView { kind, shape: None })
                .unwrap();
        }
        let views: Vec<u32> = rig.app.state.views.map.keys().copied().collect();
        pages.extend(views.iter().map(|id| Page::View(*id)));
        for page in pages {
            rig.app.open_settings(page);
            rig.drawn_texts(vec![]);
            assert_eq!(settings(&mut rig).page, page);
        }
        let view = *views.last().unwrap();
        rig.dispatch(AppAction::CloseView { view }).unwrap();
        rig.drawn_texts(vec![]);
        assert_eq!(settings(&mut rig).page, Page::Camera);
    }

    #[test]
    fn search_finds_settings_of_views() {
        let mut rig = ScriptRig::new();
        let (kind, shape) = (ViewKind::LinePlot, None);
        rig.dispatch(AppAction::CreateView { kind, shape }).unwrap();
        let id = *rig.app.state.views.map.keys().last().unwrap();
        rig.app.state.views.map.get_mut(&id).unwrap().name = "Seam".into();
        rig.app.open_settings(Page::Camera);
        settings(&mut rig).search = "line col".into();
        click(&mut rig, "Line colors\nSeam");
        assert_eq!(settings(&mut rig).page, Page::View(id));
    }
}

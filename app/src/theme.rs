//! Look & feel: the colour themes on top of egui's defaults. Dark, Light and Paper are those of
//! racs-webapp (`ng-racs-ui/styles/_tokens.scss`), Cobalt is the first theme of racs-explorer.
//! Everything drawn by hand takes its colours and corners from [`of`].

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};

use crate::actions::Theme;

/// Colours and shapes of one theme.
#[derive(Debug)]
pub struct Palette {
    pub dark: bool,
    /// App background behind panels.
    pub bg: Color32,
    /// Cards, bars.
    pub surface: Color32,
    /// Raised element inside a card (pill, input).
    pub raised: Color32,
    /// Analysis views and the image.
    pub pane: Color32,
    /// Text fields, the area around the image.
    pub field: Color32,
    pub border: Color32,
    /// Outline of buttons.
    pub outline: Color32,
    /// Outline of editable controls, ≥ 3:1 against the surfaces.
    pub control: Color32,
    pub text: Color32,
    pub muted: Color32,

    /// Brand accent (buttons, selection, live indicators).
    pub accent: Color32,
    /// Accent of focus rings and icons.
    pub focus: Color32,
    /// Accent dark enough for white text (≥ 4.5:1).
    pub fill: Color32,
    /// "Live" / connected.
    pub success: Color32,
    /// Errors.
    pub danger: Color32,
    pub warn: Color32,
    /// Warnings as text on a surface.
    pub warn_text: Color32,
    pub link: Color32,
    /// Outline of the current entry of a navigation.
    pub current: Color32,
    /// The live frame rate and the small curves next to it.
    pub live_value: Color32,
    pub spark: Color32,
    /// Background of the 3D view, top and bottom.
    pub scene: [Color32; 2],
    pub scene_text: Color32,
    /// Keywords, strings and numbers in code.
    pub code: [Color32; 3],
    /// Link the analysis views to their shapes in the image (light enough for dark text).
    pub views: [Color32; 6],

    /// Corners are at most this round.
    max_radius: u8,
    /// Instrument look: buttons, selections and Stop are outlined instead of filled.
    outlined: bool,
    /// Captions are monospace capitals.
    caps: bool,
    /// IBM Plex instead of egui's fonts.
    plex: bool,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const VIEWS_LIGHT: [Color32; 6] = [
    rgb(0x3584e2),
    rgb(0xb97227),
    rgb(0x00909f),
    rgb(0x8176d9),
    rgb(0x808829),
    rgb(0xd55181),
];

static DARK: Palette = Palette {
    dark: true,
    bg: rgb(0x0c0e10),
    surface: rgb(0x121518),
    raised: rgb(0x181c20),
    pane: rgb(0x121518),
    field: rgb(0x0c0e10),
    border: rgb(0x23282d),
    outline: rgb(0x343b42),
    control: rgb(0x6a727a),
    text: rgb(0xe4e7ea),
    muted: rgb(0x8b939b),
    accent: rgb(0xd62938),
    focus: rgb(0xd62938),
    fill: rgb(0xd62938),
    success: rgb(0x3fb950),
    danger: rgb(0xf0524a),
    warn: rgb(0xd4a72c),
    warn_text: rgb(0xd4a72c),
    link: rgb(0x6ba6ef),
    current: rgb(0xd62938),
    live_value: rgb(0xe4e7ea),
    spark: rgb(0x8b939b),
    scene: [rgb(0x0c0e10); 2],
    scene_text: rgb(0x8b939b),
    code: [rgb(0x6ba6ef), rgb(0x86efac), rgb(0xfdba74)],
    views: [
        rgb(0x3987e5),
        rgb(0xc27a2e),
        rgb(0x1f9aa9),
        rgb(0x9085e9),
        rgb(0x929b3a),
        rgb(0xd55181),
    ],
    max_radius: 2,
    outlined: true,
    caps: true,
    plex: true,
};

static LIGHT: Palette = Palette {
    dark: false,
    bg: rgb(0xeceff2),
    surface: rgb(0xf8f9fa),
    raised: rgb(0xe4e8eb),
    pane: rgb(0xf8f9fa),
    field: rgb(0xeceff2),
    border: rgb(0xd6dbe0),
    outline: rgb(0xbcc3ca),
    control: rgb(0x757c84),
    text: rgb(0x14181c),
    muted: rgb(0x545c64),
    accent: rgb(0xc41f2e),
    focus: rgb(0xc41f2e),
    fill: rgb(0xc41f2e),
    success: rgb(0x1a7f37),
    danger: rgb(0xcf2a24),
    warn: rgb(0x946300),
    warn_text: rgb(0x946300),
    link: rgb(0x1f5fb0),
    current: rgb(0xc41f2e),
    live_value: rgb(0x14181c),
    spark: rgb(0x545c64),
    scene: [rgb(0xeceff2); 2],
    scene_text: rgb(0x545c64),
    code: [rgb(0x1f5fb0), rgb(0x15703a), rgb(0xa04a08)],
    views: VIEWS_LIGHT,
    max_radius: 2,
    outlined: true,
    caps: true,
    plex: true,
};

static PAPER: Palette = Palette {
    dark: false,
    bg: rgb(0xf4f2ed),
    surface: rgb(0xfcfbf8),
    raised: rgb(0xebe8e1),
    pane: rgb(0xfcfbf8),
    field: rgb(0xf4f2ed),
    border: rgb(0xe0dcd3),
    outline: rgb(0xcbc5b9),
    control: rgb(0x7d776c),
    text: rgb(0x22201c),
    muted: rgb(0x615c53),
    accent: rgb(0xc22333),
    focus: rgb(0xc22333),
    fill: rgb(0xc22333),
    success: rgb(0x2a7a3b),
    danger: rgb(0xc8322a),
    warn: rgb(0x8f6106),
    warn_text: rgb(0x8f6106),
    link: rgb(0x1f5fb0),
    current: rgb(0xc22333),
    live_value: rgb(0x22201c),
    spark: rgb(0x615c53),
    scene: [rgb(0xf4f2ed); 2],
    scene_text: rgb(0x615c53),
    code: [rgb(0x1f5fb0), rgb(0x15703a), rgb(0xa04a08)],
    views: VIEWS_LIGHT,
    max_radius: 6,
    outlined: true,
    caps: false,
    plex: true,
};

static COBALT_DARK: Palette = Palette {
    dark: true,
    bg: rgb(0x0d0f14),
    surface: rgb(0x161921),
    raised: rgb(0x1f232e),
    pane: rgb(0x0d0f14),
    field: rgb(0x0a0c10),
    border: rgb(0x2a2f3c),
    outline: rgb(0x2a2f3c),
    control: rgb(0x626a7e),
    text: rgb(0xe5e7eb),
    muted: rgb(0x8c93a3),
    accent: rgb(0x4f7cff),
    focus: rgb(0x6891ff),
    fill: rgb(0x2f5fe6),
    success: rgb(0x22c55e),
    danger: rgb(0xef4444),
    warn: rgb(0xf59e0b),
    warn_text: rgb(0xf59e0b),
    link: rgb(0x8fabff),
    current: rgb(0x2a2f3c),
    live_value: rgb(0x6891ff),
    spark: rgb(0x4f7cff),
    scene: [rgb(0x212633), rgb(0x0a0b0f)],
    scene_text: rgb(0x969696),
    code: [rgb(0x6891ff), rgb(0x86efac), rgb(0xfdba74)],
    views: [
        rgb(0x8fb0ff),
        rgb(0xffb454),
        rgb(0x5eead4),
        rgb(0xf9a8d4),
        rgb(0xbef264),
        rgb(0xd8b4fe),
    ],
    max_radius: u8::MAX,
    outlined: false,
    caps: false,
    plex: false,
};

static COBALT_LIGHT: Palette = Palette {
    dark: false,
    bg: rgb(0xf3f5f9),
    surface: rgb(0xffffff),
    raised: rgb(0xf1f3f8),
    pane: rgb(0xf3f5f9),
    field: rgb(0xffffff),
    border: rgb(0xdee2ea),
    outline: rgb(0xdee2ea),
    control: rgb(0x838b9d),
    text: rgb(0x111827),
    muted: rgb(0x646c7d),
    warn_text: rgb(0x8a4b08),
    link: rgb(0x2450c9),
    current: rgb(0xdee2ea),
    code: [rgb(0x2f5fe6), rgb(0x15803d), rgb(0xb45309)],
    ..COBALT_DARK
};

/// The themes to choose from: name and what it looks like.
pub const THEMES: [(Theme, &str, &str); 6] = [
    (
        Theme::System,
        "Auto",
        "Dark or Light, following the system.",
    ),
    (Theme::Dark, "Dark", "The instrument panel."),
    (Theme::Light, "Light", "The instrument panel on light grey."),
    (
        Theme::Paper,
        "Paper",
        "Warm paper tones and a softer style.",
    ),
    (
        Theme::CobaltDark,
        "Cobalt dark",
        "Blue accent on dark slate, rounded.",
    ),
    (
        Theme::CobaltLight,
        "Cobalt light",
        "Blue accent on white, rounded.",
    ),
];

/// What `theme` shows while the system is dark, and while it is light.
pub fn palettes(theme: Theme) -> [&'static Palette; 2] {
    match theme {
        Theme::System => [&DARK, &LIGHT],
        Theme::Dark => [&DARK; 2],
        Theme::Light => [&LIGHT; 2],
        Theme::Paper => [&PAPER; 2],
        Theme::CobaltDark => [&COBALT_DARK; 2],
        Theme::CobaltLight => [&COBALT_LIGHT; 2],
    }
}

fn chosen() -> egui::Id {
    egui::Id::unique("chosen_theme")
}

/// The palette in use.
pub fn of(ui: &egui::Ui) -> &'static Palette {
    of_ctx(ui.ctx())
}

pub fn of_ctx(ctx: &egui::Context) -> &'static Palette {
    let theme = ctx.data(|d| d.get_temp(chosen())).unwrap_or(Theme::System);
    let [dark, light] = palettes(theme);
    match ctx.theme() {
        egui::Theme::Dark => dark,
        egui::Theme::Light => light,
    }
}

/// Switches to `theme`.
pub fn apply(ctx: &egui::Context, theme: Theme) {
    let [dark, light] = palettes(theme);
    ctx.data_mut(|d| d.insert_temp(chosen(), theme));
    ctx.set_visuals_of(egui::Theme::Dark, visuals(dark));
    ctx.set_visuals_of(egui::Theme::Light, visuals(light));
    ctx.set_theme(match (theme, dark.dark) {
        (Theme::System, _) => egui::ThemePreference::System,
        (_, true) => egui::ThemePreference::Dark,
        (_, false) => egui::ThemePreference::Light,
    });
    crate::icons::install(ctx, dark.plex);
}

impl Palette {
    /// Corners of `radius`, less in themes with sharper ones.
    pub fn round(&self, radius: u8) -> CornerRadius {
        CornerRadius::same(radius.min(self.max_radius))
    }

    /// A connected camera that is not streaming; a red accent would look like an error.
    pub fn idle(&self) -> Color32 {
        if self.outlined {
            self.text
        } else {
            self.accent
        }
    }

    /// Fill, text and outline of something selected; `fill` is for themes that fill it.
    pub fn selected(&self, fill: Color32) -> (Color32, Color32, Color32) {
        if self.outlined {
            (self.surface, self.text, self.accent)
        } else {
            (fill, Color32::WHITE, fill)
        }
    }

    fn selected_button(&self, text: egui::RichText) -> egui::Button<'static> {
        let (fill, color, line) = self.selected(self.accent);
        let line = Stroke::new(if self.outlined { 1.0 } else { 0.0 }, line);
        egui::Button::new(text.color(color)).fill(fill).stroke(line)
    }

    /// The name of a value, at the size of text.
    pub fn name(&self, text: &str) -> egui::RichText {
        self.caption(text, if self.caps { 12.0 } else { 14.0 })
    }

    /// A small caption above or beside a value.
    pub fn caption(&self, text: &str, size: f32) -> egui::RichText {
        let caption = if self.caps {
            let text = egui::RichText::new(text.to_uppercase());
            text.family(FontFamily::Monospace).extra_letter_spacing(0.6)
        } else {
            egui::RichText::new(text)
        };
        caption.size(size).color(self.muted)
    }

    /// Caption of a metric tile.
    pub fn tile_caption(&self, text: &str) -> egui::RichText {
        if self.plex {
            self.caption(text, 10.5)
        } else {
            self.caption(&text.to_uppercase(), 10.5).strong()
        }
    }

    /// Font of big numbers.
    pub fn numbers(&self) -> FontFamily {
        if self.plex {
            FontFamily::Monospace
        } else {
            FontFamily::Proportional
        }
    }

    /// Colour that links an analysis view to its shapes in the image.
    pub fn view_color(&self, id: u32) -> Color32 {
        self.views[id.saturating_sub(1) as usize % self.views.len()]
    }
}

fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    let r = p.round(8);
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = p.round(12);
    v.menu_corner_radius = p.round(10);
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.raised;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;
    if p.outlined {
        v.hyperlink_color = p.link;
        v.selection.bg_fill = p.accent.linear_multiply(if p.dark { 0.45 } else { 0.2 });
        v.selection.stroke = Stroke::new(1.0, p.text);
    } else {
        v.hyperlink_color = p.accent;
        v.selection.bg_fill = p.accent.linear_multiply(if p.dark { 0.55 } else { 0.35 });
        v.selection.stroke = Stroke::new(1.0, p.accent);
    }

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;
    for (s, fill) in [
        (&mut w.inactive, p.raised),
        (&mut w.hovered, p.border),
        (&mut w.active, p.accent.linear_multiply(0.6)),
        (&mut w.open, p.raised),
    ] {
        s.bg_fill = fill;
        s.weak_bg_fill = fill;
        s.corner_radius = r;
        s.expansion = 0.0;
    }
    w.inactive.bg_stroke = Stroke::new(1.0, p.outline);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.bg_stroke = Stroke::new(1.0, p.accent.linear_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.5, p.text);
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    // Also the colour of `.strong()` text.
    w.active.fg_stroke = Stroke::new(1.5, if p.dark { Color32::WHITE } else { p.text });
    w.open.bg_stroke = Stroke::new(1.0, p.outline);
    if p.outlined {
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        // Rails of sliders and check boxes.
        w.inactive.bg_fill = p.border;
        w.hovered.weak_bg_fill = p.raised;
        w.hovered.bg_stroke.color = p.muted;
        w.active.weak_bg_fill = p.raised;
    }
    v
}

/// Installs fonts, text sizes and spacing, and `theme`.
pub fn install(ctx: &egui::Context, theme: Theme) {
    apply(ctx, theme);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(20.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = Margin::same(8);
        s.spacing.window_margin = Margin::same(14);
    });
}

/// A filled call-to-action button (Start / Stop / Connect).
pub fn cta(text: impl Into<String>, fill: Color32) -> egui::Button<'static> {
    egui::Button::new(
        egui::RichText::new(text.into())
            .color(Color32::WHITE)
            .strong(),
    )
    .fill(fill)
    .stroke(Stroke::NONE)
    .min_size(egui::vec2(0.0, 32.0))
}

/// Button that ends something running: not to be taken for the main action.
pub fn stop(p: &Palette, text: &str) -> egui::Button<'static> {
    if !p.outlined {
        return cta(text, p.danger);
    }
    egui::Button::new(egui::RichText::new(text).color(p.danger))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, p.danger))
}

/// Card frame used in the sidebar and the empty state.
pub fn card(ui: &egui::Ui) -> egui::Frame {
    let p = of(ui);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(p.round(10))
        .inner_margin(Margin::same(12))
}

/// The view's number on its colour (tabs and shapes in the image).
pub fn view_chip(painter: &egui::Painter, rect: egui::Rect, id: u32) {
    let p = of_ctx(painter.ctx());
    painter.rect_filled(rect, p.round(5), p.view_color(id));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        id,
        FontId::proportional(11.5),
        Color32::from_rgb(10, 12, 16),
    );
}

/// Small rounded status dot.
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// Compact toolbar button: an icon (optionally with text) and a tooltip.
pub fn tool_button(ui: &mut egui::Ui, icon: &str, text: &str, tip: &str) -> egui::Response {
    let label = if text.is_empty() {
        icon.to_string()
    } else {
        format!("{icon}  {text}")
    };
    ui.add(egui::Button::new(egui::RichText::new(label).size(15.0)).frame_when_inactive(false))
        .on_hover_text(tip)
}

/// Toolbar toggle (icon + optional text), accent-filled when on.
pub fn tool_toggle(
    ui: &mut egui::Ui,
    on: &mut bool,
    icon: &str,
    text: &str,
    tip: &str,
) -> egui::Response {
    let label = if text.is_empty() {
        icon.to_string()
    } else {
        format!("{icon}  {text}")
    };
    let text = egui::RichText::new(label).size(15.0);
    let b = if *on {
        of(ui).selected_button(text)
    } else {
        egui::Button::new(text).frame_when_inactive(false)
    };
    let mut r = ui.add(b).on_hover_text(tip);
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r
}

/// Header toggle for a side panel: quieter than [`tool_toggle`], it only shows what is open.
pub fn panel_toggle(ui: &mut egui::Ui, on: &mut bool, icon: &str, text: &str, tip: &str) {
    let p = of(ui);
    let (fill, line) = if *on {
        (p.raised, p.border)
    } else {
        (Color32::TRANSPARENT, Color32::TRANSPARENT)
    };
    let b = egui::Button::selectable(
        *on,
        egui::RichText::new(format!("{icon}  {text}")).color(p.text),
    )
    .fill(fill)
    .stroke(Stroke::new(1.0, line));
    if ui.add(b).on_hover_text(tip).clicked() {
        *on = !*on;
    }
}

/// Segmented control: one selectable pill per option, grouped in a rounded frame.
/// Returns true when the selection changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let p = of(ui);
    let mut changed = false;
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(p.round(8))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                // The first option is at the left in every layout.
                let mut options: Vec<_> = options.iter().collect();
                if ui.layout().prefer_right_to_left() {
                    options.reverse();
                }
                for (v, label, tip) in options {
                    let sel = *value == *v;
                    let text = egui::RichText::new(*label).size(15.0);
                    let b = if sel {
                        p.selected_button(text)
                    } else {
                        egui::Button::new(text)
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                    };
                    let b = b.corner_radius(p.round(6));
                    if ui.add(b).on_hover_text(*tip).clicked() && !sel {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Thin vertical divider between toolbar groups.
pub fn divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn colours_are_readable() {
        for (theme, name, _) in THEMES {
            for p in palettes(theme) {
                for back in [p.bg, p.surface] {
                    assert!(contrast(p.text, back) >= 7.0, "{name}: text");
                    assert!(contrast(p.muted, back) >= 4.5, "{name}: muted");
                    assert!(contrast(p.link, back) >= 4.5, "{name}: link");
                    assert!(contrast(p.control, back) >= 3.0, "{name}: control");
                    if p.outlined {
                        // Cobalt keeps its colours as they were.
                        for c in [p.success, p.danger, p.warn] {
                            assert!(contrast(c, back) >= 4.2, "{name}: {c:?}");
                        }
                    }
                }
                assert!(contrast(Color32::WHITE, p.fill) >= 4.5, "{name}: fill");
                for c in p.views {
                    assert!(contrast(c, rgb(0x0a0c10)) >= 4.5, "{name}: view {c:?}");
                }
            }
        }
    }

    #[test]
    fn the_chosen_theme_is_in_use() {
        let ctx = egui::Context::default();
        for (theme, name, _) in THEMES {
            install(&ctx, theme);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let p = of(ui);
                assert!(
                    palettes(theme).iter().any(|x| std::ptr::eq(*x, p)),
                    "{name}"
                );
                assert_eq!(ui.visuals().dark_mode, p.dark, "{name}");
                assert_eq!(ui.visuals().panel_fill, p.bg, "{name}");
            });
            out.textures_delta.clear();
        }
    }
}

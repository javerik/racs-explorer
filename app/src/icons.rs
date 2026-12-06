//! Phosphor icons (https://phosphoricons.com, MIT; font vendored from egui-phosphor 0.14 in
//! `app/assets/fonts/`, because that crate targets egui 0.36). The font is a fallback of the
//! proportional family, so icons mix with text: `format!("{} Start", icons::PLAY)`.

#![allow(dead_code)]

pub const PLAY: &str = "\u{E3D0}";
pub const STOP: &str = "\u{E46C}";
pub const CAMERA: &str = "\u{E10E}";
pub const CURSOR: &str = "\u{E1DC}";
pub const SELECTION: &str = "\u{E69A}";
pub const LINE_SEGMENT: &str = "\u{E6D2}";
pub const PALETTE: &str = "\u{E6C8}";
pub const ARROWS_OUT: &str = "\u{E0A2}";
pub const FRAME_CORNERS: &str = "\u{E626}";
pub const CROP: &str = "\u{E1D4}";
pub const ARROW_COUNTER_CLOCKWISE: &str = "\u{E038}";
pub const MAGNIFYING_GLASS: &str = "\u{E30C}";
pub const PLUS: &str = "\u{E3D4}";
pub const CHART_LINE: &str = "\u{E154}";
pub const CUBE: &str = "\u{E1DA}";
pub const CHART_BAR: &str = "\u{E150}";
pub const LIST: &str = "\u{E2F0}";
pub const GEAR: &str = "\u{E270}";
pub const FOLDER_OPEN: &str = "\u{E256}";
pub const FLOPPY_DISK: &str = "\u{E248}";
pub const EXPORT: &str = "\u{EAF0}";
pub const PLUGS_CONNECTED: &str = "\u{EB5A}";
pub const PLUGS: &str = "\u{EB56}";
pub const X: &str = "\u{E4F6}";
pub const INFO: &str = "\u{E2CE}";
pub const SLIDERS_HORIZONTAL: &str = "\u{E434}";
pub const TERMINAL_WINDOW: &str = "\u{EAE8}";
pub const MAGIC_WAND: &str = "\u{E6B6}";
pub const QUESTION: &str = "\u{E3E8}";
pub const ARROWS_CLOCKWISE: &str = "\u{E094}";
pub const TREE_STRUCTURE: &str = "\u{E67C}";
pub const SIDEBAR_SIMPLE: &str = "\u{EC24}";
pub const APERTURE: &str = "\u{E00A}";
pub const IMAGE: &str = "\u{E2CA}";
pub const NETWORK: &str = "\u{EDDE}";
pub const WARNING: &str = "\u{E4E0}";
pub const CORNERS_OUT: &str = "\u{E1D0}";
pub const SQUARES_FOUR: &str = "\u{E464}";
pub const EYE: &str = "\u{E220}";
pub const LOCK_SIMPLE: &str = "\u{E308}";
pub const DOWNLOAD_SIMPLE: &str = "\u{E20C}";
pub const UPLOAD_SIMPLE: &str = "\u{E4C0}";
pub const FILE_TEXT: &str = "\u{E23A}";
pub const ARROWS_HORIZONTAL: &str = "\u{EB06}";
pub const HASH: &str = "\u{E2A2}";
pub const CHART_SCATTER: &str = "\u{EAAC}";
pub const PROHIBIT: &str = "\u{E3DE}";
pub const RULER: &str = "\u{E6B8}";
pub const GRID_FOUR: &str = "\u{E296}";
pub const ARROWS_VERTICAL: &str = "\u{EB04}";
pub const STACK: &str = "\u{E466}";
pub const LIST_BULLETS: &str = "\u{E2F2}";
pub const TREND_UP: &str = "\u{E4AE}";
pub const DOTS_NINE: &str = "\u{E1FC}";
pub const CUBE_TRANSPARENT: &str = "\u{EC7C}";
pub const CROSSHAIR_SIMPLE: &str = "\u{E1D8}";
pub const NUMBER_ZERO: &str = "\u{E386}";
pub const STAR: &str = "\u{E46A}";
pub const CARET_DOWN: &str = "\u{E136}";
pub const ARROW_SQUARE_OUT: &str = "\u{E5DE}";
pub const ARROW_SQUARE_IN: &str = "\u{E5DC}";
pub const COLUMNS: &str = "\u{E546}";
pub const ROWS: &str = "\u{E5A2}";
pub const ARROW_CLOCKWISE: &str = "\u{E036}";
pub const CHAT_CIRCLE: &str = "\u{E168}";
pub const COPY: &str = "\u{E1CA}";
pub const PAPER_PLANE_RIGHT: &str = "\u{E396}";
pub const LIGHTNING: &str = "\u{E2DE}";

/// Registers the icon font as a fallback of the proportional family. `plex`: text is in IBM Plex
/// (SIL Open Font License), with egui's fonts for what it lacks.
pub fn install(ctx: &egui::Context, plex: bool) {
    use egui::FontFamily::{Monospace, Proportional};
    let mut fonts = egui::FontDefinitions::default();
    if plex {
        let sans: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans.ttf");
        let mono: &[u8] = include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf");
        for (family, name, data) in [
            (Proportional, "plex-sans", sans),
            (Monospace, "plex-mono", mono),
        ] {
            let data = egui::FontData::from_static(data);
            fonts.font_data.insert(name.into(), data.into());
            let keys = fonts.families.entry(family).or_default();
            keys.insert(0, name.into());
        }
    }
    fonts.font_data.insert(
        "phosphor".into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Phosphor.ttf"
        ))),
    );
    if let Some(keys) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        let at = keys.len().min(1);
        keys.insert(at, "phosphor".into());
    }
    ctx.set_fonts(fonts);
}

//! Saved window layouts (#20): panels, side-panel widths, the plot-area split with its views, the
//! docks of script panels and the hidden stock parts (#31). `get`/`apply` work on the live app; `save`/`load`/`list` use JSON
//! files below `eframe::storage_dir("racs-explorer")/layouts`.
//!
//! A layout that names a view or script panel which is no longer there is applied without that
//! part; the reason is written to the app log.

use std::path::PathBuf;

use rx_data::plot_area::PlotArea;
use rx_script::{HostRequest, HostValue};
use serde::{Deserialize, Serialize};

use crate::app::ExplorerApp;

/// Side-panel widths in points; missing ones keep their current width.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PanelWidths {
    pub cameras: Option<f32>,
    pub features: Option<f32>,
    pub details: Option<f32>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawWidths {
    cameras: Option<f32>,
    features: Option<f32>,
    details: Option<f32>,
}

impl<'de> Deserialize<'de> for PanelWidths {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // An empty Lua table reaches us as an empty list, not an object.
        let value = serde_json::Value::deserialize(deserializer)?;
        let raw = match value {
            serde_json::Value::Array(items) if items.is_empty() => RawWidths::default(),
            value => serde_json::from_value(value).map_err(serde::de::Error::custom)?,
        };
        Ok(Self {
            cameras: raw.cameras,
            features: raw.features,
            details: raw.details,
        })
    }
}

impl PanelWidths {
    fn entries(&self) -> impl Iterator<Item = (&'static str, f32)> {
        [
            ("cameras", self.cameras),
            ("features", self.features),
            ("details", self.details),
        ]
        .into_iter()
        .filter_map(|(name, width)| width.map(|w| (name, w)))
    }
}

/// A script panel and where it is docked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptPanel {
    pub id: String,
    pub owner: String,
    pub side: String,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

impl Default for ScriptPanel {
    fn default() -> Self {
        Self {
            id: String::new(),
            owner: String::new(),
            side: "right".into(),
            width: None,
            height: None,
        }
    }
}

/// The complete layout a script can read, change and store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub features: bool,
    pub cameras: bool,
    /// `info`, `log` or absent when the Details drawer is closed.
    pub details: Option<String>,
    pub widths: PanelWidths,
    pub plot: PlotArea,
    pub script_panels: Vec<ScriptPanel>,
    /// Hidden stock parts (`rx.ui.stock` ids); absent in layouts saved before #31.
    pub hidden: Vec<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            features: true,
            cameras: true,
            details: None,
            widths: PanelWidths::default(),
            plot: PlotArea::default(),
            script_panels: Vec::new(),
            hidden: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct State {
    /// Widths seen while drawing the panels.
    widths: PanelWidths,
    /// Widths from a layout that the next frame should apply.
    pending: Option<PanelWidths>,
}

impl Layout {
    /// The current layout.
    pub fn get(app: &ExplorerApp) -> Self {
        let (features, cameras, details) = app.panels_shown();
        let widths = app.scripting.layouts.widths.clone();
        let script_panels = app
            .scripting
            .ui
            .windows()
            .iter()
            .filter(|window| !window.is_central())
            .map(|window| {
                let tree = window.tree();
                ScriptPanel {
                    id: tree.id.clone(),
                    owner: window.owner.clone(),
                    side: window.side().to_string(),
                    width: tree.number("width").map(|v| v as f32),
                    height: tree.number("height").map(|v| v as f32),
                }
            })
            .collect();
        Self {
            features,
            cameras,
            details: details.map(str::to_string),
            widths,
            plot: app.plot_area().clone(),
            script_panels,
            hidden: app.scripting.stock.hidden().ids(),
        }
    }

    /// Applies the layout; views and script panels that are gone are skipped with a log line.
    pub fn apply(self, app: &mut ExplorerApp, ctx: &egui::Context) {
        app.set_panels_shown(self.features, self.cameras, self.details.as_deref());

        let mut plot = self.plot;
        let missing: Vec<u32> = plot.ids().filter(|id| !app.view_exists(*id)).collect();
        for id in missing {
            app.log_line(format!("Layout: view {id} no longer exists, skipped"));
        }
        plot.retain(|id| app.view_exists(id));
        app.set_plot_area(plot);

        app.scripting.layouts.widths = self.widths.clone();
        app.scripting.layouts.pending = Some(self.widths);

        let mut gone = Vec::new();
        {
            let windows = app.scripting.ui.windows_mut();
            for panel in &self.script_panels {
                match windows.iter_mut().find(|w| w.tree().id == panel.id) {
                    Some(window) => window.apply_layout(&panel.side, panel.width, panel.height),
                    None => gone.push(panel.clone()),
                }
            }
        }
        for panel in gone {
            app.log_line(format!(
                "Layout: script panel '{}' ({}) is not available, skipped",
                panel.id, panel.owner
            ));
        }

        // Replaces what the previous layout hid.
        if app.scripting.stock.ignores_layouts() && !self.hidden.is_empty() {
            app.log_line("Layout: hidden stock parts ignored (--reset-gui)");
        }
        for id in app.scripting.stock.set_layout(&self.hidden) {
            app.log_line(format!("Layout: unknown stock part '{id}', skipped"));
        }
        ctx.request_repaint();
    }
}

/// Applies widths from a layout to the panels drawn in this frame.
pub fn apply_panel_widths(app: &mut ExplorerApp, ui: &egui::Ui) {
    let Some(pending) = app.scripting.layouts.pending.take() else {
        return;
    };
    for (name, width) in pending.entries() {
        let id = ui.scope_id().with_salt(egui::IdSalt::new(name));
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 1.0));
        let state = egui::PanelState { outer_rect: rect };
        ui.ctx().data_mut(|d| d.insert_persisted(id, state));
    }
}

/// Remembers the width a panel was drawn with, for [`Layout::get`].
pub fn remember_panel(app: &mut ExplorerApp, name: &str, width: f32) {
    let widths = &mut app.scripting.layouts.widths;
    match name {
        "cameras" => widths.cameras = Some(width),
        "features" => widths.features = Some(width),
        "details" => widths.details = Some(width),
        _ => {}
    }
}

/// Answers a `layout_*` request of `rx.ui`.
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, req: HostRequest) {
    match req.op.as_str() {
        "layout_get" => match to_host(&Layout::get(app)) {
            Ok(value) => req.reply.ok(vec![value]),
            Err(e) => req.reply.fail(e),
        },
        "layout_apply" => {
            let Some(value) = req.args.first() else {
                return req.reply.fail("no layout");
            };
            match from_host::<Layout>(value.clone()) {
                Ok(layout) => {
                    layout.apply(app, ctx);
                    req.reply.ok(vec![]);
                }
                Err(e) => req.reply.fail(e),
            }
        }
        "layout_save" => {
            let Some(HostValue::Str(name)) = req.args.first() else {
                return req.reply.fail("no name");
            };
            match save(app, name) {
                Ok(name) => req.reply.ok(vec![name.into()]),
                Err(e) => req.reply.fail(e),
            }
        }
        "layout_load" => {
            let Some(HostValue::Str(name)) = req.args.first() else {
                return req.reply.fail("no name");
            };
            match load(name).and_then(|layout| to_host(&layout)) {
                Ok(value) => req.reply.ok(vec![value]),
                Err(e) => req.reply.fail(e),
            }
        }
        "layout_list" => {
            let names: Vec<HostValue> = list().into_iter().map(HostValue::from).collect();
            req.reply.ok(vec![HostValue::List(names)]);
        }
        _ => req.unsupported(),
    }
}

/// Saves the current layout; returns the sanitized name.
pub fn save(app: &ExplorerApp, name: &str) -> Result<String, String> {
    let name = sanitize(name)?;
    let dir = layouts_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("{name}.json"));
    let text =
        serde_json::to_string_pretty(&Layout::get(app)).map_err(|e| format!("layout: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(name)
}

pub fn load(name: &str) -> Result<Layout, String> {
    let name = sanitize(name)?;
    let path = layouts_dir()?.join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn list() -> Vec<String> {
    let Ok(dir) = layouts_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|e| e.path().file_stem()?.to_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

fn layouts_dir() -> Result<PathBuf, String> {
    let dir = eframe::storage_dir("racs-explorer")
        .ok_or_else(|| "the app has no storage folder".to_string())?;
    Ok(dir.join("layouts"))
}

/// Keeps a name a safe file name below the layouts folder.
fn sanitize(name: &str) -> Result<String, String> {
    let mut out = String::new();
    for c in name.trim().chars() {
        match c {
            c if c.is_alphanumeric() => out.push(c),
            ' ' | '-' | '_' => out.push(c),
            _ => out.push('_'),
        }
    }
    let out = out.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    if out.is_empty() {
        return Err("the layout name is empty".into());
    }
    Ok(out.chars().take(80).collect())
}

fn to_host<T: Serialize>(value: &T) -> Result<HostValue, String> {
    let json = serde_json::to_value(value).map_err(|e| e.to_string())?;
    serde_json::from_value(json).map_err(|e| e.to_string())
}

fn from_host<T: serde::de::DeserializeOwned>(value: HostValue) -> Result<T, String> {
    let json = serde_json::to_value(value).map_err(|e| e.to_string())?;
    serde_json::from_value(json).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) fn layouts_dir_for_test() -> PathBuf {
    layouts_dir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_round_trip() {
        let layout = Layout {
            features: true,
            cameras: false,
            details: Some("log".into()),
            widths: PanelWidths {
                cameras: Some(280.0),
                features: Some(420.0),
                details: None,
            },
            plot: PlotArea::default(),
            script_panels: vec![ScriptPanel {
                id: "panel".into(),
                owner: "demo.lua".into(),
                side: "left".into(),
                width: Some(300.0),
                height: None,
            }],
            hidden: vec!["header.menu".into(), "image.toolbar.palette".into()],
        };
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), layout);
        let value = to_host(&layout).unwrap();
        assert_eq!(from_host::<Layout>(value).unwrap(), layout);
    }

    #[test]
    fn layouts_without_hidden_parts_still_load() {
        // As saved before #31.
        let json = r#"{"features": false, "cameras": true, "details": null,
                       "widths": {"cameras": 280.0}, "script_panels": []}"#;
        let layout: Layout = serde_json::from_str(json).unwrap();
        assert!(!layout.features && layout.cameras);
        assert!(layout.hidden.is_empty());
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(sanitize(" My Layout ").unwrap(), "My Layout");
        assert_eq!(sanitize("../../evil").unwrap(), "______evil");
        assert!(sanitize("   ").is_err());
    }
}

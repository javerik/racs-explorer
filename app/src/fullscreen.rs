//! Full screen of the main window: F11 and View → Full screen toggle it, the app never starts in
//! it, and a short hint names the way out whenever the window enters it.
//!
//! eframe stores full screen with the window geometry and restores it at the next start, so a
//! window that was closed in full screen (e.g. by a kiosk script, `rx.app.fullscreen`) would start
//! without title bar or close button. [`leave_at_start`] and [`strip_saved`] prevent that.

use std::time::Duration;

use egui::{Context, Id, Key, KeyboardShortcut, Modifiers, ViewportCommand};

/// Toggles full screen; always works, scripts cannot hide or take it.
pub const TOGGLE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F11);

/// eframe's storage key of the window geometry.
const WINDOW_KEY: &str = "window";

/// How long the hint stays after entering full screen.
const HINT: Duration = Duration::from_secs(4);

/// Whether the window is in full screen now.
pub fn is_on(ctx: &Context) -> bool {
    ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
}

pub fn toggle(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!is_on(ctx)));
}

/// F11, checked before scripts' shortcuts.
pub fn shortcut(ctx: &Context) {
    if ctx.input_mut(|i| i.consume_shortcut(&TOGGLE)) {
        toggle(ctx);
    }
}

/// In the first frame: a window restored in full screen goes back to a normal window.
pub fn leave_at_start(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
}

/// In `App::save`, which eframe calls after storing the window geometry: the stored geometry
/// never says full screen.
pub fn strip_saved(storage: &mut dyn eframe::Storage) {
    if let Some(window) = storage.get_string(WINDOW_KEY).and_then(|w| without(&w)) {
        storage.set_string(WINDOW_KEY, window);
    }
}

/// The stored window geometry (RON) with full screen off; `None` if it is off already.
fn without(window: &str) -> Option<String> {
    let on = "fullscreen:true";
    window
        .contains(on)
        .then(|| window.replace(on, "fullscreen:false"))
}

/// Shows "F11 leaves full screen" for a few seconds after the window entered full screen.
pub fn hint(ctx: &Context) {
    let id = Id::unique("fullscreen_hint");
    let now = ctx.input(|i| i.time);
    let on = is_on(ctx);
    // (was on in the last frame, when it was entered)
    let (was_on, since) = ctx
        .data(|d| d.get_temp::<(bool, f64)>(id))
        .unwrap_or((false, 0.0));
    let since = if on && !was_on { now } else { since };
    ctx.data_mut(|d| d.insert_temp(id, (on, since)));
    let left = HINT.as_secs_f64() - (now - since);
    if !on || left <= 0.0 {
        return;
    }
    egui::Area::new(id)
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 16.0))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(
                    "Full screen: press F11 to leave (Ctrl+Shift+F12 restores the standard GUI)",
                );
            });
        });
    ctx.request_repaint_after(Duration::from_secs_f64(left.min(0.5)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_window_never_says_full_screen() {
        let saved = "(normal_geometry:(outer_position_pixels:None,scale_factor:1.0,\
                     inner_size_points:(x:1400.0,y:900.0)),fullscreen:true,maximized:true)";
        let fixed = without(saved).expect("changed");
        assert!(fixed.contains("fullscreen:false,maximized:true"), "{fixed}");
        assert_eq!(without(&fixed), None);
    }

    #[test]
    fn f11_toggles_full_screen() {
        let ctx = Context::default();
        let press = |pressed| egui::Event::Key {
            key: Key::F11,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let input = egui::RawInput {
            events: vec![press(true), press(false)],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| shortcut(ui.ctx()));
        output.textures_delta.clear();
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        let full: Vec<_> = commands
            .iter()
            .filter(|c| matches!(c, ViewportCommand::Fullscreen(_)))
            .collect();
        assert_eq!(full, [&ViewportCommand::Fullscreen(true)]);
    }
}

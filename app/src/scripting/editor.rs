//! Script editor window (#14).

use std::path::{Path, PathBuf};

use egui::text::{LayoutJob, TextFormat};
use egui::{Key, Modifiers, RichText};
use rx_data::lua::{error_line, tokens, TokenKind};
use rx_script::{Origin, OutputStream, ScriptId, ScriptState};

use super::console;
use crate::app::ExplorerApp;
use crate::{file_ops, icons, theme};

/// Name of the code in error messages (the default name of `Origin::Editor`).
const CHUNK: &str = "editor";

/// State of the editor, kept in [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    pub open: bool,
    text: String,
    path: Option<PathBuf>,
    /// The text differs from the file.
    unsaved: bool,
    /// Opening a file would discard changes and has to be confirmed.
    confirm: bool,
    /// What to show once that is confirmed, instead of a file.
    new_text: Option<String>,
    /// Why a file could not be read or written.
    error: Option<String>,
    script: Option<ScriptId>,
    /// The text changed since the last run, so lines in its errors may be wrong.
    edited: bool,
}

pub fn load(app: &mut ExplorerApp, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let editor = &mut app.scripting.editor;
    editor.text = text;
    editor.path = Some(path.into());
    editor.unsaved = false;
    editor.edited = true;
    Ok(())
}

/// Opens the editor with new code. Asks first if that would discard changes.
pub fn open_text(app: &mut ExplorerApp, text: String) {
    let editor = &mut app.scripting.editor;
    editor.open = true;
    if editor.unsaved {
        editor.confirm = true;
        editor.new_text = Some(text);
    } else {
        set_text(editor, text);
    }
}

fn set_text(editor: &mut State, text: String) {
    editor.text = text;
    editor.path = None;
    editor.unsaved = false;
    editor.edited = true;
}

pub fn save(app: &mut ExplorerApp, path: &Path) -> Result<(), String> {
    let editor = &mut app.scripting.editor;
    std::fs::write(path, &editor.text).map_err(|e| format!("{}: {e}", path.display()))?;
    editor.path = Some(path.into());
    editor.unsaved = false;
    Ok(())
}

/// Runs the text as a new script; an earlier run is stopped.
pub fn run(app: &mut ExplorerApp) -> Result<(), String> {
    stop(app);
    let source = app.scripting.editor.text.clone();
    let id = console::spawn(app, &source, Origin::Editor)?;
    app.scripting.editor.script = Some(id);
    app.scripting.editor.edited = false;
    Ok(())
}

pub fn stop(app: &ExplorerApp) {
    if let Some(id) = app.scripting.editor.script {
        app.scripting.stop(id);
    }
}

/// The line (from 1) the first error of the last run names.
pub fn failed_line(app: &ExplorerApp) -> Option<usize> {
    let host = &app.scripting;
    let id = host.editor.script.filter(|_| !host.editor.edited)?;
    let mut output = host.output.iter();
    let error = output.find(|o| o.script == id && o.stream == OutputStream::Error)?;
    error_line(&error.text, CHUNK)
}

pub fn show(app: &mut ExplorerApp, ctx: &egui::Context) {
    let mut open = app.scripting.editor.open;
    if !open {
        return;
    }
    egui::Window::new("Script editor")
        .open(&mut open)
        .default_size([760.0, 560.0])
        .show(ctx, |ui| {
            if !console::allowed(app, ui) {
                return;
            }
            toolbar(app, ui);
            let output = egui::Panel::bottom("editor_output")
                .resizable(true)
                .default_size(130.0);
            output.show(ui, |ui| {
                let host = &app.scripting;
                console::output_ui(ui, "editor_lines", &host.output, false, |id| {
                    Some(id) == host.editor.script
                });
            });
            let line = failed_line(app);
            text_ui(&mut app.scripting.editor, ui, line);
        });
    app.scripting.editor.open = open;
}

fn toolbar(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    let state = app
        .scripting
        .editor
        .script
        .and_then(|id| app.scripting.state(id));
    let running = state == Some(ScriptState::Running);
    let mut result = Ok(());
    ui.horizontal(|ui| {
        if theme::tool_button(ui, icons::FOLDER_OPEN, "Open", "Open a Lua file").clicked() {
            if app.scripting.editor.unsaved {
                app.scripting.editor.confirm = true;
                app.scripting.editor.new_text = None;
            } else {
                result = pick_and_load(app);
            }
        }
        let ctrl_s = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        if theme::tool_button(ui, icons::FLOPPY_DISK, "Save", "Save (Ctrl+S)").clicked() || ctrl_s {
            result = match app.scripting.editor.path.clone() {
                Some(path) => save(app, &path),
                None => pick_and_save(app),
            };
        }
        if theme::tool_button(ui, icons::FLOPPY_DISK, "Save as", "Save as another file").clicked() {
            result = pick_and_save(app);
        }
        let tip = "Keep the script as a plugin, to run it again from Settings → Plugins";
        if theme::tool_button(ui, icons::PLUGS, "Save as plugin…", tip).clicked() {
            let code = app.scripting.editor.text.clone();
            app.save_as_plugin(code);
        }
        theme::divider(ui);
        if theme::tool_button(ui, icons::PLAY, "Run", "Run the script").clicked() {
            result = run(app);
        }
        ui.add_enabled_ui(running, |ui| {
            if theme::tool_button(ui, icons::STOP, "Stop", "Stop the script").clicked() {
                stop(app);
            }
        });
        let editor = &app.scripting.editor;
        let name = match editor.path.as_ref().and_then(|p| p.file_name()) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "New script".into(),
        };
        let star = if editor.unsaved { "*" } else { "" };
        let state = match state {
            None => "",
            Some(ScriptState::Running) => " (running)",
            Some(ScriptState::Finished) => " (finished)",
            Some(ScriptState::Failed(_)) => " (failed)",
            Some(ScriptState::Stopped) => " (stopped)",
        };
        ui.label(RichText::new(format!("{name}{star}{state}")).color(theme::of(ui).muted));
    });
    if app.scripting.editor.confirm {
        ui.horizontal(|ui| {
            ui.label("Discard the changes?");
            if ui.button("Discard").clicked() {
                app.scripting.editor.confirm = false;
                match app.scripting.editor.new_text.take() {
                    Some(text) => set_text(&mut app.scripting.editor, text),
                    None => result = pick_and_load(app),
                }
            }
            if ui.button("Cancel").clicked() {
                app.scripting.editor.confirm = false;
            }
        });
    }
    let editor = &mut app.scripting.editor;
    if let Err(error) = result {
        editor.error = Some(error);
    }
    if let Some(error) = editor.error.clone() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(error).color(theme::of(ui).danger));
            if theme::tool_button(ui, icons::X, "", "Dismiss").clicked() {
                editor.error = None;
            }
        });
    }
}

fn pick_and_load(app: &mut ExplorerApp) -> Result<(), String> {
    let folder = &mut app.state.prefs.folders.script;
    let Some(path) = file_ops::pick_open_script(folder) else {
        return Ok(());
    };
    *folder = file_ops::dir_of(&path);
    load(app, &path)
}

fn pick_and_save(app: &mut ExplorerApp) -> Result<(), String> {
    let folder = &mut app.state.prefs.folders.script;
    let Some(path) = file_ops::pick_save_script(folder) else {
        return Ok(());
    };
    *folder = file_ops::dir_of(&path);
    save(app, &path)
}

/// The code with line numbers. `failed`: line to mark.
fn text_ui(editor: &mut State, ui: &mut egui::Ui, failed: Option<usize>) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let muted = theme::of(ui).muted;
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
        let job = highlight(text.as_str(), &font, theme::of(ui));
        ui.fonts_mut(|f| f.layout_job(job))
    };
    egui::ScrollArea::both()
        .id_salt("editor_text")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let digits = editor.text.split('\n').count().to_string().len().max(2);
                let width = digits as f32 * font.size * 0.65 + 4.0;
                let (gutter, _) =
                    ui.allocate_exact_size(egui::vec2(width, 1.0), egui::Sense::hover());
                let rows = (ui.clip_rect().height() / (font.size * 1.3)) as usize;
                let edit = egui::TextEdit::multiline(&mut editor.text)
                    .id(egui::Id::unique("editor_code"))
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .desired_rows(rows.max(4))
                    .layouter(&mut layouter)
                    .show(ui);
                if edit.response.changed() {
                    editor.unsaved = true;
                    editor.edited = true;
                }
                // Lines are not wrapped: one row each.
                for (i, row) in edit.galley.rows.iter().enumerate() {
                    let rect = row.rect().translate(edit.galley_pos.to_vec2());
                    let marked = failed == Some(i + 1);
                    if marked {
                        let line = egui::Rect::from_x_y_ranges(
                            gutter.left()..=edit.response.rect.right(),
                            rect.y_range(),
                        );
                        let color = theme::of(ui).danger.gamma_multiply(0.25);
                        ui.painter().rect_filled(line, 2.0, color);
                    }
                    ui.painter().text(
                        egui::pos2(gutter.right(), rect.top()),
                        egui::Align2::RIGHT_TOP,
                        i + 1,
                        font.clone(),
                        if marked { theme::of(ui).danger } else { muted },
                    );
                }
            });
        });
}

pub fn highlight(source: &str, font: &egui::FontId, pal: &theme::Palette) -> LayoutJob {
    let [keyword, string, number] = pal.code;
    let mut job = LayoutJob::default();
    for (kind, text) in tokens(source) {
        let color = match kind {
            TokenKind::Other => pal.text,
            TokenKind::Comment => pal.muted,
            TokenKind::Keyword => keyword,
            TokenKind::String => string,
            TokenKind::Number => number,
        };
        job.append(text, 0.0, TextFormat::simple(font.clone(), color));
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::test_rig::ScriptRig;
    use std::time::Duration;

    #[test]
    fn a_failing_file_names_its_line() {
        let path = std::env::temp_dir().join(format!("rx-editor-{}.lua", std::process::id()));
        std::fs::write(&path, "print('hi')\n\nerror('boom')\n").unwrap();
        let mut rig = ScriptRig::new();
        rig.dispatch(AppAction::OpenEditor).unwrap();
        load(&mut rig.app, &path).unwrap();
        assert!(run(&mut rig.app).is_err(), "unsigned scripts are off");

        rig.app.state.prefs.scripting_allow_unsigned = true;
        run(&mut rig.app).unwrap();
        let id = rig.app.scripting.editor.script.unwrap();
        let state = rig.wait_script(id, Duration::from_secs(20));
        assert!(matches!(state, ScriptState::Failed(_)));
        assert!(rig.output_of(id).starts_with("hi\n"));
        assert_eq!(failed_line(&rig.app), Some(3));

        rig.app.scripting.editor.text = "x = = 1".into();
        save(&mut rig.app, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = = 1");
        run(&mut rig.app).unwrap();
        let id = rig.app.scripting.editor.script.unwrap();
        rig.wait_script(id, Duration::from_secs(20));
        assert_eq!(failed_line(&rig.app), Some(1));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn new_text_does_not_discard_changes() {
        let mut rig = ScriptRig::new();
        open_text(&mut rig.app, "a = 1".into());
        assert_eq!(rig.app.scripting.editor.text, "a = 1");
        rig.app.scripting.editor.unsaved = true;
        open_text(&mut rig.app, "b = 2".into());
        let editor = &rig.app.scripting.editor;
        assert_eq!(editor.text, "a = 1");
        assert!(editor.open && editor.confirm);
        assert_eq!(editor.new_text.as_deref(), Some("b = 2"));
    }
}

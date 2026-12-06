//! Camera files: File → Save/Load Camera Configuration (F-701) and Device → GenICam File
//! Download/Upload (F-702).
//! The transfers run on the CameraWorker; this module only picks entries and paths.

use std::path::PathBuf;

use rx_camera::worker::FileOp;

/// FileSelector entries reported by the worker after opening a device.
#[derive(Debug, Default, Clone)]
pub struct FileAccessState {
    pub supported: bool,
    pub entries: Vec<String>,
}

/// The modal "Select file for up- / download" dialog.
pub struct FileAccessDialog {
    pub op: FileOp,
    pub selected: String,
}

impl FileAccessDialog {
    pub fn new(op: FileOp, fa: &FileAccessState, last: &str) -> Self {
        let selected = if fa.entries.iter().any(|e| e == last) {
            last.to_string()
        } else {
            fa.entries.first().cloned().unwrap_or_default()
        };
        Self { op, selected }
    }

    /// Shows the dialog. `Some(Some(entry))` = OK, `Some(None)` = Cancel, `None` = still open.
    pub fn show(&mut self, ctx: &egui::Context, fa: &FileAccessState) -> Option<Option<String>> {
        let title = match self.op {
            FileOp::Download => "GenICam File Download",
            FileOp::Upload => "GenICam File Upload",
        };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("file_access_dialog")).show(ctx, |ui| {
            ui.heading(title);
            ui.label("Select file for up- / download");
            egui::ComboBox::from_id_salt("file_selector")
                .width(260.0)
                .selected_text(self.selected.as_str())
                .show_ui(ui, |ui| {
                    for e in &fa.entries {
                        ui.selectable_value(&mut self.selected, e.clone(), e);
                    }
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = ui.add_enabled(!self.selected.is_empty(), egui::Button::new("OK..."));
                if ok.clicked() {
                    result = Some(Some(self.selected.clone()));
                }
                if ui.button("Cancel").clicked() {
                    result = Some(None);
                }
            });
        });
        result
    }
}

fn dialog(folder: &str) -> rfd::FileDialog {
    let d = rfd::FileDialog::new();
    if folder.is_empty() {
        d
    } else {
        d.set_directory(folder)
    }
}

/// Local file for a transfer of `entry`.
pub fn pick_file(op: FileOp, entry: &str, folder: &str) -> Option<PathBuf> {
    let d = dialog(folder);
    match op {
        FileOp::Download => d.set_file_name(entry).save_file(),
        FileOp::Upload => d.pick_file(),
    }
}

/// File → Save Camera Configuration (`*.cfg`).
pub fn pick_save_config(folder: &str) -> Option<PathBuf> {
    let path = dialog(folder)
        .add_filter("Camera configuration", &["cfg"])
        .set_file_name("camera.cfg")
        .save_file()?;
    Some(if path.extension().is_none() {
        path.with_extension("cfg")
    } else {
        path
    })
}

/// File → Load Camera Configuration (`*.cfg`).
pub fn pick_load_config(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("Camera configuration", &["cfg"])
        .add_filter("All files", &["*"])
        .pick_file()
}

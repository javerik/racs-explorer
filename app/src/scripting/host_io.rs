//! Host side of rx.io (#10): the image and container actions run on the GUI thread.
//!
//! Everything else (`read_text`, `write_text`, `save_profile`, …) runs on the script thread in
//! `rx_script::api::io`; only actions that need the application's current image come here.

use std::path::PathBuf;
use std::sync::Arc;

use rx_camera::acquisition::Frame;
use rx_script::{ApiModule, HostRequest, HostValue};
use serde_json::json;

use crate::actions::AppAction;
use crate::app::ExplorerApp;

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    rx_script::api::io::modules()
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {}

/// Answers a request of this namespace (now, or later from [`tick`]).
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, req: HostRequest) {
    let HostRequest {
        op,
        args,
        payload,
        reply,
        ..
    } = req;
    let path = || -> Result<PathBuf, String> {
        match args.first() {
            Some(HostValue::Str(path)) => Ok(PathBuf::from(path)),
            _ => Err(format!("io.{op} needs a path")),
        }
    };
    let frame = payload
        .and_then(|p| p.downcast::<Arc<Frame>>().ok())
        .map(|f| *f);
    match op.as_str() {
        "save_tiff" => answer(
            reply,
            path().and_then(|path| match &frame {
                Some(frame) => crate::file_ops::save_tiff(&path, frame).map(|_| json!(null)),
                None => app.dispatch(ctx, AppAction::SaveTiff { path: Some(path) }),
            }),
        ),
        "save_gendc" => answer(
            reply,
            path().and_then(|path| match &frame {
                Some(frame) => crate::gendc_ops::save(&path, frame, None).map(|()| json!(null)),
                None => app.dispatch(
                    ctx,
                    AppAction::SaveGendc {
                        path: Some(path),
                        embed_config: None,
                    },
                ),
            }),
        ),
        "export_image" => answer(
            reply,
            path().and_then(|path| match &frame {
                Some(frame) => {
                    // `.xyz` / `.stl` use the first part, like the image view shows it at first.
                    let active = crate::image_view::decode(frame, 0);
                    crate::file_ops::export_image(&path, frame, active.as_ref())
                        .map(|_| json!(null))
                }
                None => app.dispatch(ctx, AppAction::ExportImage { path: Some(path) }),
            }),
        ),
        "open_image" => answer(
            reply,
            path().and_then(|path| app.dispatch(ctx, AppAction::OpenImage { path: Some(path) })),
        ),
        "open_gendc" => answer(
            reply,
            path().and_then(|path| {
                app.dispatch(
                    ctx,
                    AppAction::OpenGendc {
                        path: Some(path),
                        upload_config: None,
                    },
                )
            }),
        ),
        "show" => match frame {
            Some(frame) => {
                app.show_frame(frame);
                app.refresh_image(ctx, true);
                reply.ok(Vec::new());
            }
            None => reply.fail("io.show needs a Frame"),
        },
        _ => reply.fail(format!("io.{op} is not supported")),
    }
}

fn answer(reply: rx_script::ReplySender, result: crate::actions::ActionResult) {
    match result {
        Ok(_) => reply.ok(Vec::new()),
        Err(error) => reply.fail(error),
    }
}

/// Once per frame.
pub fn tick(_app: &mut ExplorerApp, _ctx: &egui::Context) {}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use rx_script::ScriptState;

    use crate::scripting::test_rig::ScriptRig;

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rx-host-io-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn lua_string(path: &Path) -> String {
        format!("{:?}", path.to_string_lossy())
    }

    #[test]
    fn a_script_opens_and_saves_a_tiff() {
        let dir = temp_dir("tiff");
        let input = dir.join("in.tif");
        let output = dir.join("out.tif");
        let data = [7u8; 12];
        rx_io::tiff_io::save_tiff8(
            &input,
            rx_io::Image8 {
                width: 4,
                height: 3,
                data: &data,
            },
        )
        .unwrap();

        let mut rig = ScriptRig::new();
        let source = format!(
            "rx.io.open_image({input})\nrx.io.save_tiff({output})",
            input = lua_string(&input),
            output = lua_string(&output),
        );
        let (state, out) = rig.run(&source);
        assert_eq!(state, ScriptState::Finished, "{out}");

        let saved = rx_io::tiff_io::open_tiff(&output).unwrap();
        assert_eq!((saved.width, saved.height), (4, 3));
        assert_eq!(saved.pixels, rx_io::tiff_io::TiffPixels::U8(data.to_vec()));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn frames_from_open_image_can_be_saved_and_shown() {
        let dir = temp_dir("frame");
        let input = dir.join("in.tif");
        let output = dir.join("copy.tif");
        let data = [9u8; 12];
        rx_io::tiff_io::save_tiff8(
            &input,
            rx_io::Image8 {
                width: 4,
                height: 3,
                data: &data,
            },
        )
        .unwrap();

        let mut rig = ScriptRig::new();
        let source = format!(
            "local f = rx.io.open_image({input})\n\
             assert(f, 'open_image returns the frame')\n\
             print(#f:parts())\n\
             rx.io.save_tiff({output}, f)\n\
             rx.io.show(f)",
            input = lua_string(&input),
            output = lua_string(&output),
        );
        let (state, out) = rig.run(&source);
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(out.contains('1'), "{out}");
        let saved = rx_io::tiff_io::open_tiff(&output).unwrap();
        assert_eq!(saved.pixels, rx_io::tiff_io::TiffPixels::U8(data.to_vec()));
        std::fs::remove_dir_all(dir).ok();
    }
}

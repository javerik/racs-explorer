//! `--headless` (#17): the whole app without a window, until the script of the command line ends.

use std::io::Write;
use std::time::Duration;

use rx_script::{OutputStream, ScriptHandle, ScriptOutput, ScriptState};

use super::start::{self, StartScript};
use crate::app::ExplorerApp;
use crate::cli::Cli;

const FRAME_TIME: Duration = Duration::from_millis(10);

/// Runs the script, or without one the `--plugin`s until they end, and returns the exit code of
/// the process.
pub fn run(cli: Cli, script: Option<StartScript>) -> i32 {
    // `startup` takes them out of the command line.
    let plugin_ids = cli.plugins.clone();
    let ctx = egui::Context::default();
    // The only public way to get one without a window; it has no storage, so preferences are the
    // defaults.
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = ExplorerApp::new(&cc, cli);
    app.scripting.headless = true;
    let plugins_only = script.is_none();
    let mcp_only = plugins_only && plugin_ids.is_empty();
    app.scripting.start = script.into();
    let mut started = false;
    let code = loop {
        frame(&ctx, &mut app);
        if let Some(error) = app.mcp.error() {
            eprintln!("MCP server: {error}");
            break 1;
        }
        if mcp_only {
            std::thread::sleep(FRAME_TIME);
            continue;
        }
        if plugins_only {
            // The first frame starts them; then wait until none of them runs.
            let (running, failed) = app.plugins_running(&plugin_ids);
            started |= running > 0;
            if started && running == 0 || !started && failed > 0 {
                break i32::from(failed > 0);
            }
            if !started && app.plugins_waiting() == 0 && running == 0 {
                eprintln!("no plugin could be started");
                break 1;
            }
            std::thread::sleep(FRAME_TIME);
            continue;
        }
        match &app.scripting.start {
            start::State::Failed(error) => {
                eprintln!("{error}");
                break 1;
            }
            start::State::Started(id) => {
                if let Some(code) = app.scripting.script(*id).and_then(exit_code) {
                    // Output that arrived with the end.
                    frame(&ctx, &mut app);
                    break code;
                }
            }
            start::State::None | start::State::Waiting(_) => {}
        }
        std::thread::sleep(FRAME_TIME);
    };
    eframe::App::on_exit(&mut app);
    // Closes the camera.
    drop(app);
    code
}

/// `None` while the script is running.
fn exit_code(script: &ScriptHandle) -> Option<i32> {
    match script.state() {
        ScriptState::Running => None,
        ScriptState::Finished => Some(script.exit_code().unwrap_or(0)),
        ScriptState::Failed(_) | ScriptState::Stopped => Some(1),
    }
}

/// One frame of the app that nobody sees: answers script requests, runs queued actions. Returns
/// what the frame put out, without the textures.
pub fn frame(ctx: &egui::Context, app: &mut ExplorerApp) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        ..Default::default()
    };
    let mut frame = eframe::Frame::_new_kittest();
    let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
    out.textures_delta.clear();
    out
}

/// `print` goes to stdout, the rest to stderr. A closed pipe is no reason to stop.
pub fn print(line: &ScriptOutput) {
    let _ = match line.stream {
        OutputStream::Stdout => writeln!(std::io::stdout(), "{}", line.text),
        OutputStream::Stderr | OutputStream::Error => {
            writeln!(std::io::stderr(), "{}", line.text.trim_end())
        }
    };
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rx_script::{
        ApiModule, Binding, Lua, LuaError, Registry, ScriptConfig, ScriptCtx, ScriptRuntime,
    };

    use crate::scripting::test_rig::ScriptRig;

    /// Calls the host like the GUI namespaces do.
    struct GuiApi;

    impl ApiModule for GuiApi {
        fn name(&self) -> &'static str {
            "gui"
        }

        fn install(
            &self,
            lua: &mut Lua,
            ctx: &ScriptCtx,
            reg: &mut Registry,
        ) -> Result<(), LuaError> {
            for ns in super::super::GUI_ONLY {
                reg.function(lua, ctx, Binding::new(ns, "test"), move |_, ctx, ()| {
                    ctx.call(ns, "test", Vec::new())?;
                    Ok(())
                })?;
            }
            Ok(())
        }
    }

    #[test]
    fn gui_namespaces_fail_with_a_clear_error() {
        let mut rig = ScriptRig::new();
        let host = &mut rig.app.scripting;
        host.headless = true;
        (host.runtime, host.host) = ScriptRuntime::new(ScriptConfig {
            modules: vec![Arc::new(GuiApi)],
            ..Default::default()
        });
        for ns in super::super::GUI_ONLY {
            let (_, out) = rig.run(&format!("rx.{ns}.test()"));
            let expected = format!("rx.{ns}.test is not available in headless mode");
            assert!(out.contains(&expected), "{out}");
        }
    }
}

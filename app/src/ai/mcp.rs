//! The MCP server (#26) in the application: when it runs, and its part of the status bar. Its clients
//! call tools through the [`AgentBridge`](super::bridge::AgentBridge).

use std::time::Duration;

use rx_agent::mcp::{random_token, McpServer};
use rx_script::Origin;

use crate::app::ExplorerApp;
use crate::cli::Cli;
use crate::icons;

/// The token for `--headless`, where nobody can copy a random one.
const TOKEN_VARIABLE: &str = "RACS_EXPLORER_MCP_TOKEN";
const MIN_TOKEN: usize = 16;
/// Begins the names of the clients, so that the user can tell them from the chat.
const CLIENT_PREFIX: &str = "MCP: ";

#[derive(Default)]
pub struct State {
    /// What was tried last; `server` is empty if it failed.
    port: Option<u16>,
    server: Option<McpServer>,
    error: Option<String>,
}

impl State {
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

fn headless_token() -> Option<String> {
    let token = std::env::var(TOKEN_VARIABLE).ok()?;
    let valid = token.len() >= MIN_TOKEN && token.bytes().all(|b| b.is_ascii_graphic());
    valid.then_some(token)
}

/// Checks the command line. Errors are usage errors.
pub fn check(cli: &Cli) -> Result<(), String> {
    if !cli.headless || cli.mcp.is_none() {
        return Ok(());
    }
    if !cli.mcp_auto_approve_readonly && cli.mcp_grant.is_empty() {
        return Err(
            "nobody can approve tool calls without a window; pass --mcp-auto-approve-readonly or \
             --mcp-grant"
                .into(),
        );
    }
    if headless_token().is_none() {
        return Err(format!(
            "set {TOKEN_VARIABLE} to the token of the clients, at least {MIN_TOKEN} characters"
        ));
    }
    Ok(())
}

/// The port the server should have now.
fn wanted(app: &ExplorerApp) -> Option<u16> {
    let ai = &app.state.prefs.ai;
    let preference = ai.enabled && ai.mcp.enabled && !app.scripting.headless;
    app.state.cli.mcp.or(preference.then_some(ai.mcp.port))
}

/// Once per frame: starts and stops the server.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    let port = wanted(app);
    if app.mcp.port != port {
        if app.mcp.server.is_some() {
            stop_scripts(app);
            app.log_line("MCP server stopped");
        }
        app.mcp = State {
            port,
            ..State::default()
        };
        if let Some(port) = port {
            start(app, port);
        }
    }
    if app.mcp.server.is_some() {
        // For the status: clients come and go on other threads.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

fn start(app: &mut ExplorerApp, port: u16) {
    let token = match app.scripting.headless {
        true => headless_token().ok_or(format!("{TOKEN_VARIABLE} is not set")),
        false => Ok(random_token()),
    };
    let bridge = app.agent.bridge().clone();
    let call = move |client: &str, tool: &str, args| {
        let name = format!("{CLIENT_PREFIX}{client}");
        bridge.for_client(&name).call(tool, args)
    };
    match token.and_then(|token| McpServer::start(port, token, Box::new(call))) {
        Ok(server) => {
            app.log_line(format!("MCP server started: {}", server.url()));
            app.mcp.server = Some(server);
        }
        Err(e) => {
            app.log_line(format!("MCP server not started: {e}"));
            app.mcp.error = Some(e);
        }
    }
}

/// Stops what the clients started.
fn stop_scripts(app: &ExplorerApp) {
    for script in &app.scripting.scripts {
        if matches!(&script.info().origin, Origin::Agent { client } if client.starts_with(CLIENT_PREFIX))
        {
            script.stop();
        }
    }
}

fn disconnect_all(app: &mut ExplorerApp) {
    if let Some(server) = &app.mcp.server {
        server.disconnect_all();
        stop_scripts(app);
        app.log_line("MCP clients disconnected");
    }
}

/// Until the next start if `--mcp` was given.
fn turn_off(app: &mut ExplorerApp) {
    app.state.cli.mcp = None;
    app.state.prefs.ai.mcp.enabled = false;
}

/// For Claude Code.
fn claude_command(server: &McpServer) -> String {
    let (url, token) = (server.url(), server.token());
    format!(
        "claude mcp add --transport http racs-explorer {url} --header \"Authorization: Bearer {token}\""
    )
}

/// The indicator in the status bar, as long as the server is on.
pub fn status(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    if let Some(error) = app.mcp.error() {
        let text = egui::RichText::new("MCP: error").small();
        let label = ui.colored_label(ui.visuals().error_fg_color, text);
        label.on_hover_text(error);
        return;
    }
    let Some(server) = &app.mcp.server else {
        return;
    };
    let status = server.status();
    let client = status.client.as_deref().unwrap_or("no client");
    let title = egui::RichText::new(format!("{}  MCP: {client}", icons::PLUGS_CONNECTED)).small();
    let (mut disconnect, mut off) = (false, false);
    ui.menu_button(title, |ui| {
        egui::Grid::new("mcp_status").num_columns(2).show(ui, |ui| {
            let last_call = status.last_call.as_deref().unwrap_or("none");
            for (label, text) in [
                ("Address", server.url().as_str()),
                ("Client", client),
                ("Last call", last_call),
            ] {
                ui.weak(label);
                ui.label(text);
                ui.end_row();
            }
        });
        ui.separator();
        let copy = ui.button("Copy Claude Code command");
        if copy
            .on_hover_text("Connects Claude Code. Contains the token, which is new at every start.")
            .clicked()
        {
            ui.ctx().copy_text(claude_command(server));
        }
        if ui.button("Copy token").clicked() {
            ui.ctx().copy_text(server.token());
        }
        ui.separator();
        let button = ui.button("Disconnect all");
        disconnect = button
            .on_hover_text(
                "Also stops the clients' scripts. To connect again they need the new token.",
            )
            .clicked();
        off = ui.button("Turn off").clicked();
    });
    if disconnect {
        disconnect_all(app);
    }
    if off {
        turn_off(app);
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{json, Value as Json};

    use super::*;
    use crate::scripting::test_rig::ScriptRig;

    fn start() -> ScriptRig {
        let mut rig = ScriptRig::new();
        assert!(rig.app.mcp.server.is_none(), "on by default");
        // Any free port.
        rig.app.state.cli.mcp = Some(0);
        rig.frame();
        assert_eq!(rig.app.mcp.error(), None);
        rig
    }

    /// What a client that calls a tool gets.
    fn call(rig: &mut ScriptRig, tool: &str, args: Json) -> Json {
        let server = rig.app.mcp.server.as_ref().unwrap();
        let (url, token) = (server.url(), format!("Bearer {}", server.token()));
        let (tool, start) = (tool.to_string(), std::time::Instant::now());
        let client = std::thread::spawn(move || {
            let post = |session: &str, method: &str, params: Json| {
                let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
                let request = ureq::post(&url).header("Authorization", &token);
                let request = request.header("Mcp-Session-Id", session);
                request.send(body.to_string()).unwrap()
            };
            let params = json!({"clientInfo": {"name": "test"}});
            let response = post("", "initialize", params);
            let session = response.headers()["Mcp-Session-Id"].to_str().unwrap();
            let params = json!({"name": tool, "arguments": args});
            let mut response = post(session, "tools/call", params);
            response.body_mut().read_to_string().unwrap()
        });
        while !client.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(30), "no result");
            rig.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        let body: Json = serde_json::from_str(&client.join().unwrap()).unwrap();
        body["result"].clone()
    }

    #[test]
    fn clients_use_the_bridge() {
        let mut rig = start();
        let result = call(&mut rig, "get_app_state", json!({}));
        assert_eq!(result["isError"], false, "{result}");
        let logged = |line: &String| line.ends_with("Agent MCP: test: get_app_state");
        assert!(rig.app.state.log.iter().any(logged));
        let server = rig.app.mcp.server.as_ref().unwrap();
        assert_eq!(server.status().client.as_deref(), Some("test"));
        let token = server.token();
        assert!(claude_command(server).contains(&token));
        assert!(!rig.app.state.log.iter().any(|line| line.contains(&token)));

        disconnect_all(&mut rig.app);
        let server = rig.app.mcp.server.as_ref().unwrap();
        assert_ne!(server.token(), token);
        turn_off(&mut rig.app);
        rig.frame();
        assert!(rig.app.mcp.server.is_none());
    }

    #[test]
    fn disconnecting_stops_the_clients_scripts() {
        let mut rig = start();
        let client = format!("{CLIENT_PREFIX}test");
        let mut spawn = |origin| {
            let gate = std::sync::Arc::new(rx_script::AllowAll);
            let host = &mut rig.app.scripting;
            host.spawn("rx.sleep(60000)", origin, gate, Default::default())
        };
        let agent = spawn(Origin::Agent { client });
        let own = spawn(Origin::Console);
        disconnect_all(&mut rig.app);
        let state = rig.wait_script(agent, Duration::from_secs(10));
        assert_eq!(state, rx_script::ScriptState::Stopped);
        let state = rig.app.scripting.state(own);
        assert_eq!(state, Some(rx_script::ScriptState::Running));
    }

    #[test]
    fn headless_code_needs_grants() {
        let mut rig = start();
        rig.app.scripting.headless = true;
        let args = json!({"code": "rx.camera.set('Gain', 7)"});
        let text = |result: Json| result["content"][0]["text"].as_str().unwrap().to_string();
        let denied = text(call(&mut rig, "run_lua", args.clone()));
        assert!(denied.contains("not allowed in headless mode"), "{denied}");

        // Only with these permissions.
        rig.app.state.cli.mcp_grant = vec![rx_script::Capability::AppControl];
        let args_ok = json!({"code": "return 1 + 1"});
        assert_eq!(text(call(&mut rig, "run_lua", args_ok)), "Returned:\n2");
        let denied = text(call(&mut rig, "run_lua", args));
        assert!(denied.contains("not granted"), "{denied}");
    }

    #[test]
    fn command_line() {
        let cli = |args: &[&str]| Cli::try_parse_from([&["test"], args].concat());
        assert_eq!(cli(&[]).unwrap().mcp, None);
        assert_eq!(cli(&["--mcp"]).unwrap().mcp, Some(8790));
        assert_eq!(cli(&["--mcp", "9000"]).unwrap().mcp, Some(9000));
        assert!(cli(&["--mcp", "0"]).is_err());
        assert!(cli(&["--mcp", "--mcp-auto-approve-readonly"]).is_err());
        assert!(check(&cli(&["--mcp"]).unwrap()).is_ok());
        let error = check(&cli(&["--headless", "--mcp"]).unwrap()).unwrap_err();
        assert!(error.contains("--mcp-auto-approve-readonly"), "{error}");
        let args = ["--headless", "--mcp", "--mcp-grant", "camera-write"];
        let error = check(&cli(&args).unwrap()).unwrap_err();
        assert!(error.contains(TOKEN_VARIABLE), "{error}");
    }
}

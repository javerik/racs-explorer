//! The script of the command line (#17): `--script`, with a window or `--headless`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rx_script::{Capability, Origin, PermissionGate, ScriptId, SpawnOptions};

use super::permissions::AppPermissionGate;
use crate::app::ExplorerApp;
use crate::cli::Cli;

/// A script that was read but not started.
#[derive(Debug, Clone)]
pub struct StartScript {
    source: String,
    origin: Origin,
    options: SpawnOptions,
    /// `--grant`, for headless scripts.
    grants: Vec<Capability>,
    /// `--allow-unsigned`; with a window "Allow unsigned scripts" (plugin manager) also counts.
    allow_unsigned: bool,
}

#[derive(Default)]
pub enum State {
    #[default]
    None,
    /// Until the camera of the command line is open.
    Waiting(StartScript),
    Started(ScriptId),
    Failed(String),
}

impl From<Option<StartScript>> for State {
    fn from(script: Option<StartScript>) -> Self {
        script.map_or(Self::None, Self::Waiting)
    }
}

/// Reads the script the command line names. Errors are usage errors.
pub fn load(cli: &Cli) -> Result<Option<StartScript>, String> {
    let Some(path) = &cli.script else {
        return Ok(None);
    };
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        return Err(
            "install plugin packages (Plugins → Install Plugin…) and start them with --plugin <id>"
                .into(),
        );
    }
    // With a window the saved preference may allow it too; that is checked in `tick`.
    if !cli.allow_unsigned && cli.headless {
        return Err(format!(
            "'{}' is not signed; pass --allow-unsigned to run it",
            path.display()
        ));
    }
    let mut options = SpawnOptions {
        name: None,
        args: cli.script_args.iter().map(|a| a.as_str().into()).collect(),
        ..Default::default()
    };
    let (source, origin) = if path == Path::new("-") {
        options.name = Some("stdin".into());
        let mut source = String::new();
        let read = std::io::stdin().read_to_string(&mut source);
        (read.map(|_| source), Origin::Console)
    } else {
        (std::fs::read_to_string(path), Origin::File(path.clone()))
    };
    Ok(Some(StartScript {
        source: source.map_err(|e| format!("cannot read '{}': {e}", path.display()))?,
        origin,
        options,
        grants: cli.grant.clone(),
        allow_unsigned: cli.allow_unsigned,
    }))
}

/// One item of `--grant`. Dots in the name are accepted as well (`net.http`).
pub fn parse_grant(text: &str) -> Result<Capability, String> {
    let (name, scope) = match text.split_once('=') {
        Some((name, scope)) => (name, Some(scope).filter(|s| !s.is_empty())),
        None => (text, None),
    };
    let path = |scope: &str| -> Result<PathBuf, String> {
        std::path::absolute(scope).map_err(|e| format!("{scope}: {e}"))
    };
    let name = name.replace('.', "-");
    Ok(match (name.as_str(), scope) {
        ("net-http", Some(host)) => Capability::NetHttp {
            hosts: vec![host.into()],
        },
        ("fs-read", Some(scope)) => Capability::FsRead {
            scope: path(scope)?,
        },
        ("fs-write", Some(scope)) => Capability::FsWrite {
            scope: path(scope)?,
        },
        ("net-http", None) => return Err("expected net-http=HOST".into()),
        ("fs-read" | "fs-write", None) => return Err(format!("expected {name}=PATH")),
        ("camera-write", None) => Capability::CameraWrite,
        ("camera-files", None) => Capability::CameraFiles,
        ("app-control", None) => Capability::AppControl,
        ("process", None) => Capability::Process,
        (_, Some(_)) if !text.ends_with('=') => {
            return Err(format!("'{name}' is unknown or takes no value"))
        }
        _ => return Err(format!("unknown permission '{name}'")),
    })
}

/// Once per frame: starts the script as soon as the camera is open.
pub fn tick(app: &mut ExplorerApp) {
    if !matches!(app.scripting.start, State::Waiting(_)) {
        return;
    }
    let Some(camera) = app.startup_camera() else {
        return;
    };
    let State::Waiting(script) = std::mem::take(&mut app.scripting.start) else {
        return;
    };
    let unsigned_allowed = script.allow_unsigned || app.state.prefs.scripting_allow_unsigned;
    let camera = match camera {
        Ok(()) if !unsigned_allowed => Err(
            "the script is not signed; pass --allow-unsigned or enable \"Allow unsigned \
             scripts\" in Settings → Trusted keys"
                .to_string(),
        ),
        other => other,
    };
    app.scripting.start = match camera {
        Ok(()) => {
            let gate: Arc<dyn PermissionGate> = match app.scripting.headless {
                true => Arc::new(AppPermissionGate::headless(script.grants)),
                false => app.scripting.gate_for(&script.origin, None),
            };
            let host = &mut app.scripting;
            State::Started(host.spawn(script.source, script.origin, gate, script.options))
        }
        Err(e) => {
            app.log_line(format!("Script not started: {e}"));
            State::Failed(e)
        }
    };
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use rx_script::ScriptState;

    use super::*;
    use crate::scripting::test_rig::ScriptRig;

    #[test]
    fn command_line() {
        Cli::command().debug_assert();
        let cli = Cli::parse_from([
            "test",
            "--headless",
            "--script",
            "-",
            "--grant",
            "net.http=*.example.com,fs-write=/data,camera-write",
            "10.0.0.1",
            "--",
            "a",
            "--b",
        ]);
        assert_eq!(cli.script, Some("-".into()));
        assert_eq!(cli.device.as_deref(), Some("10.0.0.1"));
        assert_eq!(cli.script_args, ["a", "--b"]);
        let hosts = vec!["*.example.com".into()];
        let scope = std::path::absolute("/data").unwrap();
        assert_eq!(
            cli.grant,
            [
                Capability::NetHttp { hosts },
                Capability::FsWrite { scope },
                Capability::CameraWrite
            ]
        );
    }

    #[test]
    fn bad_grants_are_refused() {
        for text in [
            "",
            "net-http",
            "fs-write=",
            "camera-write=x",
            "unsigned-code",
        ] {
            assert!(parse_grant(text).is_err(), "{text}");
        }
        let relative = parse_grant("fs-read=data").unwrap();
        assert!(matches!(relative, Capability::FsRead { scope } if scope.is_absolute()));
    }

    #[test]
    fn unsigned_scripts_need_the_flag_or_the_preference() {
        for (flag, preference, started) in [(false, false, false), (false, true, true)] {
            let mut rig = ScriptRig::new();
            rig.app.state.prefs.scripting_allow_unsigned = preference;
            rig.app.scripting.start = State::Waiting(StartScript {
                source: "print('hi')".into(),
                origin: Origin::Console,
                options: SpawnOptions::default(),
                grants: Vec::new(),
                allow_unsigned: flag,
            });
            rig.frame();
            assert_eq!(
                matches!(rig.app.scripting.start, State::Started(_)),
                started,
                "flag {flag}, preference {preference}"
            );
        }
    }

    #[test]
    fn the_gui_runs_the_script_with_its_arguments() {
        let mut rig = ScriptRig::new();
        rig.app.scripting.start = State::Waiting(StartScript {
            source: "print(table.concat(rx.args, ' '))".into(),
            origin: Origin::Console,
            options: SpawnOptions {
                name: None,
                args: vec!["a".into(), "b".into()],
                ..Default::default()
            },
            grants: Vec::new(),
            allow_unsigned: true,
        });
        rig.frame();
        let State::Started(id) = rig.app.scripting.start else {
            panic!("not started");
        };
        let state = rig.wait_script(id, std::time::Duration::from_secs(10));
        assert_eq!(state, ScriptState::Finished);
        assert_eq!(rig.output_of(id), "a b");
    }
}

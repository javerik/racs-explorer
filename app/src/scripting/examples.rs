//! Runs the example scripts in `docs/scripting/examples/` against the fake camera.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use rx_script::{AllowAll, ScriptState};

use crate::scripting::test_rig::ScriptRig;

const TIMEOUT: Duration = Duration::from_secs(30);

fn run_with_fake(source: &str) -> (ScriptState, String) {
    let mut rig = ScriptRig::new();
    rig.open_fake();
    rig.run(source)
}

#[test]
fn snapshot_stats_example() {
    let (state, out) = run_with_fake(include_str!(
        "../../../docs/scripting/examples/snapshot_stats.lua"
    ));
    assert_eq!(state, ScriptState::Finished, "{out}");
    assert!(out.contains("frame "), "{out}");
    assert!(out.contains("count="), "{out}");
}

#[test]
fn feature_sweep_example() {
    let (state, out) = run_with_fake(include_str!(
        "../../../docs/scripting/examples/feature_sweep.lua"
    ));
    assert_eq!(state, ScriptState::Finished, "{out}");
    assert_eq!(
        out.lines().filter(|line| line.contains("Gain=")).count(),
        4,
        "{out}"
    );
    assert!(out.contains("Gain=12"), "{out}");
}

#[test]
fn live_profile_example() {
    let mut rig = ScriptRig::new();
    rig.open_fake();
    rig.dispatch(crate::actions::AppAction::StartLive)
        .expect("start live");
    rig.wait_hook("frame_shown", TIMEOUT);
    let id = rig.spawn_with(
        include_str!("../../../docs/scripting/examples/live_profile.lua"),
        Arc::new(AllowAll),
    );
    let state = rig.wait_script(id, TIMEOUT);
    let out = rig.output_of(id);
    assert_eq!(state, ScriptState::Finished, "{out}");
    let files: Vec<_> = out
        .lines()
        .filter(|line| line.starts_with('/'))
        .map(str::to_owned)
        .collect();
    assert_eq!(files.len(), 3, "{out}");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(text.starts_with("line1-x,line1-y"), "{file}: {text}");
        std::fs::remove_file(file).ok();
    }
}

fn mock_server() -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let url = format!("http://{}/stats", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = socket.read(&mut buffer).expect("read request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        let headers = String::from_utf8_lossy(&request).into_owned();
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(str::trim)
                    .and_then(|value| value.parse::<usize>().ok())
            })
            .unwrap_or(0);
        let body_start = headers.find("\r\n\r\n").map_or(0, |i| i + 4);
        while request.len() < body_start + length {
            let read = socket.read(&mut buffer).expect("read body");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )
            .expect("respond");
        String::from_utf8_lossy(&request).into_owned()
    });
    (url, handle)
}

#[test]
fn http_upload_example() {
    let (url, server) = mock_server();
    let mut rig = ScriptRig::new();
    rig.open_fake();
    let source = format!(
        "rx.args[1] = {url:?}\n{}",
        include_str!("../../../docs/scripting/examples/http_upload.lua")
    );
    let (state, out) = rig.run(&source);
    assert_eq!(state, ScriptState::Finished, "{out}");
    assert!(out.contains("-> 200"), "{out}");
    let request = server.join().expect("mock server");
    assert!(request.starts_with("POST /stats"), "{request}");
    assert!(request.contains("\"mean\""), "{request}");
}

/// The docs generator lists every binding the GUI installs. A namespace or binding added to
/// the host without being added to `rx_script::docs::modules` fails here.
#[test]
fn the_docs_generator_covers_every_gui_binding() {
    use std::collections::BTreeSet;

    let rig = ScriptRig::new();
    let gui = rig.app.scripting.registry().expect("GUI registry");
    let docs = rx_script::docs::registry().expect("docs registry");
    let paths = |registry: &rx_script::Registry| -> BTreeSet<String> {
        registry
            .bindings
            .iter()
            .map(rx_script::Binding::path)
            .collect()
    };
    let gui = paths(&gui);
    let docs = paths(&docs);
    assert_eq!(
        gui, docs,
        "update rx_script::docs::modules() when a namespace is added or removed"
    );
}

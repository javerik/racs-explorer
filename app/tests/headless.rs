//! `racs-explorer --headless` as a process.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_racs-explorer"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Usage errors end the process before it reads.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

fn script(source: &str) -> Output {
    run(&["--headless", "--allow-unsigned", "--script", "-"], source)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rx-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn saves_a_snapshot_of_the_fake_camera() {
    let dir = TempDir::new("headless");
    let (file, image) = (dir.0.join("snapshot.lua"), dir.0.join("image.tif"));
    let source = "
        rx.camera.open('fake')
        assert(rx.camera.snapshot(), 'no frame')
        rx.io.save_tiff(rx.args[1], rx.frame.wait())
        print('saved')";
    std::fs::write(&file, source).unwrap();
    let grant = format!("fs-write={}", dir.0.display());
    let args = [
        "--headless",
        "--fake",
        "--allow-unsigned",
        "--grant",
        &grant,
        "--script",
        file.to_str().unwrap(),
        "--",
        image.to_str().unwrap(),
    ];
    let out = run(&args, "");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "saved");
    assert!(std::fs::metadata(&image).unwrap().len() > 0);
}

#[test]
fn exit_codes() {
    let out = script("print('out') error('boom')");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "out");
    assert!(String::from_utf8_lossy(&out.stderr).contains("stdin:1: boom"));

    let out = script("os.exit(7)");
    assert_eq!(out.status.code(), Some(7), "{out:?}");
}

#[test]
fn missing_permissions_are_denied() {
    let out = script("rx.http.get('https://denied.invalid')");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("permission denied: net-http"));
}

#[test]
fn usage_errors() {
    for (args, message) in [
        (&["--headless"][..], "--script"),
        (&["--headless", "--script", "-"], "--allow-unsigned"),
        (&["--script", "x.zip", "--allow-unsigned"], "--plugin"),
        (&["--script", "/none.lua", "--allow-unsigned"], "/none.lua"),
    ] {
        let out = run(args, "");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

#[test]
fn window_functions_fail_clearly() {
    for call in [
        "rx.app.screenshot('shot.png')",
        "rx.app.show('log', true)",
        "rx.view.list()",
    ] {
        let out = script(call);
        assert_eq!(out.status.code(), Some(1), "{call}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("not available in headless mode"),
            "{call}: {stderr}"
        );
    }
}

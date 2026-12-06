//! The author/CI flow against the real binary.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rx-plugin-cli-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str = r#"
id = "dev.example.cli"
name = "CLI Test"
version = "1.0.0"
author = "Tests"
description = "Exercises the CLI"
entry = "main.lua"
api_version = ">=0.1"
"#;

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rx-plugin"))
        .args(args)
        .output()
        .unwrap()
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn keygen_pack_sign_verify() {
    let dir = TempDir::new();
    let plugin = dir.join("plugin");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("manifest.toml"), MANIFEST).unwrap();
    fs::write(plugin.join("main.lua"), "return 42\n").unwrap();

    let prefix = dir.join("author");
    let keygen = run(&["keygen".as_ref(), prefix.as_os_str()]);
    assert_ok(&keygen);
    let public_key = dir.join("author.pub");
    let secret_key = dir.join("author.key");
    assert!(public_key.is_file());
    assert!(secret_key.is_file());
    assert!(!String::from_utf8_lossy(&keygen.stdout).contains(
        &fs::read_to_string(&secret_key).unwrap()["rx-plugin secret key\n".len()..]
            .trim()
            .to_string()
    ));

    let unsigned = dir.join("plugin.zip");
    let pack = run(&["pack".as_ref(), plugin.as_os_str(), unsigned.as_os_str()]);
    assert_ok(&pack);
    assert!(unsigned.is_file());

    let signed = dir.join("plugin-signed.zip");
    let sign = run(&[
        "sign".as_ref(),
        unsigned.as_os_str(),
        "--key".as_ref(),
        secret_key.as_os_str(),
        "--out".as_ref(),
        signed.as_os_str(),
    ]);
    assert_ok(&sign);
    assert!(signed.is_file());

    let verify = run(&[
        "verify".as_ref(),
        signed.as_os_str(),
        "--pub".as_ref(),
        public_key.as_os_str(),
    ]);
    assert_ok(&verify);
    assert!(String::from_utf8_lossy(&verify.stdout).contains("trusted:"));

    let other_prefix = dir.join("other");
    assert_ok(&run(&["keygen".as_ref(), other_prefix.as_os_str()]));
    let wrong = run(&[
        "verify".as_ref(),
        signed.as_os_str(),
        "--pub".as_ref(),
        dir.join("other.pub").as_os_str(),
    ]);
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("unknown key"));

    let unsigned_verify = run(&[
        "verify".as_ref(),
        unsigned.as_os_str(),
        "--pub".as_ref(),
        public_key.as_os_str(),
    ]);
    assert!(!unsigned_verify.status.success());
    assert!(String::from_utf8_lossy(&unsigned_verify.stderr).contains("unsigned"));
}

#[test]
fn sign_reads_the_secret_key_from_the_environment() {
    let dir = TempDir::new();
    let plugin = dir.join("plugin");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("manifest.toml"), MANIFEST).unwrap();
    fs::write(plugin.join("main.lua"), "return 1\n").unwrap();

    let prefix = dir.join("author");
    assert_ok(&run(&["keygen".as_ref(), prefix.as_os_str()]));
    let secret_text = fs::read_to_string(dir.join("author.key")).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_rx-plugin"))
        .args(["sign".as_ref(), plugin.as_os_str()])
        .env("RX_PLUGIN_SIGNING_KEY", secret_text)
        .output()
        .unwrap();
    assert_ok(&output);
    assert!(dir.join("plugin.zip").is_file());
}

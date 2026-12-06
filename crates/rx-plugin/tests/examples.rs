//! The bundled example plugins are valid packages with the expected ids.

use std::fs;
use std::path::Path;

use rx_plugin::{Manifest, Package};

fn plugins_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("plugins")
}

#[test]
fn every_example_plugin_is_a_valid_package() {
    let root = plugins_root();
    let mut ids = Vec::new();
    for entry in fs::read_dir(&root).unwrap() {
        let entry = entry.unwrap();
        if !entry.file_type().unwrap().is_dir() {
            continue;
        }
        let dir = entry.path();
        let package = Package::from_dir(&dir).unwrap_or_else(|error| {
            panic!("{} is not a valid plugin package: {error}", dir.display())
        });
        let manifest = package.manifest();
        assert!(
            manifest.supports_this_version(),
            "{} does not support the API of this build",
            manifest.id
        );
        assert!(!package.pack().unwrap().is_empty());
        ids.push(manifest.id.clone());
    }

    for expected in [
        "dev.javerik.racs.snapshot-stats",
        "dev.javerik.racs.profile-logger",
    ] {
        assert!(ids.iter().any(|id| id == expected), "missing {expected}");
    }
}

#[test]
fn example_manifests_declare_their_capabilities() {
    let root = plugins_root();
    let snapshot = Manifest::from_toml(
        &fs::read_to_string(root.join("snapshot-stats/manifest.toml")).unwrap(),
    )
    .unwrap();
    assert!(snapshot
        .capabilities
        .iter()
        .any(|capability| capability.id() == "camera-write"));

    let logger = Manifest::from_toml(
        &fs::read_to_string(root.join("profile-logger/manifest.toml")).unwrap(),
    )
    .unwrap();
    assert!(logger.capabilities.is_empty());
}

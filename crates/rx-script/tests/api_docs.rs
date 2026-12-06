//! The committed API reference must be exactly what the generator produces.

use std::path::PathBuf;

use rx_script::docs::{API_JSON_FILE, API_MARKDOWN_FILE};

const COMMITTED_MARKDOWN: &str = include_str!("../../../docs/scripting/api.md");
const COMMITTED_JSON: &str = include_str!("../../../docs/scripting/api.json");

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

#[test]
fn committed_reference_is_current() {
    let generated = rx_script::docs::generate().expect("generate reference");
    if std::env::var_os("RX_UPDATE_DOCS").is_some() {
        let root = root();
        std::fs::write(root.join(API_MARKDOWN_FILE), &generated.markdown).unwrap();
        std::fs::write(root.join(API_JSON_FILE), &generated.json).unwrap();
        return;
    }
    assert_eq!(
        COMMITTED_MARKDOWN, generated.markdown,
        "docs/scripting/api.md is stale; run `cargo run -p rx-script --example gen-api-docs` \
         or `RX_UPDATE_DOCS=1 cargo test -p rx-script --test api_docs`"
    );
    assert_eq!(
        COMMITTED_JSON, generated.json,
        "docs/scripting/api.json is stale; run `cargo run -p rx-script --example gen-api-docs` \
         or `RX_UPDATE_DOCS=1 cargo test -p rx-script --test api_docs`"
    );
}

#[test]
fn every_binding_is_documented_with_an_example() {
    let registry = rx_script::docs::registry().expect("registry");
    assert!(!registry.bindings.is_empty());
    for binding in &registry.bindings {
        assert!(
            !binding.doc.trim().is_empty(),
            "{} has no documentation",
            binding.path()
        );
        assert!(
            !binding.example.trim().is_empty(),
            "{} has no example",
            binding.path()
        );
        assert!(
            !binding.signature.trim().is_empty(),
            "{} has no signature",
            binding.path()
        );
    }
}

#[test]
fn json_has_the_documented_shape() {
    let generated = rx_script::docs::generate().expect("generate reference");
    let entries: Vec<serde_json::Value> = serde_json::from_str(&generated.json).unwrap();
    assert!(!entries.is_empty());
    let registry = rx_script::docs::registry().unwrap();
    assert_eq!(entries.len(), registry.bindings.len());
    for entry in &entries {
        let object = entry.as_object().expect("an object per binding");
        for key in [
            "path",
            "namespace",
            "name",
            "signature",
            "doc",
            "capability",
            "example",
        ] {
            assert!(object.contains_key(key), "{key} missing in {entry}");
        }
    }
    let keys: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                entry["namespace"].as_str().unwrap(),
                entry["name"].as_str().unwrap(),
            )
        })
        .collect();
    let sorted = {
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted
    };
    assert_eq!(keys, sorted, "entries are sorted by namespace then name");
}

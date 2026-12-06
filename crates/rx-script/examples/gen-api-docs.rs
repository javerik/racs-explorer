//! Writes `docs/scripting/api.md` and `api.json` from the binding registry.
//!
//! ```sh
//! cargo run -p rx-script --example gen-api-docs
//! ```
//!
//! `crates/rx-script/tests/api_docs.rs` runs the same generator and fails when the committed files
//! differ. Set `RX_UPDATE_DOCS=1` when running the tests to rewrite them.

use std::path::PathBuf;

use rx_script::docs::{API_JSON_FILE, API_MARKDOWN_FILE};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let generated = rx_script::docs::generate()?;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let markdown = root.join(API_MARKDOWN_FILE);
    let json = root.join(API_JSON_FILE);
    std::fs::write(&markdown, generated.markdown)?;
    std::fs::write(&json, generated.json)?;
    println!("wrote {}", markdown.display());
    println!("wrote {}", json.display());
    Ok(())
}

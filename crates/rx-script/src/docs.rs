//! The generated script API reference (`docs/scripting/api.md` and `api.json`).
//!
//! [`generate`] installs every script-side namespace into a temporary runtime and renders its
//! [`Registry`]. Output is sorted by namespace and name, so regenerating is deterministic.

use std::fmt::Write;
use std::sync::Arc;

use serde::Serialize;

use crate::api;
use crate::api::frame::{FrameMethodDoc, METHOD_DOCS};
use crate::registry::{ApiModule, Registry};
use crate::runtime::{ScriptConfig, ScriptRuntime};
use crate::ScriptError;

/// Committed reference files, relative to the workspace root.
pub const API_MARKDOWN_FILE: &str = "docs/scripting/api.md";
pub const API_JSON_FILE: &str = "docs/scripting/api.json";

/// Every namespace that ships in the `rx` table.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![
        Arc::new(api::camera::CameraApi),
        Arc::new(api::console::ConsoleApi),
        Arc::new(api::frame::FrameApi),
        Arc::new(api::hooks::HooksApi { hooks: Vec::new() }),
        Arc::new(api::HttpApi),
        Arc::new(api::io::IoApi),
        Arc::new(api::JsonApi),
        Arc::new(api::ui::UiApi),
        Arc::new(api::ui_ext::UiExtApi),
        Arc::new(api::ui_stock::UiStockApi),
        Arc::new(api::view::ImageApi),
        Arc::new(api::view::ViewApi),
        Arc::new(api::view::AppApi),
    ]
}

/// The registry of every namespace, for the generator and its staleness test.
pub fn registry() -> Result<Registry, ScriptError> {
    let (runtime, _host) = ScriptRuntime::new(ScriptConfig {
        modules: modules(),
        ..Default::default()
    });
    runtime.registry()
}

/// The rendered reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generated {
    pub markdown: String,
    pub json: String,
}

/// Renders the reference from a registry. Bindings are sorted by namespace and name.
pub fn render(registry: &Registry) -> Generated {
    Generated {
        markdown: markdown(registry),
        json: json(registry),
    }
}

/// Installs every namespace and renders the reference.
pub fn generate() -> Result<Generated, ScriptError> {
    Ok(render(&registry()?))
}

#[derive(Serialize)]
struct ApiEntry<'a> {
    path: String,
    namespace: &'a str,
    name: &'a str,
    signature: &'a str,
    doc: &'a str,
    capability: Option<&'a str>,
    example: &'a str,
}

fn sorted_bindings(registry: &Registry) -> Vec<&crate::Binding> {
    let mut bindings: Vec<_> = registry.bindings.iter().collect();
    bindings.sort_by(|a, b| (&a.ns, &a.name).cmp(&(&b.ns, &b.name)));
    bindings
}

fn json(registry: &Registry) -> String {
    let entries: Vec<ApiEntry<'_>> = sorted_bindings(registry)
        .into_iter()
        .map(|binding| ApiEntry {
            path: binding.path(),
            namespace: &binding.ns,
            name: &binding.name,
            signature: &binding.signature,
            doc: &binding.doc,
            capability: binding.capability.as_deref(),
            example: &binding.example,
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&entries).expect("the reference is serializable");
    text.push('\n');
    text
}

fn markdown(registry: &Registry) -> String {
    let mut out = String::from(
        "# Script API reference\n\n\
         Generated from the binding registry by\n\
         `cargo run -p rx-script --example gen-api-docs`. Do not edit it by hand.\n\n\
         The [scripting guide](guide.md) explains how to use these functions. The `Frame` userdata\n\
         methods are listed after the namespaces, and every [hook](hooks.md) has its own page.\n\n\
         Parameters and return values are in each signature. A function raises a Lua error for\n\
         invalid arguments, a host failure (no camera, an I/O or HTTP error) or a denied\n\
         capability; `pcall` catches it. Function-specific conditions are in the description.\n",
    );
    let mut ns: Option<&str> = None;
    for binding in sorted_bindings(registry) {
        if ns != Some(binding.ns.as_str()) {
            ns = Some(binding.ns.as_str());
            let dot = if binding.ns.is_empty() { "" } else { "." };
            let _ = write!(out, "\n## `rx{dot}{}`\n", binding.ns);
        }
        write_binding(&mut out, binding);
    }

    out.push_str("\n## `Frame` userdata methods\n\n");
    out.push_str(
        "Methods of the value returned by `rx.frame.current()` and `rx.frame.wait()`, called with \
         `:` (for example `frame:stats(1)`). Part indices are 1-based; pixel coordinates are \
         0-based.\n",
    );
    for method in METHOD_DOCS {
        write_frame_method(&mut out, method);
    }
    out
}

fn write_binding(out: &mut String, binding: &crate::Binding) {
    let _ = write!(out, "\n### `{}{}`\n", binding.path(), binding.signature);
    if !binding.doc.is_empty() {
        let _ = write!(out, "\n{}\n", binding.doc);
    }
    if !binding.example.is_empty() {
        let _ = write!(out, "\nExample:\n\n```lua\n{}\n```\n", binding.example);
    }
    if let Some(capability) = &binding.capability {
        let _ = write!(out, "\nNeeds permission: `{capability}`\n");
    }
}

fn write_frame_method(out: &mut String, method: &FrameMethodDoc) {
    let _ = write!(out, "\n### `frame:{}{}`\n", method.name, method.signature);
    let _ = write!(out, "\n{}\n", method.doc);
    let _ = write!(out, "\nExample:\n\n```lua\n{}\n```\n", method.example);
}

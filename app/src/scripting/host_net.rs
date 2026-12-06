//! Host side of rx.http and rx.json (#13): pure script-side modules, nothing to answer here.

use std::sync::Arc;

use rx_script::{ApiModule, HostRequest};

use crate::app::ExplorerApp;

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![
        Arc::new(rx_script::api::HttpApi),
        Arc::new(rx_script::api::JsonApi),
    ]
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {}

/// `rx.http` and `rx.json` run entirely on the script thread; no request reaches the host.
pub fn handle(_app: &mut ExplorerApp, _ctx: &egui::Context, req: HostRequest) {
    req.unsupported();
}

/// Once per frame.
pub fn tick(_app: &mut ExplorerApp, _ctx: &egui::Context) {}

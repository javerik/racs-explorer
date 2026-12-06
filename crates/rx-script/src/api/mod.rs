//! Script side of the `rx.*` namespaces. Each namespace is one file with one [`crate::ApiModule`].

pub mod camera;
pub mod console;
pub mod frame;
pub mod hooks;
pub mod http;
pub mod io;
pub mod json;
pub mod overlay;
pub mod ui;
pub mod ui_ext;
pub mod ui_stock;
pub mod view;

pub use http::HttpApi;
pub use json::JsonApi;
pub use view::{AppApi, ImageApi, ViewApi};

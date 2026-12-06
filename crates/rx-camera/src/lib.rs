#![forbid(unsafe_code)]
//! Camera layer on aravis-port v0.3.0: discovery, GenICam metadata and feature model, camera worker.
//!
//! See docs/architecture.md, docs/aravis-port-v0.3.0.md (gaps and workarounds) and docs/roadmap.md.

pub mod acquisition;
pub mod aoi;
pub mod apptree;
pub mod camera_io;
pub mod config;
pub mod discovery;
pub mod events;
pub mod feature_model;
pub mod file_access;
pub mod force_ip;
pub mod genicam_meta;
pub mod layout_params;
pub mod nic;
pub mod worker;

pub use aravis_port;

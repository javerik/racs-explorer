//! Lua scripting contract (ADR 0006): every script runs on its own thread, talks to the application
//! through [`HostRequest`]s and gets its `rx.*` functions from [`ApiModule`]s.
//!
//! A new namespace is one type that implements [`ApiModule`], added to [`ScriptConfig::modules`]:
//!
//! ```
//! use rx_script::{ApiModule, Binding, Capability, HostValue, Lua, LuaError, Registry, ScriptCtx, Value};
//!
//! struct CameraApi;
//!
//! impl ApiModule for CameraApi {
//!     fn name(&self) -> &'static str {
//!         "camera"
//!     }
//!
//!     fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), LuaError> {
//!         let set = Binding::new("camera", "set")
//!             .signature("(feature: string, value: any)")
//!             .doc("Writes a camera feature.")
//!             .requires(Capability::CameraWrite);
//!         reg.function(lua, ctx, set, |lua, ctx, (feature, value): (String, Value)| {
//!             let value = HostValue::from_lua(lua, &value)?;
//!             ctx.call("camera", "set", vec![feature.into(), value])?;
//!             Ok(())
//!         })
//!     }
//! }
//! ```
#![forbid(unsafe_code)]

pub mod api;
mod capability;
mod core_api;
mod ctx;
pub mod docs;
pub mod hooks;
mod host;
mod paths;
mod registry;
mod runtime;
mod value;

pub use capability::{AllowAll, Capability, Denied, DenyAll, PermissionGate};
pub use ctx::{KeepAlive, ScriptCtx, ScriptError};
pub use host::{
    HookEvent, HostError, HostReply, HostRequest, Origin, OutputStream, Payload, ReplySender,
    ScriptId, ScriptInfo, ScriptOutput,
};
pub use paths::{user_data_dir, DATA_FOLDER};
pub use registry::{ApiModule, Binding, HookDoc, Registry};
pub use runtime::{HostSide, ScriptConfig, ScriptHandle, ScriptRuntime, ScriptState, SpawnOptions};
pub use value::HostValue;

pub use rust_lua::{
    AnyUserData, Error as LuaError, Function, Lua, Table, UserData, UserDataMethods, Value,
};

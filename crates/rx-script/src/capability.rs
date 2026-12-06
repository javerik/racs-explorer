//! What a script may do, and who decides.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::host::ScriptInfo;

/// A permission a binding needs. Scopes describe what is asked for (or granted).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Capability {
    /// HTTP requests to hosts matching these patterns.
    NetHttp { hosts: Vec<String> },
    /// Reading this file, or files below this directory.
    FsRead { scope: PathBuf },
    /// Writing this file, or files below this directory.
    FsWrite { scope: PathBuf },
    /// Writing camera features and executing commands.
    CameraWrite,
    /// Up- and downloading files on the camera.
    CameraFiles,
    /// Changing the layout or preferences of the application.
    AppControl,
    /// Starting processes.
    Process,
    /// Running code without a trusted signature.
    UnsignedCode,
}

impl Capability {
    /// The name without scope, the same as the serialized `kind`.
    pub fn id(&self) -> &'static str {
        match self {
            Self::NetHttp { .. } => "net-http",
            Self::FsRead { .. } => "fs-read",
            Self::FsWrite { .. } => "fs-write",
            Self::CameraWrite => "camera-write",
            Self::CameraFiles => "camera-files",
            Self::AppControl => "app-control",
            Self::Process => "process",
            Self::UnsignedCode => "unsigned-code",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())?;
        match self {
            Self::NetHttp { hosts } => write!(f, " ({})", hosts.join(", ")),
            Self::FsRead { scope } | Self::FsWrite { scope } => write!(f, " ({})", scope.display()),
            _ => Ok(()),
        }
    }
}

/// A refused [`Capability`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("permission denied: {capability}: {reason}")]
pub struct Denied {
    pub capability: Capability,
    pub reason: String,
}

/// Decides whether a script may use a capability.
///
/// `check` runs on the script thread and may block, e.g. until the user answers a prompt. A blocked
/// check delays [`ScriptHandle::stop`](crate::ScriptHandle::stop), so a host that stops a script
/// must also close its open prompts.
pub trait PermissionGate: Send + Sync {
    fn check(&self, script: &ScriptInfo, capability: &Capability) -> Result<(), Denied>;
}

/// Grants everything (tests, development).
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAll;

impl PermissionGate for AllowAll {
    fn check(&self, _: &ScriptInfo, _: &Capability) -> Result<(), Denied> {
        Ok(())
    }
}

/// Refuses everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

impl PermissionGate for DenyAll {
    fn check(&self, _: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
        Err(Denied {
            capability: capability.clone(),
            reason: "scripts have no permissions here".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialized_kind_matches_id() {
        let all = [
            Capability::NetHttp {
                hosts: vec!["*.example.com".into()],
            },
            Capability::FsRead {
                scope: "/data".into(),
            },
            Capability::FsWrite {
                scope: "/data".into(),
            },
            Capability::CameraWrite,
            Capability::CameraFiles,
            Capability::AppControl,
            Capability::Process,
            Capability::UnsignedCode,
        ];
        for cap in all {
            let json = serde_json::to_value(&cap).unwrap();
            assert_eq!(json["kind"], cap.id());
            assert_eq!(serde_json::from_value::<Capability>(json).unwrap(), cap);
        }
    }

    #[test]
    fn display_shows_the_scope() {
        let cap = Capability::NetHttp {
            hosts: vec!["a.example".into(), "b.example".into()],
        };
        assert_eq!(cap.to_string(), "net-http (a.example, b.example)");
        assert_eq!(Capability::CameraWrite.to_string(), "camera-write");
    }
}

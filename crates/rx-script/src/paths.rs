//! Resolves the paths `rx.io` uses and checks them against the script's capabilities.
//!
//! A path is made absolute (relative ones against the script's data directory), its `..` parts are
//! normalised and the symlinks of the existing prefix are resolved. Only then is the permission
//! gate asked, so a symlink cannot escape a granted folder. The script's own data directory needs
//! no grant.

use std::path::{Component, Path, PathBuf};

use crate::capability::{Capability, Denied};
use crate::ctx::ScriptCtx;
use crate::host::Origin;

/// Where the data directories of all scripts live below the user data directory.
pub const DATA_FOLDER: &str = "script-data";

/// The application's folder in the user data directory.
pub fn user_data_dir() -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("dev", "javerik", "racs-explorer")?;
    Some(dirs.data_dir().to_path_buf())
}

/// A path resolution or permission error.
#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("cannot find the user data directory")]
    NoDataDir,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Denied(#[from] Denied),
}

impl From<PathError> for rust_lua::Error {
    fn from(error: PathError) -> Self {
        Self::runtime(error.to_string())
    }
}

/// Which capability a path needs.
#[derive(Debug, Clone, Copy)]
enum Access {
    Read,
    Write,
}

/// The paths of one script: its writable data directory and the root for relative paths.
#[derive(Debug, Clone)]
pub struct ScriptPaths {
    data_dir: PathBuf,
}

impl ScriptPaths {
    /// The paths for this script. The directory is created on first use.
    pub fn new(ctx: &ScriptCtx) -> Result<Self, PathError> {
        if let Some(dir) = ctx.data_dir() {
            return Ok(Self {
                data_dir: dir.to_path_buf(),
            });
        }
        let folder = match &ctx.info().origin {
            Origin::Plugin { id, .. } => sanitize(id),
            // Needs no permission, so it must not hold the files of the user's scripts.
            Origin::Agent { .. } => "agent".into(),
            _ => "scripts".into(),
        };
        Ok(Self {
            data_dir: user_data_dir()
                .ok_or(PathError::NoDataDir)?
                .join(DATA_FOLDER)
                .join(folder),
        })
    }

    /// The script's writable folder, created if needed. It needs no permission.
    pub fn data_dir(&self) -> Result<PathBuf, PathError> {
        std::fs::create_dir_all(&self.data_dir)?;
        Ok(std::fs::canonicalize(&self.data_dir).unwrap_or_else(|_| self.data_dir.clone()))
    }

    /// Resolves a path and asks for [`Capability::FsRead`] if it is outside the data directory.
    pub fn read(&self, ctx: &ScriptCtx, path: impl AsRef<Path>) -> Result<PathBuf, PathError> {
        self.require(ctx, Access::Read, path.as_ref())
    }

    /// Resolves a path and asks for [`Capability::FsWrite`] if it is outside the data directory.
    pub fn write(&self, ctx: &ScriptCtx, path: impl AsRef<Path>) -> Result<PathBuf, PathError> {
        self.require(ctx, Access::Write, path.as_ref())
    }

    fn require(&self, ctx: &ScriptCtx, access: Access, path: &Path) -> Result<PathBuf, PathError> {
        let resolved = resolve(path, &self.data_dir).map_err(|e| PathError::Io(prefix(path, e)))?;
        if self.is_data_dir(&resolved) {
            if matches!(access, Access::Write) {
                std::fs::create_dir_all(&self.data_dir)?;
            }
            return Ok(resolved);
        }
        let capability = match access {
            Access::Read => Capability::FsRead {
                scope: resolved.clone(),
            },
            Access::Write => Capability::FsWrite {
                scope: resolved.clone(),
            },
        };
        ctx.require(&capability)?;
        Ok(resolved)
    }

    fn is_data_dir(&self, path: &Path) -> bool {
        if path.starts_with(&self.data_dir) {
            return true;
        }
        std::fs::canonicalize(&self.data_dir)
            .map(|base| path.starts_with(base))
            .unwrap_or(false)
    }
}

/// Makes `path` absolute relative to `base`, normalises `..` and resolves the symlinks of the
/// existing prefix. The part that does not exist yet is appended lexically.
pub fn resolve(path: &Path, base: &Path) -> std::io::Result<PathBuf> {
    resolve_depth(path, base, 0)
}

fn resolve_depth(path: &Path, base: &Path, depth: usize) -> std::io::Result<PathBuf> {
    if depth > 32 {
        return Err(std::io::Error::other("too many levels of symbolic links"));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let components: Vec<Component> = absolute.components().collect();
    let mut current = PathBuf::new();
    for (i, component) in components.iter().enumerate() {
        current.push(component.as_os_str());
        if std::fs::canonicalize(&current).is_ok() {
            continue;
        }
        // The first missing component may be a symlink whose target does not exist yet. Follow it
        // before the scope check, or a write through it could land outside the allowed folder.
        if std::fs::symlink_metadata(&current)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            let target = std::fs::read_link(&current)?;
            let parent = current
                .parent()
                .ok_or_else(|| std::io::Error::other("the path has no parent"))?;
            let mut target = if target.is_absolute() {
                target
            } else {
                parent.join(target)
            };
            for component in &components[i + 1..] {
                target.push(component.as_os_str());
            }
            return resolve_depth(&target, parent, depth + 1);
        }
        // A genuinely missing part: resolve the existing parent and append the rest.
        let parent = current
            .parent()
            .ok_or_else(|| std::io::Error::other("the path has no parent"))?;
        let mut resolved = std::fs::canonicalize(parent)?;
        for component in &components[i..] {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(name) => resolved.push(name),
                Component::RootDir | Component::Prefix(_) => {}
            }
        }
        return Ok(resolved);
    }
    std::fs::canonicalize(absolute)
}

/// A directory name for a plugin id, without separators or `.`/`..`.
fn sanitize(id: &str) -> String {
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name == "." || name == ".." {
        "plugin".into()
    } else {
        name
    }
}

fn prefix(path: &Path, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use crossbeam_channel::{bounded, unbounded};

    use super::*;
    use crate::capability::PermissionGate;
    use crate::ctx::{Links, ScriptCtx};
    use crate::host::{ScriptId, ScriptInfo};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rx-script-paths-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn ctx(gate: Arc<dyn PermissionGate>) -> ScriptCtx {
        let (_inbox, events) = bounded(1);
        let (_stop, stopped) = bounded(1);
        let (requests, _) = unbounded();
        let (output, _) = bounded(1);
        ScriptCtx::new(
            ScriptInfo {
                id: ScriptId(1),
                name: "test".into(),
                origin: Origin::Console,
            },
            Links {
                gate,
                requests,
                output,
                inbox: events,
                stop: stopped,
                wake: Arc::new(|| {}),
                call_timeout: std::time::Duration::from_secs(1),
                data_dir: None,
            },
        )
    }

    struct Only(PathBuf);

    impl PermissionGate for Only {
        fn check(&self, _: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
            let scope = match capability {
                Capability::FsRead { scope } | Capability::FsWrite { scope } => scope,
                _ => {
                    return Err(Denied {
                        capability: capability.clone(),
                        reason: "not file access".into(),
                    })
                }
            };
            if scope.starts_with(&self.0) {
                Ok(())
            } else {
                Err(Denied {
                    capability: capability.clone(),
                    reason: "outside the allowed folder".into(),
                })
            }
        }
    }

    #[test]
    fn absolute_and_relative_paths_resolve() {
        let base = temp_dir("base");
        let absolute = base.join("a.txt");
        assert_eq!(resolve(&absolute, &base).unwrap(), absolute);
        assert_eq!(resolve(Path::new("a.txt"), &base).unwrap(), absolute);
        assert_eq!(resolve(Path::new("sub/../a.txt"), &base).unwrap(), absolute);
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn parent_parts_are_normalised_and_can_escape() {
        let root = temp_dir("escape");
        let base = root.join("base");
        std::fs::create_dir_all(&base).unwrap();
        let outside = root.join("outside.txt");
        assert_eq!(
            resolve(Path::new("../outside.txt"), &base).unwrap(),
            outside
        );
        let ctx = ctx(Arc::new(Only(base.clone())));
        let paths = ScriptPaths {
            data_dir: base.clone(),
        };
        let denied = paths
            .read(&ctx, "../outside.txt")
            .expect_err("must not escape the granted folder");
        assert!(denied.to_string().contains("permission denied"), "{denied}");
        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_of_the_existing_prefix_are_resolved() {
        let root = temp_dir("symlink");
        let base = root.join("base");
        let outside = root.join("outside");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();
        assert_eq!(
            resolve(Path::new("link/file.txt"), &base).unwrap(),
            outside.join("file.txt")
        );
        assert_eq!(
            resolve(Path::new("link/../outside/file.txt"), &base).unwrap(),
            outside.join("file.txt")
        );

        let ctx = ctx(Arc::new(Only(base.clone())));
        let paths = ScriptPaths {
            data_dir: base.clone(),
        };
        let denied = paths
            .write(&ctx, "link/file.txt")
            .expect_err("a symlink must not escape the granted folder");
        assert!(denied.to_string().contains("permission denied"), "{denied}");

        // A dangling symlink must be followed too, or a write could create the target outside.
        std::os::unix::fs::symlink(root.join("not-yet.txt"), base.join("dangling")).unwrap();
        assert_eq!(
            resolve(Path::new("dangling"), &base).unwrap(),
            root.join("not-yet.txt")
        );
        let denied = paths
            .write(&ctx, "dangling")
            .expect_err("a dangling symlink must not escape the granted folder");
        assert!(denied.to_string().contains("permission denied"), "{denied}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_data_directory_needs_no_grant() {
        let root = temp_dir("data");
        let paths = ScriptPaths {
            data_dir: root.join("data"),
        };
        let ctx = ctx(Arc::new(Only(root.join("somewhere-else"))));
        let path = paths.write(&ctx, "note.txt").unwrap();
        assert_eq!(path, paths.data_dir().unwrap().join("note.txt"));
        std::fs::remove_dir_all(root).ok();
    }
}

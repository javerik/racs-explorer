//! `manifest.toml`: what a plugin is, which API it needs and what it may do.

use std::path::{Component, Path};

use rx_script::Capability;
use serde::{Deserialize, Serialize};

/// The manifest file at the root of every plugin package.
pub const MANIFEST_FILE: &str = "manifest.toml";

/// A plugin's [`MANIFEST_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Reverse-DNS id, e.g. `dev.example.focus-stack`.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Plugin version.
    pub version: semver::Version,
    /// Author or vendor.
    pub author: String,
    /// What the plugin does.
    pub description: String,
    /// Relative path of the Lua entry file inside the package.
    pub entry: String,
    /// Versions of the `rx` API the plugin supports.
    pub api_version: semver::VersionReq,
    /// Permissions the plugin asks for.
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Start the plugin when the application starts.
    #[serde(default)]
    pub autostart: bool,
    /// Optional relative path of an icon inside the package.
    #[serde(default)]
    pub icon: Option<String>,
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// The `manifest.toml` text. Reading it back gives the same manifest.
    pub fn to_toml(&self) -> String {
        // Plain values first: TOML puts the capability tables after them.
        #[derive(Serialize)]
        struct Text<'a> {
            id: &'a str,
            name: &'a str,
            version: &'a semver::Version,
            author: &'a str,
            description: &'a str,
            entry: &'a str,
            api_version: &'a semver::VersionReq,
            autostart: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            icon: Option<&'a str>,
            capabilities: &'a [Capability],
        }
        let text = Text {
            id: &self.id,
            name: &self.name,
            version: &self.version,
            author: &self.author,
            description: &self.description,
            entry: &self.entry,
            api_version: &self.api_version,
            autostart: self.autostart,
            icon: self.icon.as_deref(),
            capabilities: &self.capabilities,
        };
        // Only strings, booleans and tables of them: serialising cannot fail.
        toml::to_string(&text).unwrap_or_default()
    }

    /// The `api_version` requirement for plugins written against this build: its minor version,
    /// e.g. `^1.0` (that is `>=1.0.0, <2.0.0`).
    pub fn this_api_version() -> semver::VersionReq {
        let version = semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .unwrap_or_else(|_| semver::Version::new(0, 1, 0));
        let text = format!("^{}.{}", version.major, version.minor);
        semver::VersionReq::parse(&text).unwrap_or(semver::VersionReq::STAR)
    }

    /// Whether the plugin works with the scripting API of this build. It has the version of the
    /// workspace, like `rx.version`.
    pub fn supports_this_version(&self) -> bool {
        semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .is_ok_and(|version| supports(&self.api_version, &version))
    }

    /// Checks the fields the format constrains. Every error names its field.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !is_reverse_dns(&self.id) {
            return Err(ValidationError::new(
                "id",
                "must be reverse-DNS (lowercase letters, digits and dots, e.g. `dev.example.plugin`)",
            ));
        }
        if self.name.trim().is_empty() {
            return Err(ValidationError::new("name", "must not be empty"));
        }
        if self.author.trim().is_empty() {
            return Err(ValidationError::new("author", "must not be empty"));
        }
        if self.description.trim().is_empty() {
            return Err(ValidationError::new("description", "must not be empty"));
        }
        validate_entry(&self.entry)?;
        if let Some(icon) = &self.icon {
            validate_relative_path("icon", icon)?;
        }
        Ok(())
    }
}

/// A manifest field that failed [`Manifest::validate`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid manifest field `{field}`: {message}")]
pub struct ValidationError {
    pub field: &'static str,
    pub message: String,
}

impl ValidationError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// Any error while reading a manifest.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest is not valid TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error(transparent)]
    Invalid(#[from] ValidationError),
}

fn is_reverse_dns(id: &str) -> bool {
    let mut segments = id.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    if first.is_empty()
        || !first
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return false;
    }
    let mut rest = 0;
    for segment in segments {
        rest += 1;
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
    }
    rest > 0
}

fn validate_entry(entry: &str) -> Result<(), ValidationError> {
    validate_relative_path("entry", entry)?;
    if Path::new(entry)
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("lua")
    {
        return Err(ValidationError::new(
            "entry",
            "must be a relative path to a `.lua` file inside the package",
        ));
    }
    Ok(())
}

fn validate_relative_path(field: &'static str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::new(field, "must not be empty"));
    }
    if value.contains('\\') {
        return Err(ValidationError::new(
            field,
            "must use `/` separators, not backslashes",
        ));
    }
    if value.contains(':') {
        return Err(ValidationError::new(
            field,
            "must be relative (drive letters are not allowed)",
        ));
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(ValidationError::new(field, "must be a relative path"));
    }
    for component in path.components() {
        match component {
            Component::Normal(part) if !part.is_empty() => {}
            _ => {
                return Err(ValidationError::new(
                    field,
                    "must be a relative path without `.` or `..` segments",
                ));
            }
        }
    }
    Ok(())
}

/// Whether a plugin requiring `req` runs on API `version`. API 1.x is the pre-release API 0.1
/// unchanged, so plugins written for 0.1 (e.g. saved from the AI chat before 1.0) keep working.
fn supports(req: &semver::VersionReq, version: &semver::Version) -> bool {
    req.matches(version) || (version.major == 1 && req.matches(&semver::Version::new(0, 1, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_1_runs_plugins_written_for_0_1() {
        let v = |s: &str| semver::Version::parse(s).unwrap();
        let req = |s: &str| semver::VersionReq::parse(s).unwrap();
        assert!(supports(&req("^0.1"), &v("1.0.0")));
        assert!(supports(&req("^1.0"), &v("1.2.0")));
        assert!(!supports(&req("^0.2"), &v("1.0.0")));
        assert!(!supports(&req("^0.1"), &v("2.0.0")));
        assert!(!supports(&req("^2.0"), &v("1.0.0")));
    }

    #[test]
    fn written_manifests_read_back_the_same() {
        let read = Manifest::from_toml(&manifest("")).unwrap();
        let text = read.to_toml();
        assert_eq!(Manifest::from_toml(&text).unwrap(), read, "{text}");
        let mut bare = read;
        bare.icon = None;
        bare.capabilities.clear();
        assert_eq!(Manifest::from_toml(&bare.to_toml()).unwrap(), bare);
    }

    #[test]
    fn plugins_made_for_this_build_support_it() {
        let mut read = Manifest::from_toml(&manifest("")).unwrap();
        read.api_version = Manifest::this_api_version();
        assert!(read.supports_this_version(), "{}", read.api_version);
    }

    fn manifest(overrides: &str) -> String {
        let mut text = String::from(
            r#"
id = "dev.example.focus"
name = "Focus Stack"
version = "1.2.3"
author = "Example"
description = "Stacks camera images"
entry = "main.lua"
api_version = ">=0.1, <0.2"
autostart = true
icon = "assets/icon.png"

[[capabilities]]
kind = "net-http"
hosts = ["api.example.com"]

[[capabilities]]
kind = "fs-read"
scope = "data"
"#,
        );
        text.push_str(overrides);
        text
    }

    #[test]
    fn parses_a_good_manifest() {
        let manifest = Manifest::from_toml(&manifest("")).unwrap();
        assert_eq!(manifest.id, "dev.example.focus");
        assert_eq!(manifest.version, semver::Version::new(1, 2, 3));
        assert!(manifest.autostart);
        assert_eq!(manifest.icon.as_deref(), Some("assets/icon.png"));
        assert_eq!(manifest.capabilities.len(), 2);
        assert_eq!(manifest.capabilities[0].id(), "net-http");
        assert_eq!(manifest.capabilities[1].id(), "fs-read");
    }

    #[test]
    fn autostart_defaults_to_false() {
        let text = manifest("").replace("autostart = true\n", "");
        assert!(!Manifest::from_toml(&text).unwrap().autostart);
    }

    #[test]
    fn rejects_bad_id() {
        for id in [
            "",
            "plugin",
            "Dev.example.plugin",
            "dev..plugin",
            "dev.exa_mple",
        ] {
            let text = manifest("").replace("dev.example.focus", id);
            let error = Manifest::from_toml(&text).unwrap_err();
            assert!(error.to_string().contains("`id`"), "{id:?} gave {error}");
        }
    }

    #[test]
    fn rejects_empty_fields_by_name() {
        for (field, old) in [
            ("name", "name = \"Focus Stack\""),
            ("author", "author = \"Example\""),
            ("description", "description = \"Stacks camera images\""),
        ] {
            let text = manifest("").replace(old, &format!("{field} = \"  \""));
            let error = Manifest::from_toml(&text).unwrap_err();
            assert!(error.to_string().contains(&format!("`{field}`")), "{error}");
        }
    }

    #[test]
    fn rejects_bad_entry() {
        for entry in [
            "",
            "/main.lua",
            "../main.lua",
            "src/../main.lua",
            "src\\main.lua",
            "C:/main.lua",
            "main.txt",
        ] {
            let escaped = entry.replace('\\', "\\\\");
            let text = manifest("").replace("main.lua", &escaped);
            let error = Manifest::from_toml(&text).unwrap_err();
            assert!(
                error.to_string().contains("`entry`"),
                "{entry:?} gave {error}"
            );
        }
    }

    #[test]
    fn rejects_bad_icon() {
        let text = manifest("").replace("assets/icon.png", "../icon.png");
        let error = Manifest::from_toml(&text).unwrap_err();
        assert!(error.to_string().contains("`icon`"), "{error}");
    }
}

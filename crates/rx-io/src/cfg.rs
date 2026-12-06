//! Camera configuration `.cfg` files.
//!
//! A `.cfg` holds one of two things:
//! 1. the raw `UserSetCurrent` file downloaded via FileAccess (JSON, written verbatim), or
//! 2. a GenApi feature bag in the GenApi persistence text format (fallback when the camera has
//!    no `UserSetCurrent` file).
//!
//! # GenApi persistence format
//!
//! As written by `operator<<(std::ostream&, const CFeatureBag&)` (GenApi `Persistence.h`):
//!
//! ```text
//! # {05D8C294-F295-4dfb-9D01-096BD04049F4}
//! # GenApi persistence file (version 3.5.0)
//! # Device = <info string>
//! CameraMode\tImage
//! AoiHeight\t1088
//! ```
//!
//! - Line 1 is `# ` + [`GENAPI_PERSISTENCE_MAGIC`]. A file whose first line holds
//!   [`GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER`] instead was written by GenApi's selector-aware
//!   `CFeatureBagger` (GenApi loads those with `UnBag`); it uses the same comment and
//!   `name<TAB>value` lines. Both GUIDs were taken from the strings of a GenApi
//!   binary (GenICam package 2025.10), next to the GenApi messages "The stream is not a GenApi
//!   feature stream since it is missing the magic GUID in the first line".
//! - Lines starting with `#` are comments (GenApi `EatComments`); empty lines are ignored.
//! - Every other line is `name`, one TAB, then the value up to the end of the line (the value may
//!   contain spaces; it is the node's `ToString()`). `\r\n` line ends are accepted.
//! - Order matters: values are restored in file order. Saving writes `CameraMode`, `FIR`,
//!   `ProfileTriggerMode`, `EnableDC2`, `EnableDC1` first ([`PRIORITY_FEATURES`]), then the full
//!   bag (`StoreToBag`); loading applies it twice between `DeviceRegistersStreamingStart` / `End`.
//!
//! [`FeatureBag`] keeps the header comments (everything after the magic line) and writes them
//! back; comments between feature lines are moved to the header on write.

use std::io::Write;
use std::path::Path;

use crate::{IoError, Result};

/// GUID in the first line of a GenApi `CFeatureBag` persistence file.
pub const GENAPI_PERSISTENCE_MAGIC: &str = "{05D8C294-F295-4dfb-9D01-096BD04049F4}";
/// GUID in the first line of a GenApi `CFeatureBagger` (selector-aware) persistence file.
pub const GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER: &str = "{4709CB3C-7322-4460-84C3-DA11DDA09939}";
/// Version comment written when a bag has no header comments of its own.
pub const DEFAULT_VERSION_COMMENT: &str = "GenApi persistence file (version 3.5.0)";
/// Features stored (when RW) before the full bag so they are restored first.
pub const PRIORITY_FEATURES: [&str; 5] = [
    "CameraMode",
    "FIR",
    "ProfileTriggerMode",
    "EnableDC2",
    "EnableDC1",
];

/// Which GenApi class wrote a feature bag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BagKind {
    /// `CFeatureBag` ([`GENAPI_PERSISTENCE_MAGIC`]).
    FeatureBag,
    /// `CFeatureBagger` ([`GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER`]).
    FeatureBagger,
}

impl BagKind {
    pub fn magic(self) -> &'static str {
        match self {
            BagKind::FeatureBag => GENAPI_PERSISTENCE_MAGIC,
            BagKind::FeatureBagger => GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER,
        }
    }

    /// Detects the kind from the first line of a file.
    pub fn from_first_line(line: &str) -> Option<Self> {
        if line.contains(GENAPI_PERSISTENCE_MAGIC) {
            Some(BagKind::FeatureBag)
        } else if line.contains(GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER) {
            Some(BagKind::FeatureBagger)
        } else {
            None
        }
    }
}

/// An ordered GenApi feature bag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureBag {
    pub kind: BagKind,
    /// Comment lines after the magic line, without the leading `#` and one following space.
    pub comments: Vec<String>,
    /// `(name, value)` in file order.
    pub features: Vec<(String, String)>,
}

impl Default for FeatureBag {
    fn default() -> Self {
        Self::new()
    }
}

impl FeatureBag {
    /// An empty `CFeatureBag` with the default version comment.
    pub fn new() -> Self {
        Self {
            kind: BagKind::FeatureBag,
            comments: vec![DEFAULT_VERSION_COMMENT.to_owned()],
            features: Vec::new(),
        }
    }

    /// Appends a feature.
    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.features.push((name.into(), value.into()));
    }

    /// First value stored for `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.features
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Parses persistence text; the first line must carry one of the magic GUIDs.
    pub fn parse(text: &str) -> Result<Self> {
        let err = |line: usize, msg: &str| IoError::Parse {
            path: None,
            line,
            msg: msg.to_owned(),
        };
        let mut lines = text.lines().map(|l| l.strip_suffix('\r').unwrap_or(l));
        let first = lines.next().unwrap_or("");
        let kind = BagKind::from_first_line(first).ok_or_else(|| {
            err(
                1,
                "not a GenApi feature stream: magic GUID missing in the first line",
            )
        })?;
        let mut bag = FeatureBag {
            kind,
            comments: Vec::new(),
            features: Vec::new(),
        };
        for (i, line) in lines.enumerate() {
            if let Some(c) = line.strip_prefix('#') {
                bag.comments
                    .push(c.strip_prefix(' ').unwrap_or(c).to_owned());
            } else if line.trim().is_empty() {
                continue;
            } else if let Some((name, value)) = line.split_once('\t') {
                if name.is_empty() {
                    return Err(err(i + 2, "empty feature name"));
                }
                bag.features.push((name.to_owned(), value.to_owned()));
            } else {
                return Err(err(i + 2, "incomplete key - value set (missing TAB)"));
            }
        }
        Ok(bag)
    }

    /// Serialises to persistence text.
    pub fn to_text(&self) -> String {
        let mut s = format!("# {}\n", self.kind.magic());
        let default = [DEFAULT_VERSION_COMMENT.to_owned()];
        let comments = if self.comments.is_empty() {
            &default[..]
        } else {
            &self.comments[..]
        };
        for c in comments {
            s.push_str("# ");
            s.push_str(c);
            s.push('\n');
        }
        for (n, v) in &self.features {
            s.push_str(n);
            s.push('\t');
            s.push_str(v);
            s.push('\n');
        }
        s
    }

    /// Writes persistence text.
    pub fn write<W: Write>(&self, mut w: W) -> Result<()> {
        w.write_all(self.to_text().as_bytes())?;
        w.flush()?;
        Ok(())
    }
}

/// What a `.cfg` file contains.
#[derive(Debug, Clone, PartialEq)]
pub enum CfgContent {
    /// GenApi persistence text.
    FeatureBag(FeatureBag),
    /// `UserSetCurrent` JSON; the raw bytes are kept for a verbatim upload.
    UserSetJson(Vec<u8>),
    /// Anything else (raw bytes); the caller may still try to upload it as `UserSetCurrent`.
    Other(Vec<u8>),
}

impl CfgContent {
    /// Classifies file content: magic GUID in the first line -> feature bag (parse errors are
    /// returned); valid JSON -> `UserSetJson`; else `Other`.
    pub fn detect(bytes: &[u8]) -> Result<Self> {
        if is_feature_bag(bytes) {
            let text = String::from_utf8_lossy(bytes);
            return FeatureBag::parse(&text).map(CfgContent::FeatureBag);
        }
        if serde_json::from_slice::<serde_json::Value>(bytes).is_ok() {
            Ok(CfgContent::UserSetJson(bytes.to_vec()))
        } else {
            Ok(CfgContent::Other(bytes.to_vec()))
        }
    }

    /// Raw bytes to write back / upload.
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            CfgContent::FeatureBag(b) => b.to_text().into_bytes(),
            CfgContent::UserSetJson(v) | CfgContent::Other(v) => v.clone(),
        }
    }
}

/// True when the first line of `bytes` carries one of the GenApi persistence GUIDs.
pub fn is_feature_bag(bytes: &[u8]) -> bool {
    let end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    BagKind::from_first_line(&String::from_utf8_lossy(&bytes[..end])).is_some()
}

/// Loads and classifies a `.cfg` file.
pub fn load_cfg(path: &Path) -> Result<CfgContent> {
    let bytes = std::fs::read(path)?;
    CfgContent::detect(&bytes).map_err(|e| match e {
        IoError::Parse { line, msg, .. } => IoError::Parse {
            path: Some(path.to_path_buf()),
            line,
            msg,
        },
        e => e,
    })
}

/// Saves a `.cfg` file (feature bag text or raw UserSet bytes).
pub fn save_cfg(path: &Path, content: &CfgContent) -> Result<()> {
    std::fs::write(path, content.to_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# {05D8C294-F295-4dfb-9D01-096BD04049F4}\n\
        # GenApi persistence file (version 3.5.0)\n\
        # Device = Vendor -- Model -- 12345\n\
        CameraMode\tImage\n\
        DeviceUserID\tmy camera 1\n\
        AoiHeight\t1088\n\
        Empty\t\n";

    #[test]
    fn parse_sample() {
        let bag = FeatureBag::parse(SAMPLE).unwrap();
        assert_eq!(bag.kind, BagKind::FeatureBag);
        assert_eq!(bag.comments.len(), 2);
        assert_eq!(bag.comments[1], "Device = Vendor -- Model -- 12345");
        assert_eq!(
            bag.features,
            [
                ("CameraMode".into(), "Image".into()),
                ("DeviceUserID".into(), "my camera 1".into()),
                ("AoiHeight".into(), "1088".into()),
                ("Empty".into(), String::new()),
            ]
        );
        assert_eq!(bag.get("AoiHeight"), Some("1088"));
    }

    #[test]
    fn roundtrip_exact() {
        let bag = FeatureBag::parse(SAMPLE).unwrap();
        assert_eq!(bag.to_text(), SAMPLE);
    }

    #[test]
    fn crlf_and_blank_lines() {
        let text = SAMPLE.replace('\n', "\r\n") + "\r\n";
        let bag = FeatureBag::parse(&text).unwrap();
        assert_eq!(bag.features.len(), 4);
        assert_eq!(bag.features[0].1, "Image");
    }

    #[test]
    fn new_bag_golden() {
        let mut bag = FeatureBag::new();
        bag.push("FIR", "1");
        assert_eq!(
            bag.to_text(),
            "# {05D8C294-F295-4dfb-9D01-096BD04049F4}\n\
             # GenApi persistence file (version 3.5.0)\n\
             FIR\t1\n"
        );
    }

    #[test]
    fn bagger_detected() {
        let text = format!("# {GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER}\nWidth\t640\n");
        let bag = FeatureBag::parse(&text).unwrap();
        assert_eq!(bag.kind, BagKind::FeatureBagger);
        assert_eq!(
            bag.to_text().lines().next().unwrap(),
            format!("# {GENAPI_PERSISTENCE_MAGIC_FEATUREBAGGER}")
        );
    }

    #[test]
    fn errors() {
        assert!(matches!(
            FeatureBag::parse("Width\t640\n"),
            Err(IoError::Parse { line: 1, .. })
        ));
        let bad = format!("# {GENAPI_PERSISTENCE_MAGIC}\nWidth\t640\nnotab\n");
        assert!(matches!(
            FeatureBag::parse(&bad),
            Err(IoError::Parse { line: 3, .. })
        ));
    }

    #[test]
    fn detect_content() {
        assert!(is_feature_bag(SAMPLE.as_bytes()));
        assert!(matches!(
            CfgContent::detect(SAMPLE.as_bytes()).unwrap(),
            CfgContent::FeatureBag(_)
        ));
        let json = br#"{ "UserSet": { "CameraMode": "Image" } }"#;
        assert!(!is_feature_bag(json));
        assert_eq!(
            CfgContent::detect(json).unwrap(),
            CfgContent::UserSetJson(json.to_vec())
        );
        assert_eq!(
            CfgContent::detect(b"garbage").unwrap(),
            CfgContent::Other(b"garbage".to_vec())
        );
    }

    #[test]
    fn file_roundtrip() {
        let p = std::env::temp_dir().join(format!("rx-io-cfg-{}.cfg", std::process::id()));
        let c = CfgContent::FeatureBag(FeatureBag::parse(SAMPLE).unwrap());
        save_cfg(&p, &c).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), SAMPLE);
        assert_eq!(load_cfg(&p).unwrap(), c);
        std::fs::remove_file(&p).unwrap();
    }
}

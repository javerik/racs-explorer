//! Save / load the camera configuration as a `.cfg` file. The file format lives in `rx_io::cfg`.
//!
//! - **Save:** the raw `UserSetCurrent` file when FileAccess can download it; else a GenApi
//!   feature bag: [`PRIORITY_FEATURES`] (when RW) first, then every streamable RW value feature
//!   in category order (GenApi `StoreToBag`), selected features once per selector value with the
//!   selector restored afterwards. Values use GenApi `ToString` formatting ([`persist_string`]).
//! - **Load:** a non-bag file is uploaded as `UserSetCurrent` when the camera has that file;
//!   a bag is applied twice between `DeviceRegistersStreamingStart` / `End`, then verified
//!   (re-read; NA/NI nodes and differing values become log lines).
//!
//! A failed or empty UserSetCurrent download falls back to the bag, so a `.cfg` is never empty, and
//! a feature bag is never uploaded as UserSetCurrent. Only errors of the second apply pass are
//! reported (the first pass exists to satisfy firmware dependencies and is expected to fail on some
//! features).

use std::path::Path;

use rx_io::cfg::{self, CfgContent, FeatureBag, PRIORITY_FEATURES};

use crate::camera_io::{Access, CameraIo};
use crate::feature_model::{parse_int_input, Value, ValueKind};
use crate::file_access::{self, USER_SET_CURRENT};
use crate::genicam_meta::GenicamMeta;

/// Selector values iterated per selected feature at most (guards absurd integer ranges).
const MAX_SELECTOR_VALUES: i64 = 256;

/// What a configuration file was / is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSource {
    /// Raw `UserSetCurrent` file via FileAccess.
    UserSetCurrent,
    /// GenApi feature bag.
    FeatureBag,
}

/// Result of a save or load.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigReport {
    pub source: ConfigSource,
    /// Log lines: errors / warnings of apply and verification, fallbacks taken.
    pub log: Vec<String>,
    /// Load only: verification found no NA/NI node and no differing value.
    pub verified: bool,
}

// ---------------------------------------------------------------------------------------------
// Value formatting (GenApi `ToString` / `FromString`)

/// C `printf("%g")` with `precision` significant digits (GenApi floats use the default
/// ostream precision 6: `9.52381`, `1e+06`).
pub fn format_c_g(f: f64, precision: usize) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.into();
    }
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.into();
    }
    let p = precision.max(1);
    let sci = format!("{:.*e}", p - 1, f);
    let (mant, exp) = sci.split_once('e').expect("exponent format");
    let exp: i32 = exp.parse().expect("exponent");
    let trim = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s.to_owned()
        }
    };
    if exp < -4 || exp >= p as i32 {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mant), exp.abs())
    } else {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        trim(&format!("{f:.decimals$}"))
    }
}

/// A value as GenApi persists it: integers in their representation (hex `0x…`, dotted IPv4,
/// `XX:XX:…` MAC, else decimal), floats `%g`, booleans `1`/`0`, enums by symbol.
/// `None` for values that are not persisted (commands, registers, unreadable).
pub fn persist_string(meta: &GenicamMeta, name: &str, v: &Value) -> Option<String> {
    let repr = meta.get(name).and_then(|n| n.representation.as_deref());
    Some(match v {
        Value::Int(i) => match repr {
            Some("HexNumber") => format!("0x{i:x}"),
            Some("IPV4Address") | Some("MACAddress") => {
                crate::feature_model::format_value(meta, name, v)
            }
            _ => i.to_string(),
        },
        Value::Float(f) => format_c_g(*f, 6),
        Value::Bool(b) => if *b { "1" } else { "0" }.into(),
        Value::Enum(s) => s.clone(),
        // A newline or TAB would break the line format.
        Value::Str(s) => s.replace(['\n', '\r', '\t'], " "),
        Value::Command | Value::None => return None,
    })
}

/// Parse a persisted value for a feature of `kind`.
pub fn parse_persisted(
    meta: &GenicamMeta,
    name: &str,
    kind: ValueKind,
    text: &str,
) -> Result<Value, String> {
    let bad = || format!("{name}: cannot parse '{text}'");
    let t = text.trim();
    match kind {
        ValueKind::Int => {
            let repr = meta.get(name).and_then(|n| n.representation.as_deref());
            parse_int_input(repr, t)
                .or_else(|| parse_int_input(None, t))
                .map(Value::Int)
                .ok_or_else(bad)
        }
        ValueKind::Float => t.parse().map(Value::Float).map_err(|_| bad()),
        ValueKind::Bool => match t.to_ascii_lowercase().as_str() {
            "1" | "true" => Ok(Value::Bool(true)),
            "0" | "false" => Ok(Value::Bool(false)),
            _ => Err(bad()),
        },
        ValueKind::Enum => Ok(Value::Enum(t.to_owned())),
        ValueKind::Str => Ok(Value::Str(text.to_owned())),
        _ => Err(format!("{name}: not a value feature")),
    }
}

fn is_value_kind(k: ValueKind) -> bool {
    matches!(
        k,
        ValueKind::Int | ValueKind::Float | ValueKind::Bool | ValueKind::Enum | ValueKind::Str
    )
}

// ---------------------------------------------------------------------------------------------
// Save

/// [`save_content`] and write the file.
pub fn save_file(
    io: &mut impl CameraIo,
    path: &Path,
    device_comment: Option<&str>,
) -> Result<ConfigReport, String> {
    let (content, report) = save_content(io, device_comment);
    cfg::save_cfg(path, &content).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(report)
}

/// What Save writes: the UserSetCurrent download when possible, else a feature bag.
/// `device_comment` becomes a `# Device = …` header line of a bag.
pub fn save_content(
    io: &mut impl CameraIo,
    device_comment: Option<&str>,
) -> (CfgContent, ConfigReport) {
    let mut log = Vec::new();
    if file_access::has_entry(io, USER_SET_CURRENT) {
        match file_access::download(io, USER_SET_CURRENT) {
            Ok(bytes) if !bytes.is_empty() => {
                let content = match CfgContent::detect(&bytes) {
                    Ok(CfgContent::UserSetJson(b)) => CfgContent::UserSetJson(b),
                    _ => CfgContent::Other(bytes),
                };
                return (
                    content,
                    ConfigReport {
                        source: ConfigSource::UserSetCurrent,
                        log,
                        verified: true,
                    },
                );
            }
            Ok(_) => log.push("UserSetCurrent is empty; saving a feature bag instead".into()),
            Err(e) => log.push(format!(
                "UserSetCurrent download failed ({e}); saving a feature bag instead"
            )),
        }
    }
    let mut bag = build_feature_bag(io, &mut log);
    if let Some(d) = device_comment.filter(|d| !d.is_empty()) {
        bag.comments.push(format!("Device = {d}"));
    }
    (
        CfgContent::FeatureBag(bag),
        ConfigReport {
            source: ConfigSource::FeatureBag,
            log,
            verified: true,
        },
    )
}

fn persistable(io: &mut impl CameraIo, name: &str) -> bool {
    io.meta().get(name).is_some_and(|n| n.streamable)
        && is_value_kind(io.kind(name))
        && io.access(name) == Access::RW
}

fn read_persisted(io: &mut impl CameraIo, name: &str) -> Result<String, String> {
    let kind = io.kind(name);
    let v = io.read(name, kind)?;
    persist_string(io.meta(), name, &v).ok_or_else(|| format!("{name}: not persistable"))
}

/// Values a selector can take: available enum entries, or the integer range (capped).
fn selector_values(io: &mut impl CameraIo, sel: &str) -> Vec<Value> {
    let info = io.info(sel);
    match io.kind(sel) {
        ValueKind::Enum => info
            .and_then(|i| i.entries)
            .map(|e| {
                e.into_iter()
                    .filter(|e| e.available)
                    .map(|e| Value::Enum(e.name))
                    .collect()
            })
            .unwrap_or_default(),
        ValueKind::Int => {
            let Some(i) = info else { return Vec::new() };
            let (Some(min), Some(max)) = (i.min, i.max) else {
                return Vec::new();
            };
            let inc = i.inc.map(|v| v.as_i64()).filter(|&v| v > 0).unwrap_or(1);
            let (min, max) = (min.as_i64(), max.as_i64());
            (0..MAX_SELECTOR_VALUES)
                .map(|k| min + k * inc)
                .take_while(|&v| v <= max)
                .map(Value::Int)
                .collect()
        }
        _ => Vec::new(),
    }
}

/// GenApi `StoreToBag` equivalent (see module docs). Read errors become log lines.
pub fn build_feature_bag(io: &mut impl CameraIo, log: &mut Vec<String>) -> FeatureBag {
    let mut bag = FeatureBag::new();
    for name in PRIORITY_FEATURES {
        if io.access(name) == Access::RW && is_value_kind(io.kind(name)) {
            match read_persisted(io, name) {
                Ok(v) => bag.push(name, v),
                Err(e) => log.push(e),
            }
        }
    }

    let mut order = io.meta().features_under("Root");
    let mut rest: Vec<String> = io
        .meta()
        .names()
        .filter(|n| io.meta().get(n).is_some_and(|m| m.streamable))
        .filter(|n| !order.iter().any(|o| o == n))
        .map(str::to_owned)
        .collect();
    rest.sort();
    order.extend(rest);

    for name in order {
        if !persistable(io, &name) {
            continue;
        }
        let selector = io
            .meta()
            .selectors_of(&name)
            .iter()
            .find(|s| s.as_str() != name)
            .cloned();
        let selector = selector.filter(|s| io.access(s) == Access::RW);
        let Some(sel) = selector else {
            match read_persisted(io, &name) {
                Ok(v) => bag.push(name, v),
                Err(e) => log.push(e),
            }
            continue;
        };
        // Once per selector value, then restore the selector.
        let original = match io.read(&sel, io.kind(&sel)) {
            Ok(v) => v,
            Err(e) => {
                log.push(format!("{sel}: {e}"));
                continue;
            }
        };
        for v in selector_values(io, &sel) {
            if io.write(&sel, &v).is_err() {
                continue;
            }
            let Some(sv) = persist_string(io.meta(), &sel, &v) else {
                continue;
            };
            if io.access(&name) != Access::RW {
                continue;
            }
            match read_persisted(io, &name) {
                Ok(value) => {
                    bag.push(sel.clone(), sv);
                    bag.push(name.clone(), value);
                }
                Err(e) => log.push(e),
            }
        }
        if let Err(e) = io.write(&sel, &original) {
            log.push(format!("restoring {sel}: {e}"));
        }
        if let Some(ov) = persist_string(io.meta(), &sel, &original) {
            bag.push(sel, ov);
        }
    }
    bag
}

// ---------------------------------------------------------------------------------------------
// Load

/// Read the file and [`load_content`].
pub fn load_file(io: &mut impl CameraIo, path: &Path) -> Result<ConfigReport, String> {
    let content = cfg::load_cfg(path).map_err(|e| e.to_string())?;
    load_content(io, &content)
}

/// Apply a configuration (see module docs). `Err` only when nothing could be applied.
pub fn load_content(io: &mut impl CameraIo, content: &CfgContent) -> Result<ConfigReport, String> {
    match content {
        CfgContent::FeatureBag(bag) => Ok(load_bag(io, bag)),
        other => {
            if !file_access::has_entry(io, USER_SET_CURRENT) {
                return Err(
                    "not a GenApi feature bag, and the camera has no UserSetCurrent file to \
                     upload it to"
                        .into(),
                );
            }
            file_access::upload(io, USER_SET_CURRENT, &other.to_bytes())?;
            io.invalidate();
            Ok(ConfigReport {
                source: ConfigSource::UserSetCurrent,
                log: Vec::new(),
                verified: true,
            })
        }
    }
}

fn execute_if_present(io: &mut impl CameraIo, name: &str) {
    if io.access(name).writable() {
        if let Err(e) = io.execute(name) {
            log::debug!("{name}: {e}");
        }
    }
}

/// DeviceRegistersStreamingStart, apply twice, DeviceRegistersStreamingEnd, verify.
pub fn load_bag(io: &mut impl CameraIo, bag: &FeatureBag) -> ConfigReport {
    let mut log = Vec::new();
    execute_if_present(io, "DeviceRegistersStreamingStart");
    apply_bag(io, bag, None);
    apply_bag(io, bag, Some(&mut log));
    execute_if_present(io, "DeviceRegistersStreamingEnd");
    io.invalidate();
    let verified = verify_bag(io, bag, &mut log);
    ConfigReport {
        source: ConfigSource::FeatureBag,
        log,
        verified,
    }
}

/// Write every bag entry in file order (GenApi `LoadFromBag`); errors go to `log` when given.
pub fn apply_bag(io: &mut impl CameraIo, bag: &FeatureBag, mut log: Option<&mut Vec<String>>) {
    let mut report = |msg: String| {
        if let Some(l) = log.as_deref_mut() {
            l.push(msg);
        }
    };
    for (name, text) in &bag.features {
        if io.meta().get(name).is_none() {
            report(format!("{name}: unknown feature, skipped"));
            continue;
        }
        let kind = io.kind(name);
        if !is_value_kind(kind) {
            report(format!("{name}: not a value feature, skipped"));
            continue;
        }
        let r = parse_persisted(io.meta(), name, kind, text).and_then(|v| io.write(name, &v));
        if let Err(e) = r {
            report(format!("{name} = {text}: {e}"));
        }
    }
}

/// Compares the camera with the bag: selectors are re-written as they come (so selected
/// values are compared under the right selector), NA/NI nodes are errors, differing values
/// warnings. Unknown nodes are skipped. Returns true when nothing was reported.
pub fn verify_bag(io: &mut impl CameraIo, bag: &FeatureBag, log: &mut Vec<String>) -> bool {
    let mut ok = true;
    for (name, text) in &bag.features {
        let Some(node) = io.meta().get(name) else {
            continue;
        };
        let is_selector = !node.selected.is_empty();
        let kind = io.kind(name);
        if !is_value_kind(kind) {
            continue;
        }
        let file_value = parse_persisted(io.meta(), name, kind, text);
        if is_selector {
            if let Ok(v) = &file_value {
                if io.write(name, v).is_err() {
                    ok = false;
                }
            }
        }
        match io.access(name) {
            Access::NA => {
                log.push(format!(
                    "ERROR while Loading Configuration - Node {name} is NOT AVAILABLE!"
                ));
                ok = false;
                continue;
            }
            Access::NI => {
                log.push(format!(
                    "ERROR while Loading Configuration - Node {name} is NOT IMPLEMENTED!"
                ));
                ok = false;
                continue;
            }
            Access::WO => continue,
            Access::RO | Access::RW => {}
        }
        // Compare in canonical form so `0x10` and `16`, or `1.50` and `1.5`, are equal.
        let expected = file_value
            .ok()
            .and_then(|v| persist_string(io.meta(), name, &v))
            .unwrap_or_else(|| text.clone());
        match read_persisted(io, name) {
            Ok(actual) if actual == expected => {}
            Ok(actual) => {
                log.push(format!(
                    "Warning after Loading Configuration - Value doesn't match the device \
                     value: {name} <> {text} (device: {actual})"
                ));
                ok = false;
            }
            Err(e) => {
                log.push(format!("Warning after Loading Configuration - {name}: {e}"));
                ok = false;
            }
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera_io::mock::MockCam;

    #[test]
    fn c_g_formatting() {
        assert_eq!(format_c_g(9.523809, 6), "9.52381");
        assert_eq!(format_c_g(49.20634, 6), "49.2063");
        assert_eq!(format_c_g(99.9, 6), "99.9");
        assert_eq!(format_c_g(100.0, 6), "100");
        assert_eq!(format_c_g(1e6, 6), "1e+06");
        assert_eq!(format_c_g(999_999.6, 6), "1e+06");
        assert_eq!(format_c_g(123_456.0, 6), "123456");
        assert_eq!(format_c_g(0.0001, 6), "0.0001");
        assert_eq!(format_c_g(0.0000123, 6), "1.23e-05");
        assert_eq!(format_c_g(-2.5, 6), "-2.5");
        assert_eq!(format_c_g(0.0, 6), "0");
    }

    #[test]
    fn persist_and_parse() {
        let xml = r#"<RegisterDescription>
            <Integer Name="H"><Representation>HexNumber</Representation></Integer>
            <Integer Name="Ip"><Representation>IPV4Address</Representation></Integer>
            <Integer Name="I"/></RegisterDescription>"#;
        let m = GenicamMeta::parse(xml).unwrap();
        assert_eq!(persist_string(&m, "H", &Value::Int(255)).unwrap(), "0xff");
        assert_eq!(
            persist_string(&m, "Ip", &Value::Int(0xC0A80001)).unwrap(),
            "192.168.0.1"
        );
        assert_eq!(persist_string(&m, "I", &Value::Bool(true)).unwrap(), "1");
        assert_eq!(persist_string(&m, "I", &Value::Command), None);
        assert_eq!(
            parse_persisted(&m, "H", ValueKind::Int, "0xFF").unwrap(),
            Value::Int(255)
        );
        assert_eq!(
            parse_persisted(&m, "H", ValueKind::Int, "255").unwrap(),
            Value::Int(255)
        );
        assert_eq!(
            parse_persisted(&m, "Ip", ValueKind::Int, "192.168.0.1").unwrap(),
            Value::Int(0xC0A80001)
        );
        assert_eq!(
            parse_persisted(&m, "I", ValueKind::Bool, "0").unwrap(),
            Value::Bool(false)
        );
        assert!(parse_persisted(&m, "I", ValueKind::Bool, "maybe").is_err());
    }

    #[test]
    fn save_prefers_user_set_current() {
        let mut cam = MockCam::new();
        let json = br#"{"UserSet":{"CameraMode":"Image"}}"#.to_vec();
        cam.files.insert(USER_SET_CURRENT.into(), json.clone());
        let (content, report) = save_content(&mut cam, None);
        assert_eq!(report.source, ConfigSource::UserSetCurrent);
        assert_eq!(content, CfgContent::UserSetJson(json));
        assert!(cam.open.is_none());
    }

    #[test]
    fn save_falls_back_to_bag() {
        // UserSetCurrent entry exists but the file is missing → Open fails → feature bag.
        let mut cam = MockCam::new();
        let (content, report) = save_content(&mut cam, Some("Vendor -- Model -- 123"));
        assert_eq!(report.source, ConfigSource::FeatureBag);
        assert_eq!(report.log.len(), 1, "{:?}", report.log);
        let CfgContent::FeatureBag(bag) = content else {
            panic!("bag expected")
        };
        assert!(bag
            .comments
            .contains(&"Device = Vendor -- Model -- 123".to_owned()));
        let f: Vec<(&str, &str)> = bag
            .features
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            f,
            [
                ("CameraMode", "Image"), // priority
                ("CameraMode", "Image"),
                ("Gain", "3"),
                ("Exposure", "99.9"),
                ("ReverseX", "0"),
                ("AoiSelector", "1"),
                // AoiHeight once per selector value, then the selector restored
                ("AoiSelector", "1"),
                ("AoiHeight", "50"),
                ("AoiSelector", "2"),
                ("AoiHeight", "60"),
                ("AoiSelector", "1"),
                ("DeviceUserID", "cam one"),
                // Locked (RO now), Temperature (RO), FileAccess nodes (not streamable): left out
            ]
        );
        assert_eq!(
            cam.values["AoiSelector"],
            Value::Int(1),
            "selector restored"
        );

        // No FileAccess at all → bag without a log line.
        let mut plain = MockCam::without_file_access();
        let (c, r) = save_content(&mut plain, None);
        assert!(matches!(c, CfgContent::FeatureBag(_)));
        assert!(r.log.is_empty());
    }

    #[test]
    fn bag_roundtrip_load_twice_and_verify() {
        let mut cam = MockCam::new();
        cam.values.insert("Gain".into(), Value::Int(42));
        cam.values.insert("Exposure".into(), Value::Float(9.523809));
        cam.values.insert("ReverseX".into(), Value::Bool(true));
        cam.aoi_heights.insert(2, 77);
        let (content, _) = save_content(&mut cam, None);
        let text = String::from_utf8(content.to_bytes()).unwrap();
        let bag = FeatureBag::parse(&text).unwrap();

        let mut other = MockCam::new();
        let report = load_content(&mut other, &CfgContent::FeatureBag(bag)).unwrap();
        assert_eq!(report.source, ConfigSource::FeatureBag);
        assert!(report.verified, "{:?}", report.log);
        assert!(report.log.is_empty(), "{:?}", report.log);
        assert_eq!(other.values["Gain"], Value::Int(42));
        assert_eq!(other.values["ReverseX"], Value::Bool(true));
        assert_eq!(other.aoi_heights[&2], 77);
        assert_eq!(other.values["AoiSelector"], Value::Int(1));

        let gains = other.writes.iter().filter(|(n, _)| n == "Gain").count();
        assert_eq!(gains, 2, "applied twice");
        let names: Vec<&str> = other.writes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.first(), Some(&"DeviceRegistersStreamingStart"));
        let end = names
            .iter()
            .position(|n| *n == "DeviceRegistersStreamingEnd")
            .unwrap();
        assert!(
            names[end + 1..].iter().all(|n| *n == "AoiSelector"),
            "only selectors written during verification: {:?}",
            &names[end + 1..]
        );
    }

    #[test]
    fn verify_reports_na_ni_and_mismatch() {
        let mut bag = FeatureBag::new();
        bag.push("Gain", "1000");
        bag.push("ReverseX", "1");
        bag.push("Nope", "1");
        bag.push("Exposure", "1.50");
        let mut cam = MockCam::new();
        cam.clamp.insert("Gain".into(), Value::Int(100));
        cam.unavailable.insert("ReverseX".into());
        let report = load_bag(&mut cam, &bag);
        assert!(!report.verified);
        let log = report.log.join("\n");
        assert!(log.contains("Nope: unknown feature"), "{log}");
        assert!(log.contains("ReverseX = 1"), "apply error reported: {log}");
        assert!(log.contains("Node ReverseX is NOT AVAILABLE!"), "{log}");
        assert!(log.contains("Gain <> 1000 (device: 100)"), "{log}");
        assert!(!log.contains("Exposure"), "1.50 == 1.5: {log}");
        assert_eq!(
            log.matches("Nope: unknown").count(),
            1,
            "first pass errors not reported"
        );
    }

    #[test]
    fn load_non_bag_uploads_user_set_current() {
        let mut cam = MockCam::new();
        let json = br#"{"a":1}"#.to_vec();
        let r = load_content(&mut cam, &CfgContent::UserSetJson(json.clone())).unwrap();
        assert_eq!(r.source, ConfigSource::UserSetCurrent);
        assert_eq!(cam.files[USER_SET_CURRENT], json);

        let mut plain = MockCam::without_file_access();
        assert!(load_content(&mut plain, &CfgContent::Other(b"x".to_vec())).is_err());
        assert!(plain.writes.is_empty());
    }

    #[test]
    fn bag_is_applied_even_with_user_set_current() {
        let mut cam = MockCam::new();
        let mut bag = FeatureBag::new();
        bag.push("Gain", "9");
        let r = load_content(&mut cam, &CfgContent::FeatureBag(bag)).unwrap();
        assert_eq!(r.source, ConfigSource::FeatureBag);
        assert!(cam.ops.is_empty(), "no file access for a bag");
        assert_eq!(cam.values["Gain"], Value::Int(9));
    }

    #[test]
    fn file_roundtrip() {
        let p = std::env::temp_dir().join(format!("rx-camera-cfg-{}.cfg", std::process::id()));
        let mut cam = MockCam::without_file_access();
        cam.values.insert("Gain".into(), Value::Int(17));
        let r = save_file(&mut cam, &p, Some("dev")).unwrap();
        assert_eq!(r.source, ConfigSource::FeatureBag);
        assert!(cfg::is_feature_bag(&std::fs::read(&p).unwrap()));
        let mut other = MockCam::without_file_access();
        let r = load_file(&mut other, &p).unwrap();
        assert!(r.verified, "{:?}", r.log);
        assert_eq!(other.values["Gain"], Value::Int(17));
        std::fs::remove_file(&p).unwrap();
    }
}

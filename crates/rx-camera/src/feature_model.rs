//! Feature values and the feature-tree structure shown in the Features window (F-201..F-206).

use std::collections::HashSet;

use aravis_port::genicam::FeatureInfo;

use crate::genicam_meta::{GenicamMeta, Visibility};

/// What kind of value a feature carries, decided from the XML element (IntConverter vs Converter
/// matters, aravis-port reports both as "Converter").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Int,
    Float,
    Bool,
    Enum,
    Str,
    Command,
    /// Raw register / struct: content not shown ("-").
    Register,
    Category,
    Other,
}

impl ValueKind {
    pub fn of(xml_kind: &str) -> Self {
        match xml_kind {
            "Integer" | "IntReg" | "MaskedIntReg" | "IntConverter" | "IntSwissKnife"
            | "StructEntry" => Self::Int,
            "Float" | "FloatReg" | "Converter" | "SwissKnife" => Self::Float,
            "Boolean" => Self::Bool,
            "Enumeration" => Self::Enum,
            "String" | "StringReg" => Self::Str,
            "Command" => Self::Command,
            "Register" | "StructReg" => Self::Register,
            "Category" => Self::Category,
            _ => Self::Other,
        }
    }
}

/// A feature value as read from (or to be written to) the device.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    /// Symbolic entry name.
    Enum(String),
    Str(String),
    /// Commands have no value; writing this executes.
    Command,
    /// Not readable (write-only, register, unavailable, or read failed).
    None,
}

/// Value plus the dynamic state the tree shows next to it.
#[derive(Debug, Clone)]
pub struct FeatureState {
    pub value: Value,
    pub info: Option<FeatureInfo>,
    /// Read error, if any (shown in the info pane).
    pub error: Option<String>,
}

impl FeatureState {
    pub fn available(&self) -> bool {
        self.info.as_ref().is_none_or(|i| i.available)
    }

    pub fn locked(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.locked)
    }
}

/// Format a value for display: `%g`-like floats with unit, hex/IPv4/MAC
/// integer representations, enum display names.
pub fn format_value(meta: &GenicamMeta, name: &str, v: &Value) -> String {
    let node = meta.get(name);
    let repr = node.and_then(|n| n.representation.as_deref());
    let unit = node.and_then(|n| n.unit.as_deref());
    match v {
        Value::Int(i) => match repr {
            Some("HexNumber") => format!("0x{i:X}"),
            Some("IPV4Address") => {
                let u = *i as u32;
                format!(
                    "{}.{}.{}.{}",
                    u >> 24,
                    (u >> 16) & 0xff,
                    (u >> 8) & 0xff,
                    u & 0xff
                )
            }
            Some("MACAddress") => {
                let b = (*i as u64).to_be_bytes();
                format!(
                    "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                    b[2], b[3], b[4], b[5], b[6], b[7]
                )
            }
            _ => with_unit(i.to_string(), unit),
        },
        Value::Float(f) => with_unit(format_g6(*f), unit),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Enum(sym) => node
            .and_then(|n| n.entries.iter().find(|e| &e.name == sym))
            .map(|e| e.display().to_string())
            .unwrap_or_else(|| sym.clone()),
        Value::Str(s) => s.clone(),
        Value::Command => "Execute!".to_string(),
        Value::None => "-".to_string(),
    }
}

/// Parse user input for an IPv4 / MAC / hex / decimal integer feature.
pub fn parse_int_input(repr: Option<&str>, text: &str) -> Option<i64> {
    let t = text.trim();
    match repr {
        Some("IPV4Address") => t
            .parse::<std::net::Ipv4Addr>()
            .ok()
            .map(|ip| u32::from(ip) as i64),
        Some("MACAddress") => {
            let hex: String = t.chars().filter(|c| c.is_ascii_hexdigit()).collect();
            (hex.len() == 12)
                .then(|| i64::from_str_radix(&hex, 16).ok())
                .flatten()
        }
        _ => match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            Some(h) => i64::from_str_radix(h, 16).ok(),
            None => t.parse().ok(),
        },
    }
}

fn with_unit(s: String, unit: Option<&str>) -> String {
    match unit {
        Some(u) if !u.is_empty() => format!("{s} {u}"),
        _ => s,
    }
}

/// C `%g` with 6 significant digits.
pub fn format_g6(f: f64) -> String {
    if f == 0.0 || !f.is_finite() {
        return format!("{f}");
    }
    let exp = f.abs().log10().floor() as i32;
    if !(-5..6).contains(&exp) {
        let s = format!("{f:.5e}");
        // trim mantissa zeros: 1.50000e3 -> 1.5e3
        if let Some((m, e)) = s.split_once('e') {
            let m = m.trim_end_matches('0').trim_end_matches('.');
            return format!("{m}e{e}");
        }
        return s;
    }
    let decimals = (5 - exp).max(0) as usize;
    let s = format!("{f:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// One row of the feature tree.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeNode {
    pub name: String,
    pub is_category: bool,
    pub children: Vec<TreeNode>,
}

/// Build the tree from `Root` for a visibility level: skips invisible / too-advanced nodes and
/// nodes for which `implemented` is false; nests features under a selector of the same category
/// that selects them; drops empty categories.
pub fn build_tree(
    meta: &GenicamMeta,
    level: Visibility,
    implemented: &dyn Fn(&str) -> bool,
) -> Vec<TreeNode> {
    let mut seen = HashSet::new();
    meta.get("Root")
        .map(|root| build_children(meta, &root.features, level, implemented, &mut seen))
        .unwrap_or_default()
}

fn build_children(
    meta: &GenicamMeta,
    names: &[String],
    level: Visibility,
    implemented: &dyn Fn(&str) -> bool,
    seen: &mut HashSet<String>,
) -> Vec<TreeNode> {
    let visible: Vec<&String> = names
        .iter()
        .filter(|n| {
            meta.get(n).is_some_and(|m| m.visibility.visible_at(level))
                && (meta.get(n).is_some_and(|m| m.kind == "Category") || implemented(n))
        })
        .collect();
    let in_list: HashSet<&str> = visible.iter().map(|s| s.as_str()).collect();
    // Feature -> the selector in this list that adopts it.
    let parent_of = |name: &str| -> Option<String> {
        meta.selectors_of(name)
            .iter()
            .find(|s| s.as_str() != name && in_list.contains(s.as_str()))
            .cloned()
    };

    let mut out = Vec::new();
    for name in &visible {
        if parent_of(name).is_some() {
            continue;
        }
        let m = meta.get(name).expect("filtered above");
        if m.kind == "Category" {
            // `seen` holds the categories on the current path: guards against cycles while still
            // letting a feature appear in several categories, as GenICam allows.
            if !seen.insert((*name).clone()) {
                continue;
            }
            let children = build_children(meta, &m.features, level, implemented, seen);
            seen.remove(*name);
            if !children.is_empty() {
                out.push(TreeNode {
                    name: (*name).clone(),
                    is_category: true,
                    children,
                });
            }
        } else {
            let mut chain = vec![(*name).clone()];
            out.push(TreeNode {
                name: (*name).clone(),
                is_category: false,
                children: selected_nodes(name, &visible, &parent_of, &mut chain),
            });
        }
    }
    out
}

/// The features `selector` adopts, each with its own selected features: selectors can be
/// chained (C6: `RegionSelector` > `ComponentSelector` > `PixelFormat`). `chain` guards cycles.
fn selected_nodes(
    selector: &str,
    visible: &[&String],
    parent_of: &dyn Fn(&str) -> Option<String>,
    chain: &mut Vec<String>,
) -> Vec<TreeNode> {
    let mut out = Vec::new();
    for c in visible {
        if chain.iter().any(|x| x == *c) || parent_of(c).is_none_or(|p| p != selector) {
            continue;
        }
        chain.push((*c).clone());
        let children = selected_nodes(c, visible, parent_of, chain);
        chain.pop();
        out.push(TreeNode {
            name: (*c).clone(),
            is_category: false,
            children,
        });
    }
    out
}

/// Task group of a top-level category in the Features window (SFNC and vendor-specific names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryGroup {
    Imaging,
    Signals,
    Device,
    Other,
}

impl CategoryGroup {
    pub const ALL: [Self; 4] = [Self::Imaging, Self::Signals, Self::Device, Self::Other];

    pub fn of(category: &str) -> Self {
        match category {
            "AcquisitionControl"
            | "ImageFormatControl"
            | "SensorControl"
            | "Scan3dControl"
            | "RegionControl"
            | "LightControl"
            | "AnalogControl"
            | "LUTControl"
            | "ColorTransformationControl"
            | "SensorProcessingControl" => Self::Imaging,
            "DigitalIOControl"
            | "SoftwareSignalControl"
            | "EncoderControl"
            | "CounterAndTimerControl"
            | "EventControl"
            | "ActionControl"
            | "SequencerControl"
            | "ChunkDataControl" => Self::Signals,
            "DeviceControl"
            | "UserSetControl"
            | "TransportLayerControl"
            | "FileAccessControl"
            | "FactoryControl"
            | "TestControl"
            | "DebugControl" => Self::Device,
            _ => Self::Other,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Imaging => "Imaging",
            Self::Signals => "Signals",
            Self::Device => "Device",
            Self::Other => "Other",
        }
    }
}

/// `label` without the context already shown around it: "Trigger Mode" below "Trigger" reads
/// "Mode". Only whole leading words are removed and the label never becomes empty.
pub fn short_label<'a>(label: &'a str, context: &[&str]) -> &'a str {
    for c in context {
        let rest = label
            .strip_prefix(c)
            .and_then(|r| r.strip_prefix(' '))
            .map(str::trim);
        if let Some(r) = rest.filter(|r| !c.is_empty() && !r.is_empty()) {
            return r;
        }
    }
    label
}

/// Round `v` to the feature's range and increment; unbounded values are only rounded.
pub fn snap_int(v: f64, min: Option<f64>, max: Option<f64>, inc: Option<f64>) -> i64 {
    let lo = min.unwrap_or(f64::NEG_INFINITY);
    let hi = max.unwrap_or(f64::INFINITY);
    let base = min.unwrap_or(0.0);
    let inc = inc.filter(|i| *i > 0.0).unwrap_or(1.0);
    let v = v.min(hi).max(lo);
    let mut s = base + ((v - base) / inc).round() * inc;
    if s > hi {
        s -= inc;
    }
    s as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<RegisterDescription>
  <Category Name="Root"><pFeature>Cat</pFeature><pFeature>Empty</pFeature></Category>
  <Category Name="Cat"><pFeature>Sel</pFeature><pFeature>A</pFeature><pFeature>B</pFeature><pFeature>G</pFeature><pFeature>NI</pFeature></Category>
  <Category Name="Empty"><pFeature>G</pFeature></Category>
  <Integer Name="Sel"><pSelected>A</pSelected><Value>0</Value></Integer>
  <Integer Name="A"><Representation>HexNumber</Representation><Value>255</Value></Integer>
  <Float Name="B"><Unit>us</Unit><Value>1</Value></Float>
  <Integer Name="G"><Visibility>Guru</Visibility><Value>1</Value></Integer>
  <Integer Name="NI"><Value>1</Value></Integer>
</RegisterDescription>"#;

    #[test]
    fn labels_drop_their_context() {
        assert_eq!(short_label("Trigger Mode", &["Trigger"]), "Mode");
        assert_eq!(short_label("Triggered", &["Trigger"]), "Triggered");
        assert_eq!(short_label("Trigger", &["Trigger"]), "Trigger");
        assert_eq!(
            short_label("Acquisition Frame Rate", &["Trigger", "Acquisition"]),
            "Frame Rate"
        );
    }

    #[test]
    fn int_input_snaps_into_the_range() {
        let w = |v| snap_int(v, Some(64.0), Some(3072.0), Some(32.0));
        assert_eq!((w(100.0), w(1.0), w(9999.0)), (96, 64, 3072));
        assert_eq!(snap_int(10.0, Some(0.0), Some(10.0), Some(4.0)), 8);
        assert_eq!(snap_int(1234567.0, None, None, None), 1234567);
    }

    #[test]
    fn tree_nests_chained_selectors() {
        let xml = r#"<RegisterDescription>
  <Category Name="Root"><pFeature>Cat</pFeature></Category>
  <Category Name="Cat"><pFeature>Region</pFeature><pFeature>Component</pFeature><pFeature>Width</pFeature><pFeature>PixelFormat</pFeature></Category>
  <Integer Name="Region"><pSelected>Width</pSelected><pSelected>Component</pSelected><Value>0</Value></Integer>
  <Integer Name="Component"><pSelected>PixelFormat</pSelected><Value>0</Value></Integer>
  <Integer Name="Width"><Value>1</Value></Integer>
  <Integer Name="PixelFormat"><Value>1</Value></Integer>
</RegisterDescription>"#;
        let m = GenicamMeta::parse(xml).unwrap();
        let t = build_tree(&m, Visibility::Beginner, &|_| true);
        let region = &t[0].children[0];
        assert_eq!(t[0].children.len(), 1);
        assert_eq!(region.name, "Region");
        let names: Vec<_> = region.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Component", "Width"]);
        assert_eq!(region.children[0].children[0].name, "PixelFormat");
    }

    #[test]
    fn tree_nests_selected_and_filters() {
        let m = GenicamMeta::parse(XML).unwrap();
        let t = build_tree(&m, Visibility::Beginner, &|n| n != "NI");
        assert_eq!(t.len(), 1, "empty category dropped");
        let cat = &t[0];
        let names: Vec<_> = cat.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Sel", "B"]);
        assert_eq!(cat.children[0].children[0].name, "A");

        let guru = build_tree(&m, Visibility::Guru, &|_| true);
        assert_eq!(guru.len(), 2);
    }

    #[test]
    fn formatting() {
        let m = GenicamMeta::parse(XML).unwrap();
        assert_eq!(format_value(&m, "A", &Value::Int(255)), "0xFF");
        assert_eq!(format_value(&m, "B", &Value::Float(1500.0)), "1500 us");
        assert_eq!(format_g6(0.000123456789), "0.000123457");
        assert_eq!(format_g6(1234567.0), "1.23457e6");
        assert_eq!(
            parse_int_input(Some("IPV4Address"), "192.168.0.1"),
            Some(0xC0A80001)
        );
        assert_eq!(
            parse_int_input(Some("MACAddress"), "00:11:22:33:44:55"),
            Some(0x001122334455)
        );
        assert_eq!(parse_int_input(None, "0x10"), Some(16));
    }
}

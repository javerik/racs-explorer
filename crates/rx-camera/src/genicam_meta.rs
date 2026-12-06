//! GenICam XML display metadata that aravis-port v0.3.0 does not expose (gap A.2-4):
//! DisplayName, ToolTip, Description, Visibility, ImposedAccessMode, PollingTime, Streamable,
//! Representation, Unit, category children (`pFeature`) in document order, selector links
//! (`pSelected`) and enumeration entries.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

/// GenICam visibility levels, ordered (Beginner < Expert < Guru < Invisible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Visibility {
    #[default]
    Beginner,
    Expert,
    Guru,
    Invisible,
}

impl Visibility {
    fn parse(s: &str) -> Self {
        match s.trim() {
            "Expert" => Self::Expert,
            "Guru" => Self::Guru,
            "Invisible" => Self::Invisible,
            _ => Self::Beginner,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Beginner => "Beginner",
            Self::Expert => "Expert",
            Self::Guru => "Guru",
            Self::Invisible => "Invisible",
        }
    }

    /// Visible when the user's level is `level`.
    pub fn visible_at(self, level: Visibility) -> bool {
        self != Self::Invisible && self <= level
    }
}

/// `NameSpace` attribute: shown as "(Std::Name)" / "(Cust::Name)" in the info pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NameSpace {
    Standard,
    #[default]
    Custom,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnumEntryMeta {
    pub name: String,
    pub display_name: Option<String>,
    pub tooltip: Option<String>,
    pub description: Option<String>,
    pub value: Option<i64>,
    pub visibility: Visibility,
}

impl EnumEntryMeta {
    pub fn display(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

/// Metadata of one named GenICam node.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeMeta {
    pub name: String,
    /// XML element name, e.g. `Integer`, `Category`, `IntReg`.
    pub kind: String,
    pub namespace: NameSpace,
    pub display_name: Option<String>,
    pub tooltip: Option<String>,
    pub description: Option<String>,
    pub visibility: Visibility,
    pub imposed_access_mode: Option<String>,
    pub access_mode: Option<String>,
    pub cachable: Option<String>,
    pub polling_time_ms: Option<u64>,
    pub streamable: bool,
    pub representation: Option<String>,
    pub unit: Option<String>,
    pub max_length: Option<i64>,
    /// `pValue` target (used to follow the chain to a register's AccessMode).
    pub p_value: Option<String>,
    /// `pAlias`: the feature this node stands for (the wizards write through it).
    pub alias: Option<String>,
    /// `pFeature` children of a Category, document order.
    pub features: Vec<String>,
    /// `pSelected`: features this selector selects.
    pub selected: Vec<String>,
    pub entries: Vec<EnumEntryMeta>,
    /// `pIsLocked` condition node.
    pub p_is_locked: Option<String>,
    /// `pIsAvailable` / `pIsImplemented` condition nodes.
    pub p_is_available: Vec<String>,
    /// `pVariable` inputs of a SwissKnife / converter.
    pub variables: Vec<String>,
}

impl NodeMeta {
    pub fn display(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    /// Nodes whose value is a register (shown as "-").
    pub fn is_register_kind(&self) -> bool {
        matches!(self.kind.as_str(), "Register" | "StructReg")
    }

    /// Polled in the feature tree: has a polling time and is not cached.
    pub fn is_polled(&self) -> bool {
        self.polling_time_ms.is_some()
            && self.cachable.as_deref() != Some("WriteThrough")
            && self.cachable.as_deref() != Some("WriteAround")
    }
}

/// All node metadata of one GenICam document.
#[derive(Debug, Clone, Default)]
pub struct GenicamMeta {
    nodes: HashMap<String, NodeMeta>,
    /// Feature name → selectors that select it.
    selected_by: HashMap<String, Vec<String>>,
    /// Node of a feature's `pValue` chain (usually its register) → that feature.
    owner: HashMap<String, String>,
}

const NODE_TAGS: &[&str] = &[
    "Node",
    "Category",
    "Integer",
    "Float",
    "Boolean",
    "Enumeration",
    "Command",
    "String",
    "StringReg",
    "IntReg",
    "MaskedIntReg",
    "FloatReg",
    "Register",
    "Converter",
    "IntConverter",
    "SwissKnife",
    "IntSwissKnife",
    "StructReg",
    "StructEntry",
    "Port",
    "ConfRom",
    "TextDesc",
    "IntKey",
    "AdvFeatureLock",
    "SmartFeature",
];

#[derive(Debug, thiserror::Error)]
#[error("GenICam XML metadata: {0}")]
pub struct MetaError(String);

enum Frame {
    Node(Box<NodeMeta>),
    Entry(EnumEntryMeta),
}

impl GenicamMeta {
    pub fn parse(xml: &str) -> Result<Self, MetaError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut nodes = HashMap::new();
        // Element-name stack, and for each open node/entry frame the stack depth it lives at.
        let mut elements: Vec<String> = Vec::new();
        let mut frames: Vec<(usize, Frame)> = Vec::new();

        loop {
            let ev = reader
                .read_event()
                .map_err(|e| MetaError(format!("at byte {}: {e}", reader.buffer_position())))?;
            match ev {
                Event::Start(e) => {
                    let tag = tag_name(&e);
                    if let Some(frame) = open_frame(&tag, &e) {
                        frames.push((elements.len() + 1, frame));
                    }
                    elements.push(tag);
                }
                Event::Empty(e) => {
                    let tag = tag_name(&e);
                    if let Some(frame) = open_frame(&tag, &e) {
                        close_frame(frame, &mut frames, &mut nodes);
                    }
                }
                Event::Text(t) => {
                    let text = t.unescape().map_err(|e| MetaError(e.to_string()))?;
                    if let (Some(field), Some((depth, frame))) =
                        (elements.last(), frames.last_mut())
                    {
                        if elements.len() == *depth + 1 {
                            set_field(frame, field, text.trim());
                        }
                    }
                }
                Event::End(_) => {
                    if frames.last().is_some_and(|(d, _)| *d == elements.len()) {
                        let (_, frame) = frames.pop().expect("checked");
                        close_frame(frame, &mut frames, &mut nodes);
                    }
                    elements.pop();
                }
                Event::Eof => break,
                _ => {}
            }
        }

        let mut selected_by: HashMap<String, Vec<String>> = HashMap::new();
        for n in nodes.values() {
            for s in &n.selected {
                selected_by
                    .entry(s.clone())
                    .or_default()
                    .push(n.name.clone());
            }
        }
        let mut meta = Self {
            nodes,
            selected_by,
            owner: HashMap::new(),
        };
        for feature in meta.features_under("Root") {
            let mut cur = Some(feature.clone());
            for _ in 0..16 {
                let Some(n) = cur.as_deref().and_then(|c| meta.nodes.get(c)) else {
                    break;
                };
                if n.visibility == Visibility::Invisible {
                    break;
                }
                let (node, next) = (n.name.clone(), n.p_value.clone());
                meta.owner.entry(node).or_insert_with(|| feature.clone());
                cur = next;
            }
        }
        Ok(meta)
    }

    /// Features that decide whether `name` is locked (`pIsLocked`), e.g.
    /// `AcquisitionFrameRateEnable` for `AcquisitionFrameRate`. Streaming (`TLParamsLocked`) and
    /// conditions on hidden registers are left out.
    pub fn locked_by(&self, name: &str) -> Vec<&str> {
        self.get(name)
            .map(|n| self.deciders(name, n.p_is_locked.iter()))
            .unwrap_or_default()
    }

    /// Features that decide whether `name` is available (`pIsAvailable`, `pIsImplemented`).
    pub fn available_by(&self, name: &str) -> Vec<&str> {
        self.get(name)
            .map(|n| self.deciders(name, n.p_is_available.iter()))
            .unwrap_or_default()
    }

    fn deciders<'a>(
        &'a self,
        name: &str,
        conditions: impl DoubleEndedIterator<Item = &'a String>,
    ) -> Vec<&'a str> {
        let mut todo: Vec<&str> = conditions.rev().map(String::as_str).collect();
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<&str> = Vec::new();
        while let Some(n) = todo.pop() {
            if n == "TLParamsLocked" || !seen.insert(n) {
                continue;
            }
            if let Some(f) = self.owner.get(n) {
                if f != name && !out.contains(&f.as_str()) {
                    out.push(f);
                }
            } else if let Some(node) = self.nodes.get(n) {
                todo.extend(node.variables.iter().rev().map(String::as_str));
                todo.extend(node.p_value.as_deref());
            }
        }
        out
    }

    pub fn get(&self, name: &str) -> Option<&NodeMeta> {
        self.nodes.get(name)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.nodes.keys().map(String::as_str)
    }

    /// Effective access as far as the document tells: `"RO"`, `"WO"` or `"RW"`. Follows the
    /// `pValue` chain to the backing register's `AccessMode`; `ImposedAccessMode` and
    /// SwissKnife nodes (always read-only) take precedence.
    pub fn access_mode(&self, name: &str) -> &'static str {
        let mut cur = name;
        for _ in 0..16 {
            let Some(n) = self.nodes.get(cur) else { break };
            if matches!(n.kind.as_str(), "SwissKnife" | "IntSwissKnife") {
                return "RO";
            }
            for mode in [n.imposed_access_mode.as_deref(), n.access_mode.as_deref()]
                .into_iter()
                .flatten()
            {
                match mode {
                    "RO" => return "RO",
                    "WO" => return "WO",
                    _ => {}
                }
            }
            match &n.p_value {
                Some(next) => cur = next,
                None => break,
            }
        }
        "RW"
    }

    /// Selectors whose `pSelected` lists `name`.
    pub fn selectors_of(&self, name: &str) -> &[String] {
        self.selected_by.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    /// All features in the category tree under `root` (depth first), without categories.
    pub fn features_under(&self, root: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        self.walk(root, &mut out, &mut seen);
        out
    }

    fn walk(
        &self,
        name: &str,
        out: &mut Vec<String>,
        seen: &mut std::collections::HashSet<String>,
    ) {
        if !seen.insert(name.to_string()) {
            return;
        }
        match self.nodes.get(name) {
            Some(n) if n.kind == "Category" => {
                for c in &n.features {
                    self.walk(c, out, seen);
                }
            }
            Some(_) => out.push(name.to_string()),
            None => {}
        }
    }
}

fn tag_name(e: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).into_owned()
}

fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    e.try_get_attribute(key)
        .ok()
        .flatten()
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

fn open_frame(tag: &str, e: &BytesStart<'_>) -> Option<Frame> {
    if tag == "EnumEntry" {
        return Some(Frame::Entry(EnumEntryMeta {
            name: attr(e, "Name")?,
            ..Default::default()
        }));
    }
    if !NODE_TAGS.contains(&tag) {
        return None;
    }
    let name = attr(e, "Name")?;
    let namespace = match attr(e, "NameSpace").as_deref() {
        Some("Standard") => NameSpace::Standard,
        _ => NameSpace::Custom,
    };
    Some(Frame::Node(Box::new(NodeMeta {
        name,
        kind: tag.to_string(),
        namespace,
        ..Default::default()
    })))
}

fn close_frame(frame: Frame, frames: &mut [(usize, Frame)], nodes: &mut HashMap<String, NodeMeta>) {
    match frame {
        Frame::Node(n) => {
            nodes.entry(n.name.clone()).or_insert(*n);
        }
        Frame::Entry(entry) => {
            if let Some((_, Frame::Node(parent))) = frames.last_mut() {
                parent.entries.push(entry);
            }
        }
    }
}

fn set_field(frame: &mut Frame, field: &str, text: &str) {
    let owned = || Some(text.to_string());
    match frame {
        Frame::Node(n) => match field {
            "DisplayName" => n.display_name = owned(),
            "ToolTip" => n.tooltip = owned(),
            "Description" => n.description = owned(),
            "Visibility" => n.visibility = Visibility::parse(text),
            "ImposedAccessMode" => n.imposed_access_mode = owned(),
            "AccessMode" => n.access_mode = owned(),
            "Cachable" => n.cachable = owned(),
            "PollingTime" => n.polling_time_ms = text.parse().ok(),
            "Streamable" => n.streamable = text == "Yes",
            "Representation" => n.representation = owned(),
            "Unit" => n.unit = owned(),
            "Length" if n.kind == "StringReg" => n.max_length = parse_int(text),
            "pValue" => n.p_value = owned(),
            "pAlias" => n.alias = owned(),
            "pFeature" => n.features.push(text.to_string()),
            "pSelected" => n.selected.push(text.to_string()),
            "pIsLocked" => n.p_is_locked = owned(),
            "pIsAvailable" | "pIsImplemented" => n.p_is_available.push(text.to_string()),
            "pVariable" => n.variables.push(text.to_string()),
            _ => {}
        },
        Frame::Entry(e) => match field {
            "DisplayName" => e.display_name = owned(),
            "ToolTip" => e.tooltip = owned(),
            "Description" => e.description = owned(),
            "Visibility" => e.visibility = Visibility::parse(text),
            "Value" => e.value = parse_int(text),
            _ => {}
        },
    }
}

fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<RegisterDescription ModelName="X" VendorName="V">
  <Category Name="Root" NameSpace="Standard">
    <pFeature>ImageFormatControl</pFeature>
  </Category>
  <Group Comment="g">
    <Category Name="ImageFormatControl" NameSpace="Standard">
      <DisplayName>Image Format Control</DisplayName>
      <pFeature>AoiSelector</pFeature>
      <pFeature>Width</pFeature>
      <pFeature>PixelFormat</pFeature>
    </Category>
  </Group>
  <Integer Name="AoiSelector">
    <Visibility>Expert</Visibility>
    <pSelected>Width</pSelected>
    <Value>1</Value>
  </Integer>
  <Integer Name="Width" NameSpace="Standard">
    <ToolTip>Image width</ToolTip>
    <Description>Width of the &lt;image&gt;</Description>
    <PollingTime>1000</PollingTime>
    <Representation>Linear</Representation>
    <Unit>px</Unit>
    <pValue>WidthReg</pValue>
  </Integer>
  <IntReg Name="WidthReg"><Address>0x100</Address><Length>4</Length><AccessMode>RO</AccessMode></IntReg>
  <Enumeration Name="PixelFormat" NameSpace="Standard">
    <EnumEntry Name="Mono8"><DisplayName>Mono 8</DisplayName><Value>0x01080001</Value></EnumEntry>
    <EnumEntry Name="Mono16"><Value>17825799</Value><Visibility>Guru</Visibility></EnumEntry>
    <pValue>PixReg</pValue>
  </Enumeration>
  <StructReg Comment="s">
    <StructEntry Name="Bit0"><ToolTip>first</ToolTip></StructEntry>
  </StructReg>
</RegisterDescription>"#;

    #[test]
    fn parses_nodes_categories_and_entries() {
        let m = GenicamMeta::parse(XML).unwrap();
        let root = m.get("Root").unwrap();
        assert_eq!(root.features, vec!["ImageFormatControl"]);
        let cat = m.get("ImageFormatControl").unwrap();
        assert_eq!(cat.display(), "Image Format Control");
        assert_eq!(cat.features, vec!["AoiSelector", "Width", "PixelFormat"]);

        let w = m.get("Width").unwrap();
        assert_eq!(w.namespace, NameSpace::Standard);
        assert_eq!(w.tooltip.as_deref(), Some("Image width"));
        assert_eq!(w.description.as_deref(), Some("Width of the <image>"));
        assert_eq!(w.polling_time_ms, Some(1000));
        assert_eq!(w.unit.as_deref(), Some("px"));
        assert!(w.is_polled());
        assert_eq!(m.selectors_of("Width"), ["AoiSelector".to_string()]);
        assert_eq!(m.get("AoiSelector").unwrap().visibility, Visibility::Expert);

        let pf = m.get("PixelFormat").unwrap();
        assert_eq!(pf.entries.len(), 2);
        assert_eq!(pf.entries[0].display(), "Mono 8");
        assert_eq!(pf.entries[0].value, Some(0x01080001));
        assert_eq!(pf.entries[1].visibility, Visibility::Guru);
        assert_eq!(m.get("Bit0").unwrap().tooltip.as_deref(), Some("first"));
        assert!(m.get("Mono8").is_none(), "entries are not top-level nodes");

        assert_eq!(m.access_mode("Width"), "RO");
        assert_eq!(m.access_mode("AoiSelector"), "RW");
        assert_eq!(
            m.features_under("Root"),
            vec!["AoiSelector", "Width", "PixelFormat"]
        );
    }

    #[test]
    fn parses_alias() {
        let m = GenicamMeta::parse(
            r#"<RegisterDescription><Integer Name="W_X"><pAlias>X</pAlias><Value>1</Value></Integer></RegisterDescription>"#,
        )
        .unwrap();
        assert_eq!(m.get("W_X").unwrap().alias.as_deref(), Some("X"));
    }

    #[test]
    fn finds_the_features_behind_lock_and_availability_conditions() {
        let m = GenicamMeta::parse(
            r#"<RegisterDescription>
  <Category Name="Root"><pFeature>Rate</pFeature><pFeature>RateEnable</pFeature><pFeature>Mode</pFeature></Category>
  <Float Name="Rate"><pIsLocked>RateLocked</pIsLocked><pIsAvailable>Is2d</pIsAvailable><pIsImplemented>Cap</pIsImplemented><pValue>RateReg</pValue></Float>
  <Boolean Name="RateEnable"><pIsLocked>TLParamsLocked</pIsLocked><pValue>RateEnableReg</pValue></Boolean>
  <Enumeration Name="Mode"><pValue>ModeReg</pValue></Enumeration>
  <IntSwissKnife Name="RateLocked"><pVariable Name="X">RateEnableReg</pVariable><pVariable Name="Y">TLParamsLocked</pVariable><pVariable Name="Z">RateReg</pVariable><Formula>(X = 0) || Y</Formula></IntSwissKnife>
  <IntSwissKnife Name="Is2d"><pVariable Name="X">ModeReg</pVariable><Formula>X = 0</Formula></IntSwissKnife>
  <IntSwissKnife Name="Cap"><pVariable Name="X">HiddenReg</pVariable><Formula>X</Formula></IntSwissKnife>
  <Integer Name="TLParamsLocked"><Value>0</Value></Integer>
  <IntReg Name="RateReg"/><IntReg Name="RateEnableReg"/><IntReg Name="ModeReg"/><IntReg Name="HiddenReg"/>
</RegisterDescription>"#,
        )
        .unwrap();
        assert_eq!(m.locked_by("Rate"), ["RateEnable"]);
        assert_eq!(m.available_by("Rate"), ["Mode"]);
        assert!(
            m.locked_by("RateEnable").is_empty(),
            "streaming is no cause"
        );
    }

    #[test]
    fn visibility_levels() {
        assert!(Visibility::Beginner.visible_at(Visibility::Beginner));
        assert!(!Visibility::Guru.visible_at(Visibility::Expert));
        assert!(!Visibility::Invisible.visible_at(Visibility::Guru));
    }
}

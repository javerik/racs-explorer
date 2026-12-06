//! Feature-level camera access used by [`crate::file_access`] and [`crate::config`].
//!
//! The protocol / persistence logic is written against the small [`CameraIo`] trait so it can be
//! unit-tested with an in-memory device ([`mock::MockCam`], tests only). [`DeviceCam`] implements
//! it for a connected device through the app-owned [`AppTree`].

use aravis_port::genicam::FeatureInfo;
use aravis_port::Device;

use crate::apptree::AppTree;
use crate::feature_model::{Value, ValueKind};
use crate::genicam_meta::GenicamMeta;

/// GenApi access mode of a node right now (`EAccessMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Not implemented: the node does not exist.
    NI,
    /// Not available: a `pIsAvailable` / `pIsImplemented` predicate is false.
    NA,
    RO,
    WO,
    RW,
}

impl Access {
    pub fn readable(self) -> bool {
        matches!(self, Access::RO | Access::RW)
    }

    pub fn writable(self) -> bool {
        matches!(self, Access::WO | Access::RW)
    }
}

/// What the file-access protocol and the configuration persistence need from a camera.
pub trait CameraIo {
    fn meta(&self) -> &GenicamMeta;
    /// Current access mode (locked RW features count as RO, as in GenApi).
    fn access(&mut self, name: &str) -> Access;
    /// Dynamic info (enum entries with availability, min/max/inc).
    fn info(&mut self, name: &str) -> Option<FeatureInfo>;
    fn read(&mut self, name: &str, kind: ValueKind) -> Result<Value, String>;
    /// Write a value or execute a command (`Value::Command`).
    fn write(&mut self, name: &str, value: &Value) -> Result<(), String>;
    /// Length in bytes of a register node (`FileAccessBuffer`).
    fn register_len(&mut self, name: &str) -> Result<usize, String>;
    /// The first `len` bytes of a register node.
    fn read_register(&mut self, name: &str, len: usize) -> Result<Vec<u8>, String>;
    /// Write `data` to the start of a register node.
    fn write_register(&mut self, name: &str, data: &[u8]) -> Result<(), String>;
    /// Drop cached values (after DeviceRegistersStreamingEnd, before verification).
    fn invalidate(&mut self);

    /// Value kind of a feature as declared in the XML.
    fn kind(&self, name: &str) -> ValueKind {
        self.meta()
            .get(name)
            .map(|m| ValueKind::of(&m.kind))
            .unwrap_or(ValueKind::Other)
    }

    fn read_int(&mut self, name: &str) -> Result<i64, String> {
        match self.read(name, ValueKind::Int)? {
            Value::Int(v) => Ok(v),
            other => Err(format!("{name}: not an integer ({other:?})")),
        }
    }

    fn read_enum(&mut self, name: &str) -> Result<String, String> {
        match self.read(name, ValueKind::Enum)? {
            Value::Enum(v) => Ok(v),
            other => Err(format!("{name}: not an enumeration ({other:?})")),
        }
    }

    fn write_int(&mut self, name: &str, v: i64) -> Result<(), String> {
        self.write(name, &Value::Int(v))
    }

    fn write_enum(&mut self, name: &str, v: &str) -> Result<(), String> {
        self.write(name, &Value::Enum(v.to_owned()))
    }

    fn execute(&mut self, name: &str) -> Result<(), String> {
        self.write(name, &Value::Command)
    }
}

/// [`CameraIo`] over a connected device.
pub struct DeviceCam<'a> {
    pub meta: &'a GenicamMeta,
    pub tree: &'a AppTree,
    pub device: &'a Device,
}

impl CameraIo for DeviceCam<'_> {
    fn meta(&self) -> &GenicamMeta {
        self.meta
    }

    fn access(&mut self, name: &str) -> Access {
        let Some(node) = self.meta.get(name) else {
            return Access::NI;
        };
        let info = self.tree.info(self.device, name).ok();
        if info.as_ref().is_some_and(|i| !i.available) {
            return Access::NA;
        }
        let locked = info.as_ref().is_some_and(|i| i.locked);
        match self.meta.access_mode(name) {
            "RO" => Access::RO,
            "WO" => Access::WO,
            // GenApi reports a writable command as WO.
            _ if node.kind == "Command" => Access::WO,
            _ if locked => Access::RO,
            _ => Access::RW,
        }
    }

    fn info(&mut self, name: &str) -> Option<FeatureInfo> {
        self.tree.info(self.device, name).ok()
    }

    fn read(&mut self, name: &str, kind: ValueKind) -> Result<Value, String> {
        self.tree.read(self.device, name, kind)
    }

    fn write(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let r = self.tree.write(self.device, name, value);
        // Writes can change dependent values (selectors, FileOperationExecute → status/result).
        self.tree.invalidate();
        r
    }

    fn register_len(&mut self, name: &str) -> Result<usize, String> {
        self.tree.register_range(self.device, name).map(|(_, l)| l)
    }

    fn read_register(&mut self, name: &str, len: usize) -> Result<Vec<u8>, String> {
        let (addr, reg_len) = self.tree.register_range(self.device, name)?;
        if len > reg_len {
            return Err(format!("{name}: read of {len} bytes exceeds {reg_len}"));
        }
        self.tree.read_raw(self.device, addr, len)
    }

    fn write_register(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let (addr, reg_len) = self.tree.register_range(self.device, name)?;
        if data.len() > reg_len {
            return Err(format!(
                "{name}: write of {} bytes exceeds {reg_len}",
                data.len()
            ));
        }
        self.tree.write_raw(self.device, addr, data)
    }

    fn invalidate(&mut self) {
        self.tree.invalidate();
    }
}

/// In-memory camera implementing the SFNC FileAccess protocol and a few plain features.
#[cfg(test)]
pub(crate) mod mock {
    use std::collections::{HashMap, HashSet};

    use aravis_port::genicam::{EnumEntryState, FeatureInfo, Value as GValue};

    use super::{Access, CameraIo};
    use crate::feature_model::{Value, ValueKind};
    use crate::genicam_meta::GenicamMeta;

    pub const BUFFER_LEN: usize = 16;

    /// Node declarations; values live in [`MockCam`].
    pub const XML: &str = r#"<RegisterDescription>
  <Category Name="Root">
    <pFeature>CameraMode</pFeature><pFeature>Gain</pFeature><pFeature>Exposure</pFeature>
    <pFeature>ReverseX</pFeature><pFeature>AoiSelector</pFeature><pFeature>AoiHeight</pFeature>
    <pFeature>DeviceUserID</pFeature><pFeature>Locked</pFeature><pFeature>Temperature</pFeature>
    <pFeature>FileAccessControl</pFeature>
  </Category>
  <Category Name="FileAccessControl">
    <pFeature>FileSelector</pFeature><pFeature>FileOperationSelector</pFeature>
    <pFeature>FileOperationExecute</pFeature><pFeature>FileOpenMode</pFeature>
    <pFeature>FileAccessBuffer</pFeature><pFeature>FileAccessOffset</pFeature>
    <pFeature>FileAccessLength</pFeature><pFeature>FileOperationStatus</pFeature>
    <pFeature>FileOperationResult</pFeature><pFeature>FileSize</pFeature>
  </Category>
  <Enumeration Name="CameraMode"><Streamable>Yes</Streamable>
    <EnumEntry Name="Image"/><EnumEntry Name="CenterOfGravity"/></Enumeration>
  <Integer Name="Gain"><Streamable>Yes</Streamable></Integer>
  <Float Name="Exposure"><Streamable>Yes</Streamable></Float>
  <Boolean Name="ReverseX"><Streamable>Yes</Streamable></Boolean>
  <Integer Name="AoiSelector"><Streamable>Yes</Streamable><pSelected>AoiHeight</pSelected></Integer>
  <Integer Name="AoiHeight"><Streamable>Yes</Streamable></Integer>
  <StringReg Name="DeviceUserID"><Streamable>Yes</Streamable></StringReg>
  <Integer Name="Locked"><Streamable>Yes</Streamable></Integer>
  <Float Name="Temperature"><Streamable>Yes</Streamable><ImposedAccessMode>RO</ImposedAccessMode></Float>
  <Command Name="DeviceRegistersStreamingStart"/>
  <Command Name="DeviceRegistersStreamingEnd"/>
  <Enumeration Name="FileSelector">
    <pSelected>FileSize</pSelected>
    <EnumEntry Name="UserSetCurrent"/><EnumEntry Name="CalibrationFactory"/>
    <EnumEntry Name="CalibrationUser"/><EnumEntry Name="Hidden"/>
  </Enumeration>
  <Enumeration Name="FileOperationSelector">
    <EnumEntry Name="Open"/><EnumEntry Name="Close"/><EnumEntry Name="Read"/><EnumEntry Name="Write"/>
  </Enumeration>
  <Enumeration Name="FileOpenMode">
    <EnumEntry Name="Read"/><EnumEntry Name="Write"/><EnumEntry Name="ReadWrite"/>
  </Enumeration>
  <Command Name="FileOperationExecute"/>
  <Register Name="FileAccessBuffer"><Address>0x1000</Address><Length>16</Length><AccessMode>RW</AccessMode></Register>
  <Integer Name="FileAccessOffset"/>
  <Integer Name="FileAccessLength"/>
  <Enumeration Name="FileOperationStatus">
    <EnumEntry Name="Success"/><EnumEntry Name="Failure"/>
  </Enumeration>
  <Integer Name="FileOperationResult"><ImposedAccessMode>RO</ImposedAccessMode></Integer>
  <Integer Name="FileSize"><ImposedAccessMode>RO</ImposedAccessMode></Integer>
</RegisterDescription>"#;

    pub struct MockCam {
        pub meta: GenicamMeta,
        pub values: HashMap<String, Value>,
        /// `AoiHeight` per `AoiSelector` value.
        pub aoi_heights: HashMap<i64, i64>,
        pub files: HashMap<String, Vec<u8>>,
        pub open: Option<(String, String)>,
        pub buffer: Vec<u8>,
        /// The device moves at most this many bytes per Read/Write operation.
        pub max_chunk: usize,
        /// FileOperationSelector values whose execution fails with status `Failure`.
        pub fail_ops: HashSet<String>,
        /// FileSelector entries reported unavailable (NA).
        pub unavailable_entries: HashSet<String>,
        /// Features reported NA.
        pub unavailable: HashSet<String>,
        /// Features whose writes are silently clamped to this value.
        pub clamp: HashMap<String, Value>,
        /// Executed file operations, e.g. `"Open:UserSetCurrent:Read"`, `"Close"`.
        pub ops: Vec<String>,
        /// Every feature write, in order.
        pub writes: Vec<(String, Value)>,
        /// Writes with an unaligned buffer length (GVCP needs multiples of 4).
        pub unaligned_buffer_writes: usize,
    }

    impl MockCam {
        pub fn new() -> Self {
            let mut values = HashMap::new();
            for (n, v) in [
                ("CameraMode", Value::Enum("Image".into())),
                ("Gain", Value::Int(3)),
                ("Exposure", Value::Float(99.9)),
                ("ReverseX", Value::Bool(false)),
                ("AoiSelector", Value::Int(1)),
                ("DeviceUserID", Value::Str("cam one".into())),
                ("Locked", Value::Int(5)),
                ("Temperature", Value::Float(41.5)),
                ("FileSelector", Value::Enum("UserSetCurrent".into())),
                ("FileOperationSelector", Value::Enum("Open".into())),
                ("FileOpenMode", Value::Enum("Read".into())),
                ("FileAccessOffset", Value::Int(0)),
                ("FileAccessLength", Value::Int(0)),
                ("FileOperationStatus", Value::Enum("Success".into())),
                ("FileOperationResult", Value::Int(0)),
            ] {
                values.insert(n.to_owned(), v);
            }
            Self {
                meta: GenicamMeta::parse(XML).unwrap(),
                values,
                aoi_heights: HashMap::from([(1, 50), (2, 60)]),
                files: HashMap::new(),
                open: None,
                buffer: vec![0; BUFFER_LEN],
                max_chunk: BUFFER_LEN,
                fail_ops: HashSet::new(),
                unavailable_entries: HashSet::from(["Hidden".to_owned()]),
                unavailable: HashSet::new(),
                clamp: HashMap::new(),
                ops: Vec::new(),
                writes: Vec::new(),
                unaligned_buffer_writes: 0,
            }
        }

        /// Without any FileAccess nodes' backing (FileSelector missing → NI).
        pub fn without_file_access() -> Self {
            let mut m = Self::new();
            let xml = XML
                .replace("Name=\"FileSelector\"", "Name=\"NoFileSelector\"")
                .replace("Name=\"FileAccessBuffer\"", "Name=\"NoFileAccessBuffer\"");
            m.meta = GenicamMeta::parse(&xml).unwrap();
            m
        }

        fn int(&self, name: &str) -> i64 {
            match self.values.get(name) {
                Some(Value::Int(v)) => *v,
                _ => 0,
            }
        }

        fn enum_(&self, name: &str) -> String {
            match self.values.get(name) {
                Some(Value::Enum(v)) => v.clone(),
                _ => String::new(),
            }
        }

        fn set_status(&mut self, ok: bool, result: usize) {
            self.values.insert(
                "FileOperationStatus".into(),
                Value::Enum(if ok { "Success" } else { "Failure" }.into()),
            );
            self.values
                .insert("FileOperationResult".into(), Value::Int(result as i64));
        }

        fn execute_file_op(&mut self) {
            let op = self.enum_("FileOperationSelector");
            let file = self.enum_("FileSelector");
            if self.fail_ops.contains(&op) {
                self.ops.push(format!("{op}:failed"));
                self.set_status(false, 0);
                return;
            }
            match op.as_str() {
                "Open" => {
                    let mode = self.enum_("FileOpenMode");
                    self.ops.push(format!("Open:{file}:{mode}"));
                    if self.open.is_some() || (mode == "Read" && !self.files.contains_key(&file)) {
                        self.set_status(false, 0);
                        return;
                    }
                    if mode == "Write" {
                        self.files.insert(file.clone(), Vec::new());
                    }
                    self.open = Some((file, mode));
                    self.set_status(true, 0);
                }
                "Close" => {
                    self.ops.push("Close".into());
                    let ok = self.open.take().is_some();
                    self.set_status(ok, 0);
                }
                "Read" => {
                    let (off, len) = (
                        self.int("FileAccessOffset") as usize,
                        self.int("FileAccessLength") as usize,
                    );
                    self.ops.push(format!("Read:{off}:{len}"));
                    let Some((f, mode)) = self.open.clone() else {
                        return self.set_status(false, 0);
                    };
                    if mode == "Write" || len > BUFFER_LEN {
                        return self.set_status(false, 0);
                    }
                    let data = &self.files[&f];
                    let n = len.min(self.max_chunk).min(data.len().saturating_sub(off));
                    self.buffer[..n].copy_from_slice(&data[off..off + n]);
                    self.set_status(true, n);
                }
                "Write" => {
                    let (off, len) = (
                        self.int("FileAccessOffset") as usize,
                        self.int("FileAccessLength") as usize,
                    );
                    self.ops.push(format!("Write:{off}:{len}"));
                    let Some((f, mode)) = self.open.clone() else {
                        return self.set_status(false, 0);
                    };
                    if mode == "Read" || len > BUFFER_LEN {
                        return self.set_status(false, 0);
                    }
                    let n = len.min(self.max_chunk);
                    let chunk = self.buffer[..n].to_vec();
                    let data = self.files.get_mut(&f).unwrap();
                    if data.len() < off + n {
                        data.resize(off + n, 0);
                    }
                    data[off..off + n].copy_from_slice(&chunk);
                    self.set_status(true, n);
                }
                _ => self.set_status(false, 0),
            }
        }
    }

    impl CameraIo for MockCam {
        fn meta(&self) -> &GenicamMeta {
            &self.meta
        }

        fn access(&mut self, name: &str) -> Access {
            let Some(node) = self.meta.get(name) else {
                return Access::NI;
            };
            if self.unavailable.contains(name) {
                return Access::NA;
            }
            if node.kind == "Command" {
                return Access::WO;
            }
            if name == "Locked" {
                return Access::RO;
            }
            match self.meta.access_mode(name) {
                "RO" => Access::RO,
                "WO" => Access::WO,
                _ => Access::RW,
            }
        }

        fn info(&mut self, name: &str) -> Option<FeatureInfo> {
            let node = self.meta.get(name)?;
            let entries = (!node.entries.is_empty()).then(|| {
                node.entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| EnumEntryState {
                        name: e.name.clone(),
                        value: i as i64,
                        available: !self.unavailable_entries.contains(&e.name),
                    })
                    .collect()
            });
            let (min, max, inc) = if name == "AoiSelector" {
                (
                    Some(GValue::Int(1)),
                    Some(GValue::Int(2)),
                    Some(GValue::Int(1)),
                )
            } else {
                (None, None, None)
            };
            Some(FeatureInfo {
                kind: "Mock",
                available: !self.unavailable.contains(name),
                locked: name == "Locked",
                min,
                max,
                inc,
                unit: None,
                representation: None,
                entries,
            })
        }

        fn read(&mut self, name: &str, kind: ValueKind) -> Result<Value, String> {
            if !self.access(name).readable() {
                return Err(format!("{name} not readable"));
            }
            if name == "FileSize" {
                let f = self.enum_("FileSelector");
                return Ok(Value::Int(self.files.get(&f).map_or(0, |d| d.len()) as i64));
            }
            if name == "AoiHeight" {
                let sel = self.int("AoiSelector");
                return Ok(Value::Int(self.aoi_heights[&sel]));
            }
            let v = self
                .values
                .get(name)
                .cloned()
                .ok_or_else(|| format!("{name}: no value"))?;
            let ok = matches!(
                (&v, kind),
                (Value::Int(_), ValueKind::Int)
                    | (Value::Float(_), ValueKind::Float)
                    | (Value::Bool(_), ValueKind::Bool)
                    | (Value::Enum(_), ValueKind::Enum)
                    | (Value::Str(_), ValueKind::Str)
            );
            ok.then_some(v)
                .ok_or_else(|| format!("{name}: type mismatch"))
        }

        fn write(&mut self, name: &str, value: &Value) -> Result<(), String> {
            if !self.access(name).writable() {
                return Err(format!("{name} not writable"));
            }
            self.writes.push((name.to_owned(), value.clone()));
            if let Value::Enum(sym) = value {
                let entry = self
                    .info(name)
                    .and_then(|i| i.entries)
                    .and_then(|e| e.into_iter().find(|e| &e.name == sym));
                if !entry.is_some_and(|e| e.available) {
                    return Err(format!("{name}: no entry {sym}"));
                }
            }
            match (name, value) {
                ("FileOperationExecute", Value::Command) => self.execute_file_op(),
                (_, Value::Command) => {}
                ("AoiHeight", Value::Int(v)) => {
                    let sel = self.int("AoiSelector");
                    self.aoi_heights.insert(sel, *v);
                }
                ("AoiSelector", Value::Int(v)) if !(1..=2).contains(v) => {
                    return Err("AoiSelector out of range".into())
                }
                _ => {
                    let v = self
                        .clamp
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| value.clone());
                    self.values.insert(name.to_owned(), v);
                }
            }
            Ok(())
        }

        fn register_len(&mut self, name: &str) -> Result<usize, String> {
            (name == "FileAccessBuffer" && self.meta.get(name).is_some())
                .then_some(BUFFER_LEN)
                .ok_or_else(|| format!("{name} is not a register"))
        }

        fn read_register(&mut self, name: &str, len: usize) -> Result<Vec<u8>, String> {
            self.register_len(name)?;
            self.buffer
                .get(..len)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "read beyond buffer".into())
        }

        fn write_register(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
            self.register_len(name)?;
            if data.len() > BUFFER_LEN {
                return Err("write beyond buffer".into());
            }
            if !data.len().is_multiple_of(4) {
                self.unaligned_buffer_writes += 1;
            }
            self.buffer[..data.len()].copy_from_slice(data);
            Ok(())
        }

        fn invalidate(&mut self) {}
    }
}

//! App-owned GenICam tree over a connected device (workaround A.3-5).
//!
//! aravis-port v0.3.0 keeps its tree private (`Device::with_io` is crate-private) and its register
//! cache cannot be invalidated from outside. This module parses `camera.genicam_xml()` into our own
//! [`GenApiTree`] and drives it through a [`RegisterAccess`] over the device's public raw memory /
//! register access. Writes made this way go through `Device::write_memory`/`write_register`, which
//! invalidate the device's internal cache, so both views stay consistent.

use aravis_port::genicam::{FeatureInfo, GenApiTree, RegisterAccess, RegisterDescription};
use aravis_port::Device;

use crate::feature_model::{Value, ValueKind};

/// Copy of aravis-port-device's crate-private quirk list (io.rs, v0.3.0): devices that need
/// READREG/WRITEREG for 4-byte registers although their XML declares schema >= 1.1.
const LEGACY_REGISTER_ACCESS_DEVICES: &[(&str, &str)] = &[
    ("AT_Automation_Technology_GmbH", "C6_X_GigE"),
    ("DO3THINK", "MGV518"),
    ("EVK", "HELIOS"),
    ("IDS_Imaging_Development_Systems_GmbH", "GV_53FxLE_M"),
    ("IDS_Imaging_Development_Systems_GmbH", "GV_58CxLE_M"),
    ("IDS_Imaging_Development_Systems_GmbH", "GV_524xCP_NIR"),
    ("IDS_Imaging_Development_Systems_GmbH", "GV_599xCP_C"),
    ("Imperx", "IpxGEVCamera"),
    ("KowaOptronics", "SC130ET3"),
    ("NIT", "Tachyon16k"),
    ("NIT", "NSC1601GIGE"),
    ("PleoraTechnologiesInc", "iPORTCLGigE"),
    ("PleoraTechnologiesInc", "NTxGigE"),
    ("Sony", "XCG_CGSeries"),
    ("Sony", "XCG_CPSeries"),
    ("TeledyneDALSA", "ICE"),
    ("Xenics", "Wildcat"),
    ("FLIR", "XscSeries"),
];

pub fn uses_legacy_register_access(d: &RegisterDescription) -> bool {
    d.schema_version < (1, 1, 0)
        || LEGACY_REGISTER_ACCESS_DEVICES
            .iter()
            .any(|&(v, m)| d.vendor_name == v && d.model_name == m)
}

/// [`RegisterAccess`] over a connected [`Device`].
pub struct DeviceIo<'a> {
    pub device: &'a Device,
    pub legacy: bool,
}

fn io_err(e: aravis_port::Error) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

impl RegisterAccess for DeviceIo<'_> {
    fn read_memory(&mut self, address: u64, len: usize) -> std::io::Result<Vec<u8>> {
        if self.legacy && len == 4 {
            let v = self.device.read_register(address as u32).map_err(io_err)?;
            return Ok(v.to_be_bytes().to_vec());
        }
        self.device.read_memory(address as u32, len).map_err(io_err)
    }

    fn write_memory(&mut self, address: u64, data: &[u8]) -> std::io::Result<()> {
        if let (true, Ok(b)) = (self.legacy, <[u8; 4]>::try_from(data)) {
            return self
                .device
                .write_register(address as u32, u32::from_be_bytes(b))
                .map_err(io_err);
        }
        self.device
            .write_memory(address as u32, data)
            .map_err(io_err)
    }
}

pub struct AppTree {
    pub tree: GenApiTree,
    pub legacy: bool,
}

impl AppTree {
    pub fn parse(xml: &str) -> Result<Self, String> {
        let tree = GenApiTree::parse(xml).map_err(|e| e.to_string())?;
        let legacy = uses_legacy_register_access(tree.register_description());
        Ok(Self { tree, legacy })
    }

    fn io<'a>(&self, device: &'a Device) -> DeviceIo<'a> {
        DeviceIo {
            device,
            legacy: self.legacy,
        }
    }

    /// Drop cached register values (before a refresh cycle, after UserSetLoad, ...).
    pub fn invalidate(&self) {
        self.tree.invalidate_cache();
    }

    pub fn info(&self, device: &Device, name: &str) -> Result<FeatureInfo, String> {
        self.tree
            .feature_info(&mut self.io(device), name)
            .map_err(|e| e.to_string())
    }

    pub fn read(&self, device: &Device, name: &str, kind: ValueKind) -> Result<Value, String> {
        let io = &mut self.io(device);
        let t = &self.tree;
        let r = match kind {
            ValueKind::Int => t.get_integer(io, name).map(Value::Int),
            ValueKind::Float => t.get_float(io, name).map(Value::Float),
            ValueKind::Bool => t.get_boolean(io, name).map(Value::Bool),
            ValueKind::Enum => t.get_enum_symbolic(io, name).map(Value::Enum),
            ValueKind::Str => t.get_string(io, name).map(Value::Str),
            ValueKind::Command => return Ok(Value::Command),
            _ => return Ok(Value::None),
        };
        r.map_err(|e| e.to_string())
    }

    /// Current `(address, length)` of a register node such as a plain `<Register>`
    /// (`FileAccessBuffer`).
    pub fn register_range(&self, device: &Device, name: &str) -> Result<(u64, usize), String> {
        let id = self.tree.node_id(name).map_err(|e| e.to_string())?;
        match self.tree.register_range(&mut self.io(device), id) {
            Ok(Some((addr, len, _))) => Ok((addr, len as usize)),
            Ok(None) => Err(format!("{name} is not a register")),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Raw device memory read (word-aligned by aravis-port).
    pub fn read_raw(&self, device: &Device, address: u64, len: usize) -> Result<Vec<u8>, String> {
        self.io(device)
            .read_memory(address, len)
            .map_err(|e| e.to_string())
    }

    /// Raw device memory write.
    pub fn write_raw(&self, device: &Device, address: u64, data: &[u8]) -> Result<(), String> {
        self.io(device)
            .write_memory(address, data)
            .map_err(|e| e.to_string())
    }

    pub fn write(&self, device: &Device, name: &str, value: &Value) -> Result<(), String> {
        let io = &mut self.io(device);
        let t = &self.tree;
        let r = match value {
            Value::Int(v) => t.set_integer(io, name, *v),
            Value::Float(v) => t.set_float(io, name, *v),
            Value::Bool(v) => t.set_boolean(io, name, *v),
            Value::Enum(v) => t.set_enum_symbolic(io, name, v),
            Value::Str(v) => t.set_string(io, name, v),
            Value::Command => t.execute_command(io, name),
            Value::None => return Err(format!("{name}: nothing to write")),
        };
        r.map_err(|e| e.to_string())
    }
}

//! Pure-Rust GenDC container reader/writer (EMVA GenDC 1.0; vendor-specific part types).
//!
//! This module implements the binary layout used by `.gendc` files of 3D sensors, including the
//! vendor-specific part types below.  All multi-byte fields are **little endian** and structures
//! are packed (no padding).
//!
//! ## File layout
//!
//! ```text
//! +--------------------------- 0
//! | container header          |  56 bytes + 8 * componentCount bytes, followed by `header.extra`
//! | component offsets i64[]   |  relative to the start of the container
//! | container header extra    |  raw bytes up to `headerSize`
//! +--------------------------- `headerSize`
//! | component 0 header        |  48 bytes + 8 * partCount, then raw `extra` up to component headerSize
//! |   part 0 header           |  40-byte common part header + type-specific bytes (`specific_raw`)
//! |   part 1 header           |  ...
//! | component 1 header        |  ...
//! | ...                       |
//! +--------------------------- end of descriptor
//! | payload                   |  container `data`; part `dataOffset`s are absolute from file start
//! +--------------------------- EOF
//! ```
//!
//! The writer lays components out depth-first: the next component
//! starts after the previous component's header and all of its part headers.  Component and part
//! offsets written into the descriptor are recomputed from this layout.  Part *data* offsets are
//! preserved from the model because existing containers sometimes leave zero padding between part
//! payloads (one has two 264-byte gaps); the gaps are part of [`Container::data`].
//!
//! ## Container header (56 bytes minimum)
//!
//! | offset | size | field |
//! |---:|---:|---|
//! | 0 | 4 | signature `"GNDC"` (`0x4344_4e47` little endian) |
//! | 4 | 1 | version major (1) |
//! | 5 | 1 | version minor (0) |
//! | 6 | 1 | version sub-minor (0) |
//! | 7 | 1 | reserved |
//! | 8 | 2 | header type (`0x1000` = container) |
//! | 10 | 2 | flags |
//! | 12 | 4 | header size (including component offset array and `extra`) |
//! | 16 | 8 | container id |
//! | 24 | 2 | variable-field flags |
//! | 26 | 6 | reserved |
//! | 32 | 8 | data size |
//! | 40 | 8 | data offset (signed 64-bit; payload start) |
//! | 48 | 4 | descriptor size |
//! | 52 | 4 | component count |
//! | 56 | 8*n | component offsets (signed 64-bit) |
//!
//! ## Component header (48 bytes minimum)
//!
//! | offset | size | field |
//! |---:|---:|---|
//! | 0 | 2 | header type (`0x2000` = component) |
//! | 2 | 2 | flags |
//! | 4 | 4 | header size (including part offset array and `extra`) |
//! | 8 | 2 | reserved |
//! | 10 | 2 | group id |
//! | 12 | 2 | source id |
//! | 14 | 2 | region id |
//! | 16 | 4 | region offset x |
//! | 20 | 4 | region offset y |
//! | 24 | 8 | timestamp (signed 64-bit) |
//! | 32 | 8 | component type id / purpose id |
//! | 40 | 4 | format (PFNC pixel format for image parts) |
//! | 44 | 2 | reserved |
//! | 46 | 2 | part count |
//! | 48 | 8*n | part offsets (signed 64-bit, absolute from file start) |
//!
//! Component type ids are also the part purpose ids (SFNC): `0x0001` intensity, `0x0004` range,
//! `0x0005` reflectance, `0x0006` confidence, `0x0007` scatter, `0x002a` token/WARP,
//! `0x8001` metadata, `0xFF00` integrated intensity, `0xFF01` curvature, `0xFF02` slope.
//!
//! ## Common part header (40 bytes, identical for every part)
//!
//! | offset | size | field |
//! |---:|---:|---|
//! | 0 | 2 | header type |
//! | 2 | 2 | flags |
//! | 4 | 4 | header size (40 + type-specific bytes) |
//! | 8 | 4 | format (PFNC pixel format for image parts) |
//! | 12 | 2 | reserved |
//! | 14 | 2 | flow id |
//! | 16 | 8 | flow offset |
//! | 24 | 8 | data size |
//! | 32 | 8 | data offset (absolute from file start) |
//!
//! ## Type-specific part headers
//!
//! The first bytes after offset 40 are interpreted; everything after the documented fields is
//! retained verbatim in the matching [`PartKind`] variant's `raw` vector, so unknown vendor data
//! round-trips byte for byte.
//!
//! * `0x4000` — GenICam chunk.  Treated as [`PartKind::Chunk`]; bytes after the
//!   common header are kept raw.
//! * `0x4200` — standard 2D array / image.  16 bytes: `sizeX:u32`, `sizeY:u32`, `paddingX:u16`,
//!   `paddingY:u16`, 4 reserved bytes.
//! * `0x40F2` — **vendor-specific** Calib3D XML.  24 bytes: `sizeX:u64` (file size),
//!   followed by 16 reserved bytes.
//! * `0x40F3` — **vendor-specific** file (user-set JSON and other files).  24 bytes: `sizeX:u64`, 8
//!   reserved bytes, `reserved:u16`, `fileType:u16`, `reserved:u32`.  `fileType` is at
//!   type-specific offset 18; `0x0401` is [`FILE_TYPE_USER_SET_JSON`].
//! * `0x40F4` — **vendor-specific** colour map header.  Kept as [`PartKind::Unknown`] raw.
//! * `0x42F1` — **vendor-specific** token/WARP image.  Same 16-byte 2D layout as `0x4200`.
//! * anything else — [`PartKind::Unknown`] with all type-specific bytes raw.
//!
//! The vendor-specific types were identified from a camera's container: the payload of the `0x40F3`
//! part with `fileType` `0x0401` starts with `{ "type": "userset", ... }`, the payload of the
//! `0x40F2` part is an XML document.  [`Container::userset_json`] and
//! [`Container::calibration_xml`] use those header types (not the payload sniffing).

use std::path::Path;

use crate::{IoError, Result};

/// GenDC container header type.
pub const HEADER_TYPE_CONTAINER: u16 = 0x1000;
/// GenDC component header type.
pub const HEADER_TYPE_COMPONENT: u16 = 0x2000;
/// GenICam chunk part header type.
pub const HEADER_TYPE_GENICAM_CHUNK: u16 = 0x4000;
/// Standard 2D array (image) part header type.
pub const HEADER_TYPE_IMAGE_2D: u16 = 0x4200;
/// Vendor-specific part header type: Calib3D XML.
pub const HEADER_TYPE_CALIB3D_XML: u16 = 0x40F2;
/// Vendor-specific part header type: file.
pub const HEADER_TYPE_FILE: u16 = 0x40F3;
/// Vendor-specific part header type: colour map.
pub const HEADER_TYPE_COLORMAP: u16 = 0x40F4;
/// Vendor-specific part header type: token/WARP image.
pub const HEADER_TYPE_TOKEN: u16 = 0x42F1;

/// File type of the current user-set as JSON (inferred from a camera's container).
pub const FILE_TYPE_USER_SET_JSON: u16 = 0x0401;

/// SFNC component / purpose id: intensity.
pub const COMPONENT_TYPE_INTENSITY: u64 = 0x0001;
/// SFNC component / purpose id: range.
pub const COMPONENT_TYPE_RANGE: u64 = 0x0004;
/// SFNC component / purpose id: reflectance.
pub const COMPONENT_TYPE_REFLECTANCE: u64 = 0x0005;
/// SFNC component / purpose id: confidence.
pub const COMPONENT_TYPE_CONFIDENCE: u64 = 0x0006;
/// SFNC component / purpose id: scatter.
pub const COMPONENT_TYPE_SCATTER: u64 = 0x0007;
/// Vendor-specific purpose id: token / WARP.
pub const COMPONENT_TYPE_TOKEN: u64 = 0x002A;
/// SFNC component / purpose id: metadata.
pub const COMPONENT_TYPE_METADATA: u64 = 0x8001;
/// Vendor-specific purpose id: integrated intensity.
pub const COMPONENT_TYPE_INTEGRATED_INTENSITY: u64 = 0xFF00;
/// Vendor-specific purpose id: curvature.
pub const COMPONENT_TYPE_CURVATURE: u64 = 0xFF01;
/// Vendor-specific purpose id: slope.
pub const COMPONENT_TYPE_SLOPE: u64 = 0xFF02;

const CONTAINER_HEADER_MIN: usize = 56;
const COMPONENT_HEADER_MIN: usize = 48;
const PART_HEADER_MIN: usize = 40;
const SIGNATURE: u32 = 0x4344_4E47; // "GNDC" little endian

/// Parsed container header.  Fields not interpreted by this module are kept raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerHeader {
    pub version_major: u8,
    pub version_minor: u8,
    pub version_sub_minor: u8,
    pub reserved0: u8,
    pub header_type: u16,
    pub flags: u16,
    pub header_size: u32,
    pub id: u64,
    pub variable_fields: u16,
    pub reserved1: [u8; 6],
    pub data_size: u64,
    pub data_offset: i64,
    pub descriptor_size: u32,
    /// Raw bytes between the component offset array and `header_size`.
    pub extra: Vec<u8>,
}

impl Default for ContainerHeader {
    fn default() -> Self {
        Self {
            version_major: 1,
            version_minor: 0,
            version_sub_minor: 0,
            reserved0: 0,
            header_type: HEADER_TYPE_CONTAINER,
            flags: 0,
            header_size: CONTAINER_HEADER_MIN as u32,
            id: 0,
            variable_fields: 0,
            reserved1: [0; 6],
            data_size: 0,
            data_offset: 0,
            descriptor_size: 0,
            extra: Vec::new(),
        }
    }
}

/// Parsed component header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentHeader {
    pub header_type: u16,
    pub flags: u16,
    pub header_size: u32,
    pub reserved0: [u8; 2],
    pub group_id: u16,
    pub source_id: u16,
    pub region_id: u16,
    pub region_offset_x: u32,
    pub region_offset_y: u32,
    pub timestamp: i64,
    pub type_id: u64,
    pub format: u32,
    pub reserved1: [u8; 2],
    /// Raw bytes between the part offset array and `header_size`.
    pub extra: Vec<u8>,
}

impl Default for ComponentHeader {
    fn default() -> Self {
        Self {
            header_type: HEADER_TYPE_COMPONENT,
            flags: 0,
            header_size: COMPONENT_HEADER_MIN as u32,
            reserved0: [0; 2],
            group_id: 0,
            source_id: 0,
            region_id: 0,
            region_offset_x: 0,
            region_offset_y: 0,
            timestamp: 0,
            type_id: COMPONENT_TYPE_INTENSITY,
            format: 0,
            reserved1: [0; 2],
            extra: Vec::new(),
        }
    }
}

/// Common part header.  Type-specific bytes live in [`PartKind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartHeader {
    pub header_type: u16,
    pub flags: u16,
    pub header_size: u32,
    pub format: u32,
    pub reserved: [u8; 2],
    pub flow_id: u16,
    pub flow_offset: u64,
    pub data_size: u64,
    pub data_offset: u64,
}

impl Default for PartHeader {
    fn default() -> Self {
        Self {
            header_type: HEADER_TYPE_IMAGE_2D,
            flags: 0,
            header_size: PART_HEADER_MIN as u32,
            format: 0,
            reserved: [0; 2],
            flow_id: 0,
            flow_offset: 0,
            data_size: 0,
            data_offset: 0,
        }
    }
}

/// Type-specific part header plus its interpreted fields.
///
/// `raw` always contains the *complete* type-specific header (bytes after the 40-byte common
/// header), including fields this module does not interpret, so read/write is lossless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartKind {
    /// Standard `0x4200` 2D image part.
    Image2D {
        width: u32,
        height: u32,
        padding_x: u16,
        padding_y: u16,
        raw: Vec<u8>,
    },
    /// Vendor-specific `0x42F1` token/WARP image part (same fields as a 2D image).
    Token {
        width: u32,
        height: u32,
        padding_x: u16,
        padding_y: u16,
        raw: Vec<u8>,
    },
    /// Vendor-specific `0x40F3` file part (user-set JSON, etc.).
    File {
        file_type: u16,
        size_x: u64,
        raw: Vec<u8>,
    },
    /// Vendor-specific `0x40F2` Calib3D XML part.
    Calib3D { size_x: u64, raw: Vec<u8> },
    /// GenICam chunk (`0x4000`).
    Chunk { raw: Vec<u8> },
    /// A part type this module does not interpret.
    Unknown { raw: Vec<u8> },
}

impl PartKind {
    /// The complete raw type-specific header bytes.
    pub fn raw(&self) -> &[u8] {
        match self {
            PartKind::Image2D { raw, .. }
            | PartKind::Token { raw, .. }
            | PartKind::File { raw, .. }
            | PartKind::Calib3D { raw, .. }
            | PartKind::Chunk { raw }
            | PartKind::Unknown { raw } => raw,
        }
    }
}

/// One part inside a component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub header: PartHeader,
    pub kind: PartKind,
    /// Snapshot of the owning component's type id (purpose id), set by [`read`].
    pub purpose_id: u64,
    /// Snapshot of the owning component's region id, set by [`read`].
    pub region_id: u16,
    /// Snapshot of the owning component's source id, set by [`read`].
    pub source_id: u16,
}

impl Part {
    /// Image width, for image-like parts.
    pub fn width(&self) -> Option<u32> {
        match &self.kind {
            PartKind::Image2D { width, .. } | PartKind::Token { width, .. } => Some(*width),
            _ => None,
        }
    }

    /// Image height, for image-like parts.
    pub fn height(&self) -> Option<u32> {
        match &self.kind {
            PartKind::Image2D { height, .. } | PartKind::Token { height, .. } => Some(*height),
            _ => None,
        }
    }

    /// Horizontal and vertical padding, for image-like parts.
    pub fn padding(&self) -> Option<(u16, u16)> {
        match &self.kind {
            PartKind::Image2D {
                padding_x,
                padding_y,
                ..
            }
            | PartKind::Token {
                padding_x,
                padding_y,
                ..
            } => Some((*padding_x, *padding_y)),
            _ => None,
        }
    }

    /// PFNC pixel format from the common part header.
    pub fn pixel_format(&self) -> u32 {
        self.header.format
    }

    /// Component type id / purpose id of the owning component.
    #[allow(clippy::misnamed_getters)]
    pub fn purpose_id(&self) -> u64 {
        self.purpose_id
    }

    /// Region id of the owning component.
    #[allow(clippy::misnamed_getters)]
    pub fn region_id(&self) -> u16 {
        self.region_id
    }

    /// Source id of the owning component.
    #[allow(clippy::misnamed_getters)]
    pub fn source_id(&self) -> u16 {
        self.source_id
    }

    /// The complete raw type-specific header bytes.
    pub fn specific_raw(&self) -> &[u8] {
        self.kind.raw()
    }
}

/// One component (one logical image/metadata stream) with its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub header: ComponentHeader,
    pub parts: Vec<Part>,
}

impl Component {
    pub fn purpose_id(&self) -> u64 {
        self.header.type_id
    }

    pub fn region_id(&self) -> u16 {
        self.header.region_id
    }

    pub fn source_id(&self) -> u16 {
        self.header.source_id
    }
}

/// A GenDC container: header, parsed components, and the raw payload after the descriptor.
///
/// Part data offsets are absolute from the start of the file/container.  Use
/// [`Container::part_data`] instead of indexing [`Container::data`] directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub header: ContainerHeader,
    pub components: Vec<Component>,
    /// All bytes after the descriptor, including any padding between part payloads.
    pub data: Vec<u8>,
}

impl Container {
    /// Returns the payload bytes of `component`/`part`, or an empty slice if out of range.
    pub fn part_data(&self, component: usize, part: usize) -> &[u8] {
        let Some(comp) = self.components.get(component) else {
            return &[];
        };
        let Some(part) = comp.parts.get(part) else {
            return &[];
        };

        let payload_start = self.payload_offset();
        let Some(rel) = usize::try_from(part.header.data_offset)
            .ok()
            .and_then(|offset| offset.checked_sub(payload_start))
        else {
            return &[];
        };
        let Some(len) = usize::try_from(part.header.data_size).ok() else {
            return &[];
        };
        let end = rel.saturating_add(len).min(self.data.len());
        self.data.get(rel..end).unwrap_or(&[])
    }

    /// Finds the user-set JSON part (header type `0x40F3`, file type `0x0401`).
    pub fn userset_json(&self) -> Option<&[u8]> {
        for (ci, component) in self.components.iter().enumerate() {
            for (pi, part) in component.parts.iter().enumerate() {
                if matches!(
                    part.kind,
                    PartKind::File {
                        file_type: FILE_TYPE_USER_SET_JSON,
                        ..
                    }
                ) {
                    return Some(self.part_data(ci, pi));
                }
            }
        }
        None
    }

    /// Finds the Calib3D XML part (header type `0x40F2`) and returns its payload bytes.
    pub fn calibration_xml(&self) -> Option<&[u8]> {
        for (ci, component) in self.components.iter().enumerate() {
            for (pi, part) in component.parts.iter().enumerate() {
                if matches!(part.kind, PartKind::Calib3D { .. }) {
                    return Some(self.part_data(ci, pi));
                }
            }
        }
        None
    }

    /// Same as [`Container::userset_json`], with a more explicit name.
    pub fn find_userset_json(&self) -> Option<&[u8]> {
        self.userset_json()
    }

    /// Same as [`Container::calibration_xml`], with a more explicit name.
    pub fn find_calibration(&self) -> Option<&[u8]> {
        self.calibration_xml()
    }

    fn payload_offset(&self) -> usize {
        let descriptor_len = descriptor_len(self);
        let stored = usize::try_from(self.header.data_offset)
            .ok()
            .filter(|&v| v >= descriptor_len);
        stored.unwrap_or(descriptor_len)
    }
}

/// Reads a GenDC container from memory.
pub fn read(bytes: &[u8]) -> Result<Container> {
    need(bytes, 0, CONTAINER_HEADER_MIN)?;
    if rd_u32(bytes, 0)? != SIGNATURE {
        return Err(parse_error("bad GenDC signature (expected \"GNDC\")"));
    }

    let version_major = rd_u8(bytes, 4)?;
    let version_minor = rd_u8(bytes, 5)?;
    let version_sub_minor = rd_u8(bytes, 6)?;
    if version_major != 1 {
        return Err(IoError::Unsupported(format!(
            "GenDC version {version_major}.{version_minor}.{version_sub_minor}"
        )));
    }

    let header_type = rd_u16(bytes, 8)?;
    if header_type != HEADER_TYPE_CONTAINER {
        return Err(parse_error(format!(
            "not a container header (header type {header_type:#06x})"
        )));
    }

    let header_size = rd_u32(bytes, 12)?;
    let header_size_usize = header_size as usize;
    need(bytes, 0, header_size_usize)?;

    let component_count = rd_u32(bytes, 52)? as usize;
    let offsets_start = CONTAINER_HEADER_MIN;
    let offsets_end = offsets_start
        .checked_add(
            component_count
                .checked_mul(8)
                .ok_or_else(|| parse_error("component count overflow"))?,
        )
        .ok_or_else(|| parse_error("component count overflow"))?;
    if offsets_end > header_size_usize {
        return Err(parse_error(format!(
            "container header size {header_size} is too small for {component_count} component offsets"
        )));
    }
    need(bytes, offsets_start, component_count * 8)?;

    let mut component_offsets = Vec::with_capacity(component_count);
    for i in 0..component_count {
        let off = rd_i64(bytes, offsets_start + i * 8)?;
        let off = usize::try_from(off)
            .map_err(|_| parse_error(format!("component {i} offset is negative ({off})")))?;
        if off > bytes.len() {
            return Err(parse_error(format!(
                "component {i} offset {off} is beyond the file ({})",
                bytes.len()
            )));
        }
        component_offsets.push(off);
    }

    let extra = bytes
        .get(offsets_end..header_size_usize)
        .ok_or_else(|| parse_error("container header extra out of range"))?
        .to_vec();

    let mut components = Vec::with_capacity(component_count);
    for (ci, &co) in component_offsets.iter().enumerate() {
        components.push(read_component(bytes, ci, co)?);
    }

    // Compute where the descriptor ends so we can slice the payload.  The container header's
    // data offset is normally exactly this value, but computing it makes malformed/stale offsets
    // harmless and keeps the writer canonical.
    let descriptor_end = descriptor_len_from_layout(&components, header_size_usize, &extra);

    let data = bytes
        .get(descriptor_end..)
        .ok_or_else(|| parse_error("payload starts beyond the file"))?
        .to_vec();

    let header = ContainerHeader {
        version_major,
        version_minor,
        version_sub_minor,
        reserved0: rd_u8(bytes, 7)?,
        header_type,
        flags: rd_u16(bytes, 10)?,
        header_size,
        id: rd_u64(bytes, 16)?,
        variable_fields: rd_u16(bytes, 24)?,
        reserved1: rd_arr::<6>(bytes, 26)?,
        data_size: rd_u64(bytes, 32)?,
        data_offset: rd_i64(bytes, 40)?,
        descriptor_size: rd_u32(bytes, 48)?,
        extra,
    };

    if header.data_size > data.len() as u64 {
        return Err(parse_error(format!(
            "container declares {} data bytes but only {} are present",
            header.data_size,
            data.len()
        )));
    }

    Ok(Container {
        header,
        components,
        data,
    })
}

/// Opens and reads a `.gendc` file.
pub fn open(path: impl AsRef<Path>) -> Result<Container> {
    read(&std::fs::read(path)?)
}

/// Serializes a container to bytes.
pub fn write(container: &Container) -> Vec<u8> {
    let component_count = container.components.len();
    let container_min = CONTAINER_HEADER_MIN + component_count * 8;
    let container_header_size = container
        .header
        .header_size
        .max(container_min.saturating_add(container.header.extra.len()) as u32)
        as usize;

    let mut component_offsets = Vec::with_capacity(component_count);
    let mut cursor = container_header_size;
    for component in &container.components {
        component_offsets.push(cursor);
        cursor = cursor.saturating_add(component_size(component));
    }
    let descriptor_end = cursor;

    let mut out = Vec::with_capacity(descriptor_end.saturating_add(container.data.len()));

    // Container header.
    put_u32(&mut out, SIGNATURE);
    out.push(container.header.version_major);
    out.push(container.header.version_minor);
    out.push(container.header.version_sub_minor);
    out.push(container.header.reserved0);
    put_u16(&mut out, container.header.header_type);
    put_u16(&mut out, container.header.flags);
    put_u32(&mut out, container_header_size as u32);
    put_u64(&mut out, container.header.id);
    put_u16(&mut out, container.header.variable_fields);
    out.extend_from_slice(&container.header.reserved1);
    put_u64(&mut out, container.data.len() as u64);
    put_i64(&mut out, descriptor_end as i64);
    put_u32(&mut out, descriptor_end as u32);
    put_u32(&mut out, component_count as u32);
    for offset in component_offsets {
        put_i64(&mut out, offset as i64);
    }
    put_raw_padded(
        &mut out,
        &container.header.extra,
        container_header_size - container_min,
    );

    // Components, depth-first: header + all part headers.
    for component in &container.components {
        let part_count = component.parts.len();
        let component_min = COMPONENT_HEADER_MIN + part_count * 8;
        let component_header_size = component
            .header
            .header_size
            .max(component_min.saturating_add(component.header.extra.len()) as u32)
            as usize;
        let component_offset = out.len();

        put_u16(&mut out, component.header.header_type);
        put_u16(&mut out, component.header.flags);
        put_u32(&mut out, component_header_size as u32);
        out.extend_from_slice(&component.header.reserved0);
        put_u16(&mut out, component.header.group_id);
        put_u16(&mut out, component.header.source_id);
        put_u16(&mut out, component.header.region_id);
        put_u32(&mut out, component.header.region_offset_x);
        put_u32(&mut out, component.header.region_offset_y);
        put_i64(&mut out, component.header.timestamp);
        put_u64(&mut out, component.header.type_id);
        put_u32(&mut out, component.header.format);
        out.extend_from_slice(&component.header.reserved1);
        put_u16(&mut out, part_count as u16);

        let mut part_offset = component_offset + component_header_size;
        for part in &component.parts {
            put_i64(&mut out, part_offset as i64);
            part_offset = part_offset.saturating_add(part_header_size(part));
        }
        put_raw_padded(
            &mut out,
            &component.header.extra,
            component_header_size - component_min,
        );

        for part in &component.parts {
            let specific = specific_bytes(part);
            let part_header_size = part_header_size(part);

            put_u16(&mut out, part.header.header_type);
            put_u16(&mut out, part.header.flags);
            put_u32(&mut out, part_header_size as u32);
            put_u32(&mut out, part.header.format);
            out.extend_from_slice(&part.header.reserved);
            put_u16(&mut out, part.header.flow_id);
            put_u64(&mut out, part.header.flow_offset);
            put_u64(&mut out, part.header.data_size);
            put_u64(&mut out, part.header.data_offset);
            put_raw_padded(&mut out, &specific, part_header_size - PART_HEADER_MIN);
        }
    }

    debug_assert_eq!(out.len(), descriptor_end);
    out.extend_from_slice(&container.data);
    out
}

/// Saves a container to a `.gendc` file.
pub fn save(path: impl AsRef<Path>, container: &Container) -> Result<()> {
    std::fs::write(path, write(container))?;
    Ok(())
}

fn read_component(bytes: &[u8], index: usize, offset: usize) -> Result<Component> {
    need(bytes, offset, COMPONENT_HEADER_MIN)?;

    let header_size = rd_u32(bytes, offset + 4)?;
    let header_size_usize = header_size as usize;
    need(bytes, offset, header_size_usize)?;

    let part_count = rd_u16(bytes, offset + 46)? as usize;
    let offsets_start = offset + COMPONENT_HEADER_MIN;
    let part_offsets_bytes = part_count
        .checked_mul(8)
        .ok_or_else(|| parse_error("part count overflow"))?;
    let offsets_end = offsets_start
        .checked_add(part_offsets_bytes)
        .ok_or_else(|| parse_error("part count overflow"))?;
    let component_end = offset
        .checked_add(header_size_usize)
        .ok_or_else(|| parse_error("component header size overflow"))?;
    if offsets_end > component_end {
        return Err(parse_error(format!(
            "component {index} header size {header_size} is too small for {part_count} part offsets"
        )));
    }
    need(bytes, offsets_start, part_offsets_bytes)?;

    let mut part_offsets = Vec::with_capacity(part_count);
    for i in 0..part_count {
        let off = rd_i64(bytes, offsets_start + i * 8)?;
        let off = usize::try_from(off).map_err(|_| {
            parse_error(format!(
                "component {index} part {i} offset is negative ({off})"
            ))
        })?;
        if off > bytes.len() {
            return Err(parse_error(format!(
                "component {index} part {i} offset {off} is beyond the file ({})",
                bytes.len()
            )));
        }
        part_offsets.push(off);
    }

    let extra = bytes
        .get(offsets_end..component_end)
        .ok_or_else(|| parse_error("component header extra out of range"))?
        .to_vec();

    let header = ComponentHeader {
        header_type: rd_u16(bytes, offset)?,
        flags: rd_u16(bytes, offset + 2)?,
        header_size,
        reserved0: rd_arr::<2>(bytes, offset + 8)?,
        group_id: rd_u16(bytes, offset + 10)?,
        source_id: rd_u16(bytes, offset + 12)?,
        region_id: rd_u16(bytes, offset + 14)?,
        region_offset_x: rd_u32(bytes, offset + 16)?,
        region_offset_y: rd_u32(bytes, offset + 20)?,
        timestamp: rd_i64(bytes, offset + 24)?,
        type_id: rd_u64(bytes, offset + 32)?,
        format: rd_u32(bytes, offset + 40)?,
        reserved1: rd_arr::<2>(bytes, offset + 44)?,
        extra,
    };

    let mut parts = Vec::with_capacity(part_count);
    for (pi, &po) in part_offsets.iter().enumerate() {
        parts.push(read_part(
            bytes,
            index,
            pi,
            po,
            header.type_id,
            header.region_id,
            header.source_id,
        )?);
    }

    Ok(Component { header, parts })
}

fn read_part(
    bytes: &[u8],
    ci: usize,
    pi: usize,
    offset: usize,
    purpose_id: u64,
    region_id: u16,
    source_id: u16,
) -> Result<Part> {
    need(bytes, offset, PART_HEADER_MIN)?;

    let header_size = rd_u32(bytes, offset + 4)?;
    let header_size_usize = header_size as usize;
    if header_size_usize < PART_HEADER_MIN {
        return Err(parse_error(format!(
            "component {ci} part {pi} header size {header_size} is smaller than {PART_HEADER_MIN}"
        )));
    }
    need(bytes, offset, header_size_usize)?;

    let data_size = rd_u64(bytes, offset + 24)?;
    let data_offset = rd_u64(bytes, offset + 32)?;
    if data_size > 0 {
        let data_offset_usize = usize::try_from(data_offset).map_err(|_| {
            parse_error(format!(
                "component {ci} part {pi} data offset {data_offset} does not fit in usize"
            ))
        })?;
        let end = data_offset_usize
            .checked_add(usize::try_from(data_size).unwrap_or(usize::MAX))
            .ok_or_else(|| parse_error(format!("component {ci} part {pi} data range overflows")))?;
        if end > bytes.len() {
            return Err(parse_error(format!(
                "component {ci} part {pi} data range {data_offset}..{end} is beyond the file ({})",
                bytes.len()
            )));
        }
    }

    let specific = bytes
        .get(offset + PART_HEADER_MIN..offset + header_size_usize)
        .ok_or_else(|| parse_error("part-specific header out of range"))?
        .to_vec();

    let header = PartHeader {
        header_type: rd_u16(bytes, offset)?,
        flags: rd_u16(bytes, offset + 2)?,
        header_size,
        format: rd_u32(bytes, offset + 8)?,
        reserved: rd_arr::<2>(bytes, offset + 12)?,
        flow_id: rd_u16(bytes, offset + 14)?,
        flow_offset: rd_u64(bytes, offset + 16)?,
        data_size,
        data_offset,
    };

    let kind = parse_part_kind(header.header_type, specific)?;

    Ok(Part {
        header,
        kind,
        purpose_id,
        region_id,
        source_id,
    })
}

fn parse_part_kind(header_type: u16, raw: Vec<u8>) -> Result<PartKind> {
    match header_type {
        HEADER_TYPE_IMAGE_2D => {
            if raw.len() < 16 {
                return Err(parse_error(format!(
                    "2D part header is {} bytes, expected at least 16",
                    raw.len()
                )));
            }
            Ok(PartKind::Image2D {
                width: le_u32(&raw, 0),
                height: le_u32(&raw, 4),
                padding_x: le_u16(&raw, 8),
                padding_y: le_u16(&raw, 10),
                raw,
            })
        }
        HEADER_TYPE_TOKEN => {
            if raw.len() < 16 {
                return Err(parse_error(format!(
                    "token part header is {} bytes, expected at least 16",
                    raw.len()
                )));
            }
            Ok(PartKind::Token {
                width: le_u32(&raw, 0),
                height: le_u32(&raw, 4),
                padding_x: le_u16(&raw, 8),
                padding_y: le_u16(&raw, 10),
                raw,
            })
        }
        HEADER_TYPE_FILE => {
            if raw.len() < 20 {
                return Err(parse_error(format!(
                    "file part header is {} bytes, expected at least 20",
                    raw.len()
                )));
            }
            Ok(PartKind::File {
                size_x: le_u64(&raw, 0),
                file_type: le_u16(&raw, 18),
                raw,
            })
        }
        HEADER_TYPE_CALIB3D_XML => {
            if raw.len() < 8 {
                return Err(parse_error(format!(
                    "Calib3D part header is {} bytes, expected at least 8",
                    raw.len()
                )));
            }
            Ok(PartKind::Calib3D {
                size_x: le_u64(&raw, 0),
                raw,
            })
        }
        HEADER_TYPE_GENICAM_CHUNK => Ok(PartKind::Chunk { raw }),
        _ => Ok(PartKind::Unknown { raw }),
    }
}

fn specific_bytes(part: &Part) -> Vec<u8> {
    let mut raw = part.kind.raw().to_vec();
    match &part.kind {
        PartKind::Image2D {
            width,
            height,
            padding_x,
            padding_y,
            ..
        }
        | PartKind::Token {
            width,
            height,
            padding_x,
            padding_y,
            ..
        } => {
            resize_to(&mut raw, 16);
            put_u32_at(&mut raw, 0, *width);
            put_u32_at(&mut raw, 4, *height);
            put_u16_at(&mut raw, 8, *padding_x);
            put_u16_at(&mut raw, 10, *padding_y);
        }
        PartKind::File {
            file_type, size_x, ..
        } => {
            resize_to(&mut raw, 24);
            put_u64_at(&mut raw, 0, *size_x);
            put_u16_at(&mut raw, 18, *file_type);
        }
        PartKind::Calib3D { size_x, .. } => {
            resize_to(&mut raw, 24);
            put_u64_at(&mut raw, 0, *size_x);
        }
        PartKind::Chunk { .. } | PartKind::Unknown { .. } => {}
    }
    raw
}

fn part_header_size(part: &Part) -> usize {
    part.header
        .header_size
        .max((PART_HEADER_MIN + specific_bytes(part).len()) as u32) as usize
}

fn component_size(component: &Component) -> usize {
    let component_min = COMPONENT_HEADER_MIN + component.parts.len() * 8;
    let component_header_size = component
        .header
        .header_size
        .max(component_min.saturating_add(component.header.extra.len()) as u32)
        as usize;
    component_header_size + component.parts.iter().map(part_header_size).sum::<usize>()
}

fn descriptor_len(container: &Container) -> usize {
    let container_min = CONTAINER_HEADER_MIN + container.components.len() * 8;
    let container_header_size = container
        .header
        .header_size
        .max(container_min.saturating_add(container.header.extra.len()) as u32)
        as usize;
    descriptor_len_from_layout(
        &container.components,
        container_header_size,
        &container.header.extra,
    )
}

fn descriptor_len_from_layout(
    components: &[Component],
    container_header_size: usize,
    container_extra: &[u8],
) -> usize {
    let container_min = CONTAINER_HEADER_MIN + components.len() * 8;
    let container_header_size =
        container_header_size.max(container_min.saturating_add(container_extra.len()));
    container_header_size + components.iter().map(component_size).sum::<usize>()
}

fn put_raw_padded(out: &mut Vec<u8>, raw: &[u8], len: usize) {
    let n = raw.len().min(len);
    out.extend_from_slice(&raw[..n]);
    out.resize(out.len() + (len - n), 0);
}

fn resize_to(v: &mut Vec<u8>, len: usize) {
    if v.len() < len {
        v.resize(len, 0);
    }
}

fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn le_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut a = [0; 8];
    a.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(a)
}

fn put_u16_at(v: &mut [u8], offset: usize, value: u16) {
    v[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32_at(v: &mut [u8], offset: usize, value: u32) {
    v[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64_at(v: &mut [u8], offset: usize, value: u64) {
    v[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn need(bytes: &[u8], offset: usize, len: usize) -> Result<()> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| parse_error("offset overflow"))?;
    if end > bytes.len() {
        return Err(parse_error(format!(
            "need {len} bytes at offset {offset}, file has only {} bytes",
            bytes.len()
        )));
    }
    Ok(())
}

fn rd_u8(bytes: &[u8], offset: usize) -> Result<u8> {
    bytes
        .get(offset)
        .copied()
        .ok_or_else(|| parse_error(format!("missing byte at offset {offset}")))
}

fn rd_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(rd_arr(bytes, offset)?))
}

fn rd_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(rd_arr(bytes, offset)?))
}

fn rd_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(rd_arr(bytes, offset)?))
}

fn rd_i64(bytes: &[u8], offset: usize) -> Result<i64> {
    Ok(i64::from_le_bytes(rd_arr(bytes, offset)?))
}

fn rd_arr<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    let end = offset
        .checked_add(N)
        .ok_or_else(|| parse_error("offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| parse_error(format!("missing {N} bytes at offset {offset}")))?;
    let mut arr = [0; N];
    arr.copy_from_slice(slice);
    Ok(arr)
}

fn parse_error(msg: impl Into<String>) -> IoError {
    IoError::Parse {
        path: None,
        line: 0,
        msg: msg.into(),
    }
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i64(out: &mut Vec<u8>, value: i64) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic() -> Container {
        let image_data: Vec<u8> = (0..16).collect();
        let file_data = br#"{"type":"userset"}"#.to_vec();

        let image = Part {
            header: PartHeader {
                header_type: HEADER_TYPE_IMAGE_2D,
                format: 0x0108_0003, // Mono8
                header_size: 56,
                data_size: image_data.len() as u64,
                data_offset: 176,
                ..PartHeader::default()
            },
            kind: PartKind::Image2D {
                width: 4,
                height: 4,
                padding_x: 0,
                padding_y: 0,
                raw: vec![4, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            },
            purpose_id: COMPONENT_TYPE_RANGE,
            region_id: 2,
            source_id: 3,
        };

        let file = Part {
            header: PartHeader {
                header_type: HEADER_TYPE_FILE,
                format: 0x0108_0116,
                header_size: 64,
                data_size: file_data.len() as u64,
                data_offset: 176 + image_data.len() as u64,
                ..PartHeader::default()
            },
            kind: PartKind::File {
                file_type: FILE_TYPE_USER_SET_JSON,
                size_x: file_data.len() as u64,
                raw: {
                    let mut raw = vec![0; 24];
                    put_u64_at(&mut raw, 0, file_data.len() as u64);
                    put_u16_at(&mut raw, 18, FILE_TYPE_USER_SET_JSON);
                    raw
                },
            },
            purpose_id: COMPONENT_TYPE_METADATA,
            region_id: 0,
            source_id: 0,
        };

        let mut data = image_data;
        data.extend_from_slice(&file_data);

        Container {
            header: ContainerHeader {
                header_size: 64,
                descriptor_size: 0,
                data_size: data.len() as u64,
                data_offset: 0,
                ..ContainerHeader::default()
            },
            components: vec![
                Component {
                    header: ComponentHeader {
                        header_size: 56,
                        type_id: COMPONENT_TYPE_RANGE,
                        region_id: 2,
                        source_id: 3,
                        format: 0x0108_0003,
                        ..ComponentHeader::default()
                    },
                    parts: vec![image],
                },
                Component {
                    header: ComponentHeader {
                        header_size: 56,
                        type_id: COMPONENT_TYPE_METADATA,
                        format: 0x0108_0116,
                        ..ComponentHeader::default()
                    },
                    parts: vec![file],
                },
            ],
            data,
        }
    }

    fn valid_synthetic() -> Container {
        let mut container = synthetic();
        let descriptor_end = descriptor_len(&container);
        container.header.data_offset = descriptor_end as i64;
        container.header.descriptor_size = descriptor_end as u32;
        container.components[0].parts[0].header.data_offset = descriptor_end as u64;
        container.components[1].parts[0].header.data_offset =
            (descriptor_end + container.components[0].parts[0].header.data_size as usize) as u64;
        container
    }

    #[test]
    fn synthetic_roundtrip() {
        let original = valid_synthetic();
        let descriptor_end = original.header.data_offset as usize;

        let bytes = write(&original);
        assert_eq!(bytes.len(), descriptor_end + original.data.len());
        let read_back = read(&bytes).unwrap();

        assert_eq!(read_back.components.len(), 2);
        assert_eq!(read_back.part_data(0, 0), &(0..16).collect::<Vec<u8>>()[..]);
        assert_eq!(
            read_back.userset_json(),
            Some(&br#"{"type":"userset"}"#[..])
        );
        assert_eq!(read_back.components[0].parts[0].width(), Some(4));
        assert_eq!(read_back.components[0].parts[0].height(), Some(4));
        assert_eq!(
            read_back.components[0].parts[0].purpose_id(),
            COMPONENT_TYPE_RANGE
        );
        assert_eq!(read_back.components[0].parts[0].region_id(), 2);
        assert_eq!(read_back.components[0].parts[0].source_id(), 3);
        assert_eq!(write(&read_back), bytes);
    }

    #[test]
    fn bad_signature() {
        let mut bytes = write(&valid_synthetic());
        bytes[0] = b'X';
        assert!(matches!(read(&bytes), Err(IoError::Parse { .. })));
    }

    #[test]
    fn truncated() {
        assert!(read(&[]).is_err());
        let bytes = write(&valid_synthetic());
        for cut in [1, 8, 32, 56, 100, bytes.len() - 1] {
            assert!(read(&bytes[..cut]).is_err());
        }
    }

    #[test]
    fn component_offset_out_of_range() {
        let mut bytes = write(&valid_synthetic());
        // First component offset is at offset 56 in the container header.
        let bad = bytes.len() as i64 + 100;
        bytes[56..64].copy_from_slice(&bad.to_le_bytes());
        assert!(matches!(read(&bytes), Err(IoError::Parse { .. })));
    }

    #[test]
    fn part_offset_out_of_range() {
        let mut bytes = write(&valid_synthetic());
        // The component offset is stored at offset 56; its first part offset follows at +48.
        let co = i64::from_le_bytes(bytes[56..64].try_into().unwrap()) as usize;
        let off = co + 48;
        let bad = bytes.len() as i64 + 100;
        bytes[off..off + 8].copy_from_slice(&bad.to_le_bytes());
        assert!(matches!(read(&bytes), Err(IoError::Parse { .. })));
    }

    #[test]
    fn part_data_offset_out_of_range() {
        let mut bytes = write(&valid_synthetic());
        // First part header starts at the first component offset + component header size (56).
        let co = i64::from_le_bytes(bytes[56..64].try_into().unwrap()) as usize;
        let off = co + 56 + 32;
        let bad = bytes.len() as u64 + 100;
        bytes[off..off + 8].copy_from_slice(&bad.to_le_bytes());
        assert!(matches!(read(&bytes), Err(IoError::Parse { .. })));
    }

    fn sample_path() -> Option<std::path::PathBuf> {
        std::env::var_os("RX_GENDC_SAMPLE").map(Into::into)
    }

    #[test]
    #[ignore = "needs a camera's container: RX_GENDC_SAMPLE=<file>"]
    fn sample_roundtrip() {
        let Some(path) = sample_path() else {
            eprintln!("skipping: RX_GENDC_SAMPLE is not set");
            return;
        };
        let bytes = std::fs::read(&path).unwrap();
        let container = read(&bytes).unwrap();

        println!(
            "{}: {} bytes, {:?} {}.{}.{}, {} components",
            path.display(),
            bytes.len(),
            "GenDC",
            container.header.version_major,
            container.header.version_minor,
            container.header.version_sub_minor,
            container.components.len()
        );
        for (ci, component) in container.components.iter().enumerate() {
            println!(
                "  component {ci}: type={:#06x} region={} source={} format={:#010x} parts={}",
                component.header.type_id,
                component.header.region_id,
                component.header.source_id,
                component.header.format,
                component.parts.len()
            );
            for (pi, part) in component.parts.iter().enumerate() {
                println!(
                    "    part {pi}: header={:#06x} {}x{} format={:#010x} data={} bytes @ {}",
                    part.header.header_type,
                    part.width().unwrap_or(0),
                    part.height().unwrap_or(0),
                    part.header.format,
                    part.header.data_size,
                    part.header.data_offset
                );
                assert_eq!(
                    container.part_data(ci, pi).len() as u64,
                    part.header.data_size
                );
            }
        }

        let userset = container.userset_json().expect("user-set JSON part");
        assert!(userset.starts_with(b"{"));
        let calib = container.calibration_xml().expect("Calib3D XML part");
        assert!(calib.starts_with(b"<?xml"));

        assert_eq!(write(&container), bytes);
    }
}

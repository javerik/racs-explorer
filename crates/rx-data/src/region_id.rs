//! 16-bit RegionID bit field of 3D sensors and GenDC / vendor-specific part purpose IDs.
//!
//! | bits  | meaning |
//! |-------|---------|
//! | 0-3   | region (AOI), only meaningful when extraction == 0 |
//! | 4-7   | extraction module (mask 0xF0) |
//! | 8-11  | extraction: 0 none, 1 single peak, n ≥ 2 multi-peak n-1 |
//! | 12-15 | sensor (source) |

/// Maximum number of host calibrations (one per region).
pub const MAX_CALIBRATIONS: usize = 4;

/// Extraction field of a [`RegionId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extraction {
    None,
    SinglePeak,
    /// Multi-peak k (1-based, raw value k + 1).
    MultiPeak(u8),
}

/// 16-bit region identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RegionId(pub u16);

impl RegionId {
    pub const REGION_MASK: u16 = 0x000F;
    pub const MODULE_MASK: u16 = 0x00F0;
    pub const EXTRACTION_MASK: u16 = 0x0F00;
    pub const SENSOR_MASK: u16 = 0xF000;

    /// Builds an ID. With `Extraction::None` the 4-bit field holds the region, otherwise the
    /// extraction module.
    pub fn new(region_or_module: u8, extraction: Extraction, sensor: u8) -> Self {
        let ext: u16 = match extraction {
            Extraction::None => 0,
            Extraction::SinglePeak => 1,
            Extraction::MultiPeak(k) => u16::from(k) + 1,
        };
        let low = u16::from(region_or_module & 0xF);
        let low = if ext == 0 { low } else { low << 4 };
        RegionId((u16::from(sensor & 0xF) << 12) | ((ext & 0xF) << 8) | low)
    }

    /// Raw extraction bits (8-11).
    pub const fn extraction_raw(self) -> u8 {
        ((self.0 & Self::EXTRACTION_MASK) >> 8) as u8
    }

    /// Decoded extraction field.
    pub const fn extraction(self) -> Extraction {
        match self.extraction_raw() {
            0 => Extraction::None,
            1 => Extraction::SinglePeak,
            n => Extraction::MultiPeak(n - 1),
        }
    }

    /// Region (AOI), `None` when the ID describes an extraction.
    pub const fn region(self) -> Option<u8> {
        if self.extraction_raw() != 0 {
            None
        } else {
            Some((self.0 & Self::REGION_MASK) as u8)
        }
    }

    /// Extraction module (bits 4-7), `None` when there is no extraction.
    pub const fn extraction_module(self) -> Option<u8> {
        if self.extraction_raw() == 0 {
            None
        } else {
            Some(((self.0 & Self::MODULE_MASK) >> 4) as u8)
        }
    }

    /// Sensor / source (bits 12-15).
    pub const fn sensor(self) -> u8 {
        ((self.0 & Self::SENSOR_MASK) >> 12) as u8
    }

    /// Label `A<region|module>,E{-|s|m<k>},S<sensor>` as shown in the data-view combo.
    pub fn label(self) -> String {
        let a = self.region().or(self.extraction_module()).unwrap_or(0);
        let e = match self.extraction() {
            Extraction::None => "-".to_string(),
            Extraction::SinglePeak => "s".to_string(),
            Extraction::MultiPeak(k) => format!("m{k}"),
        };
        format!("A{a},E{e},S{}", self.sensor())
    }
}

impl std::fmt::Display for RegionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

/// Calibration slot for a region value: values ≥ 16 map to `value - 16`; only
/// [`MAX_CALIBRATIONS`] slots exist.
pub fn calibration_index(region_value: u32) -> Option<usize> {
    let idx = if region_value >= 16 {
        region_value - 16
    } else {
        region_value
    } as usize;
    (idx < MAX_CALIBRATIONS).then_some(idx)
}

/// Part / component purpose (GenDC component type IDs plus vendor-specific ones).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    Undefined,
    Intensity,
    Infrared,
    Range,
    Reflectance,
    Confidence,
    /// 0x7.
    Scatter,
    /// Vendor-specific 42 (0x2A): WARP token data.
    Token,
    Metadata,
    /// Vendor-specific 0xFF00.
    IntegratedIntensity,
    /// Vendor-specific 0xFF01.
    Curvature,
    /// Vendor-specific 0xFF02.
    Slope,
    Other(u16),
}

impl Purpose {
    pub const fn id(self) -> u16 {
        match self {
            Purpose::Undefined => 0x00,
            Purpose::Intensity => 0x01,
            Purpose::Infrared => 0x02,
            Purpose::Range => 0x04,
            Purpose::Reflectance => 0x05,
            Purpose::Confidence => 0x06,
            Purpose::Scatter => 0x07,
            Purpose::Token => 0x2A,
            Purpose::Metadata => 0x8001,
            Purpose::IntegratedIntensity => 0xFF00,
            Purpose::Curvature => 0xFF01,
            Purpose::Slope => 0xFF02,
            Purpose::Other(v) => v,
        }
    }

    pub const fn from_id(id: u16) -> Self {
        match id {
            0x00 => Purpose::Undefined,
            0x01 => Purpose::Intensity,
            0x02 => Purpose::Infrared,
            0x04 => Purpose::Range,
            0x05 => Purpose::Reflectance,
            0x06 => Purpose::Confidence,
            0x07 => Purpose::Scatter,
            0x2A => Purpose::Token,
            0x8001 => Purpose::Metadata,
            0xFF00 => Purpose::IntegratedIntensity,
            0xFF01 => Purpose::Curvature,
            0xFF02 => Purpose::Slope,
            v => Purpose::Other(v),
        }
    }

    /// Display name used in the data-view combo.
    pub fn name(self) -> String {
        match self {
            Purpose::Undefined => "Undefined".into(),
            Purpose::Intensity => "Intensity".into(),
            Purpose::Infrared => "Infrared".into(),
            Purpose::Range => "Range".into(),
            Purpose::Reflectance => "Reflectance".into(),
            Purpose::Confidence => "Confidence".into(),
            Purpose::Scatter => "Scatter".into(),
            Purpose::Token => "Token".into(),
            Purpose::Metadata => "Metadata".into(),
            Purpose::IntegratedIntensity => "IntegratedIntensity".into(),
            Purpose::Curvature => "Curvature".into(),
            Purpose::Slope => "Slope".into(),
            Purpose::Other(v) => format!("Purpose 0x{v:04X}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        let id = RegionId(0x3215);
        assert_eq!(id.sensor(), 3);
        assert_eq!(id.extraction(), Extraction::MultiPeak(1));
        assert_eq!(id.extraction_module(), Some(1)); // 0xF0 mask, not 0x0F
        assert_eq!(id.region(), None);

        let plain = RegionId(0x1002);
        assert_eq!(plain.region(), Some(2));
        assert_eq!(plain.extraction(), Extraction::None);
        assert_eq!(plain.extraction_module(), None);
        assert_eq!(plain.sensor(), 1);
    }

    #[test]
    fn labels() {
        assert_eq!(RegionId(0x0000).label(), "A0,E-,S0");
        assert_eq!(RegionId(0x0103).label(), "A0,Es,S0"); // module bits 4-7 are 0
        assert_eq!(RegionId(0x0130).label(), "A3,Es,S0");
        assert_eq!(RegionId(0x1420).label(), "A2,Em3,S1");
        assert_eq!(RegionId(0x0002).to_string(), "A2,E-,S0");
    }

    #[test]
    fn constructor_roundtrip() {
        let id = RegionId::new(2, Extraction::MultiPeak(3), 1);
        assert_eq!(id, RegionId(0x1420));
        let id = RegionId::new(5, Extraction::None, 0);
        assert_eq!(id, RegionId(0x0005));
        assert_eq!(id.region(), Some(5));
        let id = RegionId::new(1, Extraction::SinglePeak, 2);
        assert_eq!(id.extraction_module(), Some(1));
        assert_eq!(id.extraction(), Extraction::SinglePeak);
    }

    #[test]
    fn calibration_slots() {
        assert_eq!(calibration_index(0), Some(0));
        assert_eq!(calibration_index(3), Some(3));
        assert_eq!(calibration_index(4), None);
        assert_eq!(calibration_index(16), Some(0));
        assert_eq!(calibration_index(19), Some(3));
        assert_eq!(calibration_index(20), None);
    }

    #[test]
    fn purposes() {
        for p in [
            Purpose::Undefined,
            Purpose::Intensity,
            Purpose::Infrared,
            Purpose::Range,
            Purpose::Reflectance,
            Purpose::Confidence,
            Purpose::Scatter,
            Purpose::Token,
            Purpose::Metadata,
            Purpose::IntegratedIntensity,
            Purpose::Curvature,
            Purpose::Slope,
        ] {
            assert_eq!(Purpose::from_id(p.id()), p);
        }
        assert_eq!(Purpose::Token.id(), 42);
        assert_eq!(Purpose::Range.id(), 4);
        assert_eq!(Purpose::from_id(0x1234), Purpose::Other(0x1234));
        assert_eq!(Purpose::Other(0x1234).name(), "Purpose 0x1234");
    }
}

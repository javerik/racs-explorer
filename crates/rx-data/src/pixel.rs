//! PFNC pixel formats used by 3D sensors and their unpacking to `u16`.
//!
//! Two different 10/12-bit packings exist and must not be confused:
//!
//! * **PFNC `p` formats** (`Mono10p`, `Mono12p`, `Coord3D_C10p`, `Coord3D_C12p`): a
//!   continuous little-endian bit stream, pixel `i` occupies bits `i*n .. i*n+n`, LSB first.
//! * **GigE Vision `Packed` formats** (`Mono10Packed`, `Mono12Packed`): two pixels in three
//!   bytes; byte 0 and byte 2 hold the *most* significant 8 bits of pixel 0 and pixel 1, byte 1
//!   holds the low bits (pixel 0 in the low nibble, pixel 1 in the high nibble).

/// Pixel formats understood by racs-explorer (subset of PFNC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Mono8,
    Mono8s,
    Mono10,
    Mono10p,
    Mono10Packed,
    Mono12,
    Mono12p,
    Mono12Packed,
    Mono14,
    Mono16,
    Coord3dC8,
    Coord3dC10p,
    Coord3dC12p,
    Coord3dC16,
}

/// How the pixel bits are laid out in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packing {
    /// One pixel per byte.
    Byte,
    /// One pixel per little-endian `u16`.
    Word,
    /// PFNC `p` formats: LSB-first continuous bit stream.
    LsbBitStream,
    /// GigE Vision `Mono10Packed` / `Mono12Packed`: 2 px in 3 bytes, MSBs in bytes 0 and 2.
    GigEPacked,
}

/// Element type of a decoded view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewDepth {
    U8,
    U16,
}

impl PixelFormat {
    /// All supported formats.
    pub const ALL: [PixelFormat; 14] = [
        PixelFormat::Mono8,
        PixelFormat::Mono8s,
        PixelFormat::Mono10,
        PixelFormat::Mono10p,
        PixelFormat::Mono10Packed,
        PixelFormat::Mono12,
        PixelFormat::Mono12p,
        PixelFormat::Mono12Packed,
        PixelFormat::Mono14,
        PixelFormat::Mono16,
        PixelFormat::Coord3dC8,
        PixelFormat::Coord3dC10p,
        PixelFormat::Coord3dC12p,
        PixelFormat::Coord3dC16,
    ];

    /// PFNC 32-bit code.
    pub const fn code(self) -> u32 {
        match self {
            PixelFormat::Mono8 => 0x0108_0001,
            PixelFormat::Mono8s => 0x0108_0002,
            PixelFormat::Mono10 => 0x0110_0003,
            PixelFormat::Mono10Packed => 0x010C_0004,
            PixelFormat::Mono12 => 0x0110_0005,
            PixelFormat::Mono12Packed => 0x010C_0006,
            PixelFormat::Mono16 => 0x0110_0007,
            PixelFormat::Mono14 => 0x0110_0025,
            PixelFormat::Mono10p => 0x010A_0046,
            PixelFormat::Mono12p => 0x010C_0047,
            PixelFormat::Coord3dC8 => 0x0108_00B1,
            PixelFormat::Coord3dC16 => 0x0110_00B8,
            PixelFormat::Coord3dC10p => 0x010A_00D7,
            PixelFormat::Coord3dC12p => 0x010C_00DA,
        }
    }

    /// Looks a format up by its PFNC code.
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.code() == code)
    }

    /// PFNC / GenICam symbolic name.
    pub const fn name(self) -> &'static str {
        match self {
            PixelFormat::Mono8 => "Mono8",
            PixelFormat::Mono8s => "Mono8s",
            PixelFormat::Mono10 => "Mono10",
            PixelFormat::Mono10p => "Mono10p",
            PixelFormat::Mono10Packed => "Mono10Packed",
            PixelFormat::Mono12 => "Mono12",
            PixelFormat::Mono12p => "Mono12p",
            PixelFormat::Mono12Packed => "Mono12Packed",
            PixelFormat::Mono14 => "Mono14",
            PixelFormat::Mono16 => "Mono16",
            PixelFormat::Coord3dC8 => "Coord3D_C8",
            PixelFormat::Coord3dC10p => "Coord3D_C10p",
            PixelFormat::Coord3dC12p => "Coord3D_C12p",
            PixelFormat::Coord3dC16 => "Coord3D_C16",
        }
    }

    /// Looks a format up by its symbolic name (exact match).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }

    /// Storage bits per pixel (the PFNC "occupied bits" field, bits 16-23 of the code).
    pub const fn bits_per_pixel(self) -> u32 {
        (self.code() >> 16) & 0xFF
    }

    /// Number of significant bits of a pixel value.
    pub const fn significant_bits(self) -> u32 {
        match self {
            PixelFormat::Mono8 | PixelFormat::Mono8s | PixelFormat::Coord3dC8 => 8,
            PixelFormat::Mono10
            | PixelFormat::Mono10p
            | PixelFormat::Mono10Packed
            | PixelFormat::Coord3dC10p => 10,
            PixelFormat::Mono12
            | PixelFormat::Mono12p
            | PixelFormat::Mono12Packed
            | PixelFormat::Coord3dC12p => 12,
            PixelFormat::Mono14 => 14,
            PixelFormat::Mono16 | PixelFormat::Coord3dC16 => 16,
        }
    }

    /// Memory layout of the pixels.
    pub const fn packing(self) -> Packing {
        match self {
            PixelFormat::Mono8 | PixelFormat::Mono8s | PixelFormat::Coord3dC8 => Packing::Byte,
            PixelFormat::Mono10
            | PixelFormat::Mono12
            | PixelFormat::Mono14
            | PixelFormat::Mono16
            | PixelFormat::Coord3dC16 => Packing::Word,
            PixelFormat::Mono10p
            | PixelFormat::Mono12p
            | PixelFormat::Coord3dC10p
            | PixelFormat::Coord3dC12p => Packing::LsbBitStream,
            PixelFormat::Mono10Packed | PixelFormat::Mono12Packed => Packing::GigEPacked,
        }
    }

    /// True for the bit-packed formats that must be unpacked before display.
    pub const fn is_packed(self) -> bool {
        matches!(self.packing(), Packing::LsbBitStream | Packing::GigEPacked)
    }

    /// True for `Mono8s`.
    pub const fn is_signed(self) -> bool {
        matches!(self, PixelFormat::Mono8s)
    }

    /// Element type of the decoded view: ≤8 bpp → u8, else u16.
    pub const fn view_depth(self) -> ViewDepth {
        if self.significant_bits() <= 8 {
            ViewDepth::U8
        } else {
            ViewDepth::U16
        }
    }

    /// Bytes occupied by `n` pixels stored back to back (rounded up to whole bytes).
    pub const fn bytes_for(self, n: usize) -> usize {
        match self.packing() {
            // A trailing odd pixel still occupies a full 3-byte group in GigE packing.
            Packing::GigEPacked => n.div_ceil(2) * 3,
            _ => (n * self.bits_per_pixel() as usize).div_ceil(8),
        }
    }

    /// Bytes of one unpadded row of `width` pixels.
    pub const fn row_bytes(self, width: usize) -> usize {
        self.bytes_for(width)
    }

    /// Single-part fallback whitelist for unknown cameras: formats shown as they are.
    pub const fn in_single_part_whitelist(self) -> bool {
        matches!(
            self,
            PixelFormat::Mono8
                | PixelFormat::Mono8s
                | PixelFormat::Coord3dC8
                | PixelFormat::Coord3dC10p
                | PixelFormat::Mono12
                | PixelFormat::Mono12p
                | PixelFormat::Coord3dC12p
                | PixelFormat::Mono16
                | PixelFormat::Coord3dC16
                | PixelFormat::Mono10Packed
                | PixelFormat::Mono12Packed
        )
    }
}

impl std::fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Decodes `out.len()` pixels of `format` from `src` into `out`.
///
/// Pixels whose bytes lie beyond the end of `src` are set to 0 (incomplete frames).
/// `Mono8s` is returned as its raw byte value (two's complement), like the camera delivers it.
pub fn unpack_into(format: PixelFormat, src: &[u8], out: &mut [u16]) {
    match format.packing() {
        Packing::Byte => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = src.get(i).copied().map_or(0, u16::from);
            }
        }
        Packing::Word => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = match src.get(2 * i..2 * i + 2) {
                    Some(b) => u16::from_le_bytes([b[0], b[1]]),
                    None => 0,
                };
            }
        }
        Packing::LsbBitStream => {
            let bits = format.bits_per_pixel() as usize;
            let mask = (1u32 << bits) - 1;
            for (i, o) in out.iter_mut().enumerate() {
                let bit = i * bits;
                let byte = bit / 8;
                let shift = bit % 8;
                // A 10/12-bit value starting at any bit offset spans at most 3 bytes.
                let needed = (shift + bits).div_ceil(8);
                *o = match src.get(byte..byte + needed) {
                    Some(b) => {
                        let mut w = 0u32;
                        for (k, &v) in b.iter().enumerate() {
                            w |= u32::from(v) << (8 * k);
                        }
                        ((w >> shift) & mask) as u16
                    }
                    None => 0,
                };
            }
        }
        Packing::GigEPacked => {
            let low_bits = format.significant_bits() - 8;
            let low_mask = (1u16 << low_bits) - 1;
            for (i, o) in out.iter_mut().enumerate() {
                let g = (i / 2) * 3;
                let (msb_idx, low) = if i % 2 == 0 {
                    (g, src.get(g + 1).map(|&b| u16::from(b) & low_mask))
                } else {
                    (
                        g + 2,
                        src.get(g + 1).map(|&b| (u16::from(b) >> 4) & low_mask),
                    )
                };
                *o = match (src.get(msb_idx), low) {
                    (Some(&m), Some(l)) => (u16::from(m) << low_bits) | l,
                    _ => 0,
                };
            }
        }
    }
}

/// Decodes `n` pixels of `format` from `src`. See [`unpack_into`].
pub fn unpack(format: PixelFormat, src: &[u8], n: usize) -> Vec<u16> {
    let mut out = vec![0u16; n];
    unpack_into(format, src, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference PFNC LSB-first packer.
    fn pack_lsb(values: &[u16], bits: usize) -> Vec<u8> {
        let mut out = vec![0u8; (values.len() * bits).div_ceil(8)];
        for (i, &v) in values.iter().enumerate() {
            for b in 0..bits {
                if (v >> b) & 1 == 1 {
                    let pos = i * bits + b;
                    out[pos / 8] |= 1 << (pos % 8);
                }
            }
        }
        out
    }

    #[test]
    fn codes_names_roundtrip() {
        for f in PixelFormat::ALL {
            assert_eq!(PixelFormat::from_code(f.code()), Some(f));
            assert_eq!(PixelFormat::from_name(f.name()), Some(f));
        }
        assert_eq!(PixelFormat::from_code(0xdead_beef), None);
        assert_eq!(PixelFormat::Coord3dC12p.code(), 0x010C_00DA);
        assert_eq!(PixelFormat::Mono12Packed.name(), "Mono12Packed");
    }

    #[test]
    fn bits_and_packing() {
        assert_eq!(PixelFormat::Mono8.bits_per_pixel(), 8);
        assert_eq!(PixelFormat::Mono10p.bits_per_pixel(), 10);
        assert_eq!(PixelFormat::Mono12Packed.bits_per_pixel(), 12);
        assert_eq!(PixelFormat::Mono14.bits_per_pixel(), 16);
        assert_eq!(PixelFormat::Mono14.significant_bits(), 14);
        assert!(PixelFormat::Coord3dC10p.is_packed());
        assert!(!PixelFormat::Mono12.is_packed());
        assert_eq!(PixelFormat::Mono8s.view_depth(), ViewDepth::U8);
        assert_eq!(PixelFormat::Mono10Packed.view_depth(), ViewDepth::U16);
        assert_eq!(PixelFormat::Mono10p.row_bytes(5), 7);
        assert_eq!(PixelFormat::Mono12p.row_bytes(3), 5);
        assert_eq!(PixelFormat::Mono12Packed.row_bytes(3), 6);
        assert_eq!(PixelFormat::Mono16.row_bytes(3), 6);
        assert!(!PixelFormat::Mono10.in_single_part_whitelist());
        assert!(PixelFormat::Mono12Packed.in_single_part_whitelist());
    }

    #[test]
    fn unpack_mono12p_lsb_first() {
        // v1 = b0 | (b1&0x0F)<<8 ; v2 = (b1>>4) | b2<<4
        let src = [0x23, 0x61, 0x45];
        assert_eq!(unpack(PixelFormat::Mono12p, &src, 2), vec![0x123, 0x456]);
        let vals = [0xABC, 0x001, 0xFFF, 0x800, 0x7FF];
        let packed = pack_lsb(&vals, 12);
        assert_eq!(unpack(PixelFormat::Coord3dC12p, &packed, 5), vals);
    }

    #[test]
    fn unpack_mono10p_lsb_first() {
        // 4 px in 5 bytes: 0x3FF,0x000,0x155,0x2AA
        let vals = [0x3FF, 0x000, 0x155, 0x2AA, 0x001, 0x200];
        let packed = pack_lsb(&vals, 10);
        assert_eq!(packed.len(), 8);
        assert_eq!(unpack(PixelFormat::Mono10p, &packed, 6), vals);
        assert_eq!(unpack(PixelFormat::Coord3dC10p, &packed, 6), vals);
        // explicit byte check for the first group
        let g = pack_lsb(&[0x3FF, 0, 0, 0], 10);
        assert_eq!(g, vec![0xFF, 0x03, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn unpack_gige_mono12packed_msb_bytes() {
        // p0 = 0x123: B0 = 0x12, B1 low nibble = 0x3; p1 = 0x456: B2 = 0x45, B1 high nibble = 0x6
        let src = [0x12, 0x63, 0x45];
        assert_eq!(
            unpack(PixelFormat::Mono12Packed, &src, 2),
            vec![0x123, 0x456]
        );
        // The same bytes decoded as Mono12p give a different result.
        assert_ne!(unpack(PixelFormat::Mono12p, &src, 2), vec![0x123, 0x456]);
    }

    #[test]
    fn unpack_gige_mono10packed() {
        // p0 = 0x3FE -> B0 = 0xFF, low 2 bits = 0b10 in B1 bits 0-1
        // p1 = 0x105 -> B2 = 0x41, low 2 bits = 0b01 in B1 bits 4-5
        let src = [0xFF, 0x12, 0x41];
        assert_eq!(
            unpack(PixelFormat::Mono10Packed, &src, 2),
            vec![0x3FE, 0x105]
        );
    }

    #[test]
    fn unpack_plain_and_truncated() {
        assert_eq!(unpack(PixelFormat::Mono8, &[1, 2], 3), vec![1, 2, 0]);
        assert_eq!(
            unpack(PixelFormat::Mono16, &[0x34, 0x12, 0xFF], 2),
            vec![0x1234, 0]
        );
        assert_eq!(
            unpack(PixelFormat::Mono12Packed, &[0x12, 0x63], 2),
            vec![0x123, 0]
        );
        assert_eq!(unpack(PixelFormat::Mono12p, &[0x23], 1), vec![0]);
    }
}
